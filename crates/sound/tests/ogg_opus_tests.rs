use ioq3_sound::ogg_opus::{
    MUMBLE_CONTEXT_MAX_LEN, MUMBLE_DESCRIPTION_CHARS, MUMBLE_IDENTITY_CHARS,
    MUMBLE_LINKED_MEM_SIZE, MUMBLE_NAME_CHARS, MUMBLE_UI_VERSION, MUMBLE_WCHAR_SIZE,
    MumbleLinkState, MumbleLinkStatus, OGG_HEADER_BOS, OGG_HEADER_CONTINUATION, OGG_HEADER_EOS,
    OPUS_OUTPUT_SAMPLE_RATE, OggAudioProbe, OggError, OpusHead, Q3_INCHES_PER_METER,
    Q3_MUMBLE_DEFAULT_SCALE, VorbisIdentHeader, build_ogg_page, build_ogg_page_with_segments,
    compute_ogg_duration_ms, extract_ogg_packets, ogg_crc32, parse_ogg_page, parse_opus_head,
    parse_vorbis_ident, probe_ogg_audio, q3_to_mumble_coords, q3_to_mumble_dir,
};

fn bitwise_ogg_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn make_vorbis_ident_packet(
    channels: u8,
    sample_rate: u32,
    bitrates: [i32; 3],
    blocksize_exps: (u8, u8),
    framing: u8,
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(30);
    pkt.extend_from_slice(b"\x01vorbis");
    pkt.extend_from_slice(&0_u32.to_le_bytes());
    pkt.push(channels);
    pkt.extend_from_slice(&sample_rate.to_le_bytes());
    for bitrate in bitrates {
        pkt.extend_from_slice(&bitrate.to_le_bytes());
    }
    pkt.push((blocksize_exps.1 << 4) | (blocksize_exps.0 & 0x0F));
    pkt.push(framing);
    pkt
}

fn make_opus_head_packet(
    channels: u8,
    pre_skip: u16,
    input_sample_rate: u32,
    output_gain_q8: i16,
    mapping_family: u8,
) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(19);
    pkt.extend_from_slice(b"OpusHead");
    pkt.push(1); // version
    pkt.push(channels);
    pkt.extend_from_slice(&pre_skip.to_le_bytes());
    pkt.extend_from_slice(&input_sample_rate.to_le_bytes());
    pkt.extend_from_slice(&output_gain_q8.to_le_bytes());
    pkt.push(mapping_family);
    pkt
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn read_u32_le_test(bytes: &[u8], offset: usize) -> u32 {
    let Some(slice) = bytes.get(offset..offset + 4) else {
        panic!("test buffer must contain 4 bytes at offset {offset}");
    };
    u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

fn read_f32_le_test(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(read_u32_le_test(bytes, offset))
}

fn read_vec3_le_test(bytes: &[u8], offset: usize) -> [f32; 3] {
    [
        read_f32_le_test(bytes, offset),
        read_f32_le_test(bytes, offset + 4),
        read_f32_le_test(bytes, offset + 8),
    ]
}

fn read_wchar_string_test(bytes: &[u8], offset: usize, slots: usize) -> String {
    let mut out = String::new();
    for idx in 0..slots {
        let pos = offset + idx * MUMBLE_WCHAR_SIZE;
        #[cfg(windows)]
        let code = {
            let Some(slice) = bytes.get(pos..pos + 2) else {
                panic!("test wchar slice out of bounds");
            };
            u32::from(u16::from_le_bytes([slice[0], slice[1]]))
        };
        #[cfg(not(windows))]
        let code = read_u32_le_test(bytes, pos);
        if code == 0 {
            break;
        }
        let Some(ch) = char::from_u32(code) else {
            panic!("serialized wchar should be a valid Unicode scalar");
        };
        out.push(ch);
    }
    out
}

#[test]
fn ogg_crc32_matches_known_vectors_and_bitwise_reference() {
    assert_eq!(ogg_crc32(b""), 0, "empty slice CRC32 must be 0");
    assert_eq!(ogg_crc32(&[0x00]), 0, "single zero byte CRC32 must be 0");
    assert_eq!(
        ogg_crc32(&[0x01]),
        0x04C1_1DB7,
        "single 0x01 byte must equal generator polynomial 0x04C11DB7"
    );
    assert_eq!(
        ogg_crc32(b"123456789"),
        0x89A1_897F,
        "Ogg CRC32 of \"123456789\" must match polynomial 0x04C11DB7 with init=0, xorout=0"
    );

    let sample = b"OggS\x00\x02\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x04test";
    assert_eq!(
        ogg_crc32(sample),
        bitwise_ogg_crc32(sample),
        "table-driven Ogg CRC32 must match bitwise polynomial division"
    );
}

#[test]
fn build_and_parse_ogg_page_round_trip() {
    let payload = b"Quake III Arena Ogg payload";
    let raw = build_ogg_page(
        0x1234_5678,
        7,
        96_000,
        OGG_HEADER_BOS | OGG_HEADER_EOS,
        payload,
    );

    let Ok((page, consumed)) = parse_ogg_page(&raw) else {
        panic!("built Ogg page should parse cleanly");
    };

    assert_eq!(
        consumed,
        raw.len(),
        "consumed length should match page size"
    );
    assert_eq!(page.header.version, 0, "Ogg version must be 0");
    assert!(page.header.is_bos(), "BOS flag should be set");
    assert!(page.header.is_eos(), "EOS flag should be set");
    assert!(
        !page.header.is_continuation(),
        "continuation flag should not be set"
    );
    assert_eq!(
        page.header.serial_number, 0x1234_5678,
        "serial should round-trip"
    );
    assert_eq!(page.header.page_sequence, 7, "sequence should round-trip");
    assert_eq!(
        page.header.granule_position, 96_000,
        "granule should round-trip"
    );
    assert_eq!(page.payload, payload, "payload bytes should round-trip");
}

#[test]
fn parse_ogg_page_detects_corrupted_crc_and_invalid_headers() {
    let raw = build_ogg_page(1, 0, 0, OGG_HEADER_BOS, b"checksum test");

    // Flip a payload bit and confirm ChecksumMismatch is reported.
    let mut bad_payload = raw.clone();
    if let Some(last) = bad_payload.last_mut() {
        *last ^= 0x01;
    }
    let err = parse_ogg_page(&bad_payload);
    assert!(
        matches!(err, Err(OggError::ChecksumMismatch { expected, actual }) if expected != actual),
        "payload corruption must trigger ChecksumMismatch, got {err:?}"
    );

    // Flip a header bit (sequence byte) and confirm ChecksumMismatch is reported.
    let mut bad_header = raw.clone();
    bad_header[18] ^= 0x80;
    assert!(
        matches!(
            parse_ogg_page(&bad_header),
            Err(OggError::ChecksumMismatch { .. })
        ),
        "header corruption must trigger ChecksumMismatch"
    );

    // Corrupt capture pattern.
    let mut bad_magic = raw.clone();
    bad_magic[3] = b'X';
    assert_eq!(
        parse_ogg_page(&bad_magic),
        Err(OggError::InvalidCapturePattern),
        "non-OggS capture pattern must be rejected"
    );

    // Unsupported version.
    let mut bad_version = raw.clone();
    bad_version[4] = 1;
    assert_eq!(
        parse_ogg_page(&bad_version),
        Err(OggError::UnsupportedVersion),
        "version != 0 must be rejected"
    );

    // Truncated inputs at various points.
    assert_eq!(
        parse_ogg_page(&raw[..3]),
        Err(OggError::Truncated),
        "3-byte buffer must be rejected as Truncated"
    );
    assert_eq!(
        parse_ogg_page(&raw[..20]),
        Err(OggError::Truncated),
        "20-byte header must be rejected as Truncated"
    );
    assert_eq!(
        parse_ogg_page(&raw[..raw.len() - 1]),
        Err(OggError::Truncated),
        "missing final payload byte must be rejected as Truncated"
    );
}

#[test]
fn extract_ogg_packets_handles_multi_segment_and_exact_255_multiples() {
    // 600-byte packet: segments [255, 255, 90]
    let pkt_600: Vec<u8> = (0_u32..600)
        .map(|i| u8::try_from(i % 251).unwrap_or(0))
        .collect();
    // Exact 255-byte packet: segments [255, 0]
    let pkt_255 = vec![0xAB_u8; 255];
    // Multi-packet single page: 12-byte packet + 260-byte packet
    let pkt_small = b"hello world!".to_vec();
    let pkt_260 = vec![0x5C_u8; 260];
    let mut combined_payload = Vec::new();
    combined_payload.extend_from_slice(&pkt_small);
    combined_payload.extend_from_slice(&pkt_260);

    let mut stream = Vec::new();
    stream.extend_from_slice(&build_ogg_page(42, 0, 0, OGG_HEADER_BOS, &pkt_600));
    stream.extend_from_slice(&build_ogg_page(42, 1, 1024, 0, &pkt_255));
    let Ok(multi_pkt_page) = build_ogg_page_with_segments(
        42,
        2,
        2048,
        OGG_HEADER_EOS,
        &[12, 255, 5],
        &combined_payload,
    ) else {
        panic!("valid multi-packet page should build");
    };
    stream.extend_from_slice(&multi_pkt_page);

    let Ok(packets) = extract_ogg_packets(&stream) else {
        panic!("valid multi-segment stream should extract packets");
    };

    assert_eq!(packets.len(), 4, "stream should contain 4 logical packets");
    assert_eq!(packets[0], pkt_600, "600-byte packet should match");
    assert_eq!(packets[1], pkt_255, "exact 255-byte packet should match");
    assert_eq!(
        packets[2], pkt_small,
        "first packet in shared page should match"
    );
    assert_eq!(
        packets[3], pkt_260,
        "second packet in shared page should match"
    );
}

#[test]
fn extract_ogg_packets_reassembles_multi_page_packet_and_rejects_unterminated() {
    let original: Vec<u8> = (0_u32..600)
        .map(|i| u8::try_from((i * 7 + 3) % 256).unwrap_or(0))
        .collect();

    // First page holds 510 bytes with granule = -1 => lacing [255, 255], no terminator.
    let page0 = build_ogg_page(99, 0, -1, OGG_HEADER_BOS, &original[..510]);
    // Second page has continuation flag and final 90 bytes.
    let page1 = build_ogg_page(
        99,
        1,
        4096,
        OGG_HEADER_CONTINUATION | OGG_HEADER_EOS,
        &original[510..],
    );

    let mut stream = Vec::new();
    stream.extend_from_slice(&page0);
    stream.extend_from_slice(&page1);

    let Ok(packets) = extract_ogg_packets(&stream) else {
        panic!("multi-page continued packet should reassemble cleanly");
    };
    assert_eq!(
        packets.len(),
        1,
        "two pages should reassemble into 1 packet"
    );
    assert_eq!(
        packets[0], original,
        "reassembled multi-page packet must equal original 600-byte payload"
    );

    // Passing only page0 leaves an unterminated packet -> Truncated.
    assert_eq!(
        extract_ogg_packets(&page0),
        Err(OggError::Truncated),
        "unterminated packet at EOF must return Truncated"
    );
}

#[test]
fn parse_vorbis_ident_parses_valid_header() {
    let packet = make_vorbis_ident_packet(2, 44_100, [192_000, 128_000, 64_000], (8, 11), 1);
    let Ok(header) = parse_vorbis_ident(&packet) else {
        panic!("valid Vorbis identification header should parse");
    };

    assert_eq!(
        header,
        VorbisIdentHeader {
            version: 0,
            channels: 2,
            sample_rate: 44_100,
            bitrate_max: 192_000,
            bitrate_nominal: 128_000,
            bitrate_min: 64_000,
            blocksize_0: 256,
            blocksize_1: 2048,
        },
        "parsed Vorbis header fields should match input"
    );
}

#[test]
fn parse_vorbis_ident_rejects_malformed_headers() {
    // Truncated packet
    assert_eq!(
        parse_vorbis_ident(b"\x01vorbis\x00\x00"),
        Err(OggError::Truncated),
        "short Vorbis packet must return Truncated"
    );

    // Wrong magic
    let mut bad_magic = make_vorbis_ident_packet(2, 44_100, [0, 0, 0], (8, 11), 1);
    bad_magic[0] = 0x03;
    assert!(
        matches!(
            parse_vorbis_ident(&bad_magic),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "wrong packet type magic must fail"
    );

    // Non-zero version
    let mut bad_version = make_vorbis_ident_packet(2, 44_100, [0, 0, 0], (8, 11), 1);
    bad_version[7] = 1;
    assert!(
        matches!(
            parse_vorbis_ident(&bad_version),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "Vorbis version != 0 must fail"
    );

    // Zero channels
    let zero_ch = make_vorbis_ident_packet(0, 44_100, [0, 0, 0], (8, 11), 1);
    assert_eq!(
        parse_vorbis_ident(&zero_ch),
        Err(OggError::UnsupportedChannels(0)),
        "0 channels must return UnsupportedChannels(0)"
    );

    // Zero sample rate
    let zero_rate = make_vorbis_ident_packet(2, 0, [0, 0, 0], (8, 11), 1);
    assert!(
        matches!(
            parse_vorbis_ident(&zero_rate),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "0 Hz sample rate must fail"
    );

    // Blocksize exp0 > exp1
    let inverted_bs = make_vorbis_ident_packet(2, 44_100, [0, 0, 0], (11, 8), 1);
    assert!(
        matches!(
            parse_vorbis_ident(&inverted_bs),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "blocksize_0 > blocksize_1 must fail"
    );

    // Out-of-range blocksize exponent
    let tiny_bs = make_vorbis_ident_packet(2, 44_100, [0, 0, 0], (5, 11), 1);
    assert!(
        matches!(
            parse_vorbis_ident(&tiny_bs),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "blocksize exponent < 6 must fail"
    );

    // Framing bit == 0
    let bad_framing = make_vorbis_ident_packet(2, 44_100, [0, 0, 0], (8, 11), 0);
    assert!(
        matches!(
            parse_vorbis_ident(&bad_framing),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "Vorbis framing bit 0 must fail"
    );
}

#[test]
fn vorbis_stream_probe_and_duration_from_eos_granule() {
    let ident_pkt = make_vorbis_ident_packet(2, 44_100, [-1, 128_000, -1], (8, 11), 1);
    let mut stream = Vec::new();
    stream.extend_from_slice(&build_ogg_page(10, 0, 0, OGG_HEADER_BOS, &ident_pkt));
    stream.extend_from_slice(&build_ogg_page(10, 1, 0, 0, b"\x03vorbiscomment"));
    stream.extend_from_slice(&build_ogg_page(10, 2, 44_100, 0, b"audio frame 1"));
    stream.extend_from_slice(&build_ogg_page(
        10,
        3,
        88_200,
        OGG_HEADER_EOS,
        b"audio frame 2",
    ));

    let Ok(probe) = probe_ogg_audio(&stream) else {
        panic!("Vorbis Ogg stream should probe cleanly");
    };
    assert!(
        matches!(probe, OggAudioProbe::Vorbis(h) if h.channels == 2 && h.sample_rate == 44_100),
        "probe should identify 44.1 kHz stereo Vorbis, got {probe:?}"
    );
    assert_eq!(
        probe.sample_rate(),
        44_100,
        "probe sample_rate helper should return 44100"
    );
    assert_eq!(probe.channels(), 2, "probe channels helper should return 2");

    let Ok(duration_ms) = compute_ogg_duration_ms(&stream, &probe) else {
        panic!("Vorbis duration should compute cleanly");
    };
    assert_eq!(
        duration_ms, 2000,
        "88200 samples at 44100 Hz must be exactly 2000 ms"
    );
}

#[test]
fn parse_opus_head_parses_stereo_and_multichannel_headers() {
    let stereo_pkt = make_opus_head_packet(2, 312, 44_100, -256, 0);
    let Ok(stereo) = parse_opus_head(&stereo_pkt) else {
        panic!("valid stereo OpusHead should parse");
    };
    assert_eq!(
        stereo,
        OpusHead {
            version: 1,
            channels: 2,
            pre_skip: 312,
            input_sample_rate: 44_100,
            output_gain_q8: -256,
            channel_mapping_family: 0,
        },
        "stereo OpusHead fields should match input"
    );
    assert_eq!(
        OPUS_OUTPUT_SAMPLE_RATE, 48_000,
        "Opus output sample rate constant must be 48000 Hz"
    );

    // 5.1 surround (6 channels, mapping family 1)
    let mut surround_pkt = make_opus_head_packet(6, 384, 48_000, 0, 1);
    surround_pkt.push(4); // stream_count
    surround_pkt.push(2); // coupled_count
    surround_pkt.extend_from_slice(&[0, 4, 1, 2, 3, 5]); // 6-channel mapping
    let Ok(surround) = parse_opus_head(&surround_pkt) else {
        panic!("valid 6-channel OpusHead should parse");
    };
    assert_eq!(
        surround.channels, 6,
        "surround OpusHead should report 6 channels"
    );
    assert_eq!(
        surround.channel_mapping_family, 1,
        "surround OpusHead should report mapping family 1"
    );
}

#[test]
fn parse_opus_head_rejects_malformed_headers() {
    assert_eq!(
        parse_opus_head(b"OpusHead\x01\x02"),
        Err(OggError::Truncated),
        "short OpusHead must return Truncated"
    );

    let mut bad_magic = make_opus_head_packet(2, 312, 48_000, 0, 0);
    bad_magic[4] = b'X';
    assert!(
        matches!(
            parse_opus_head(&bad_magic),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "invalid OpusHead magic must fail"
    );

    let mut bad_version = make_opus_head_packet(2, 312, 48_000, 0, 0);
    bad_version[8] = 2;
    assert!(
        matches!(
            parse_opus_head(&bad_version),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "OpusHead version != 1 must fail"
    );

    let zero_ch = make_opus_head_packet(0, 312, 48_000, 0, 0);
    assert_eq!(
        parse_opus_head(&zero_ch),
        Err(OggError::UnsupportedChannels(0)),
        "0 channels must return UnsupportedChannels(0)"
    );

    let fam0_three_ch = make_opus_head_packet(3, 312, 48_000, 0, 0);
    assert_eq!(
        parse_opus_head(&fam0_three_ch),
        Err(OggError::UnsupportedChannels(3)),
        "mapping family 0 with >2 channels must return UnsupportedChannels"
    );

    // Mapping family 1 missing its mapping table bytes
    let truncated_fam1 = make_opus_head_packet(6, 312, 48_000, 0, 1);
    assert_eq!(
        parse_opus_head(&truncated_fam1),
        Err(OggError::Truncated),
        "mapping family 1 without channel mapping table must return Truncated"
    );

    // Invalid mapping table (coupled > stream_count)
    let mut bad_map = make_opus_head_packet(2, 312, 48_000, 0, 1);
    bad_map.extend_from_slice(&[1, 2, 0, 1]);
    assert!(
        matches!(
            parse_opus_head(&bad_map),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "coupled_count > stream_count must fail"
    );
}

#[test]
fn opus_stream_probe_and_pre_skip_duration_adjustment() {
    let head_pkt = make_opus_head_packet(1, 312, 22_050, 128, 0);
    let mut stream = Vec::new();
    stream.extend_from_slice(&build_ogg_page(77, 0, 0, OGG_HEADER_BOS, &head_pkt));
    stream.extend_from_slice(&build_ogg_page(
        77,
        1,
        0,
        0,
        b"OpusTags\x00\x00\x00\x00\x00\x00\x00\x00",
    ));
    stream.extend_from_slice(&build_ogg_page(
        77,
        2,
        48_312,
        OGG_HEADER_EOS,
        b"opus audio packet",
    ));

    let Ok(probe) = probe_ogg_audio(&stream) else {
        panic!("Opus Ogg stream should probe cleanly");
    };
    assert!(
        matches!(probe, OggAudioProbe::Opus(h) if h.channels == 1 && h.pre_skip == 312),
        "probe should detect mono Opus with pre_skip=312, got {probe:?}"
    );
    assert_eq!(
        probe.sample_rate(),
        OPUS_OUTPUT_SAMPLE_RATE,
        "Opus probe sample rate must always be 48000 Hz regardless of input_sample_rate"
    );

    let Ok(duration_ms) = compute_ogg_duration_ms(&stream, &probe) else {
        panic!("Opus duration should compute cleanly");
    };
    assert_eq!(
        duration_ms, 1000,
        "(48312 - 312) samples at 48000 Hz must be exactly 1000 ms"
    );

    // Granule smaller than pre_skip must saturate to 0 ms without underflow.
    let mut tiny_stream = Vec::new();
    tiny_stream.extend_from_slice(&build_ogg_page(78, 0, 0, OGG_HEADER_BOS, &head_pkt));
    tiny_stream.extend_from_slice(&build_ogg_page(78, 1, 100, OGG_HEADER_EOS, b"tiny"));
    let Ok(tiny_ms) = compute_ogg_duration_ms(&tiny_stream, &probe) else {
        panic!("short Opus stream should saturate cleanly");
    };
    assert_eq!(tiny_ms, 0, "granule < pre_skip must clamp to 0 ms");

    // Stream without EOS page must return Truncated.
    let no_eos = build_ogg_page(79, 0, 0, OGG_HEADER_BOS, &head_pkt);
    assert_eq!(
        compute_ogg_duration_ms(&no_eos, &probe),
        Err(OggError::Truncated),
        "stream lacking an EOS page must return Truncated"
    );
}

#[test]
fn probe_ogg_audio_distinguishes_vorbis_opus_and_rejects_unknown_or_non_bos() {
    let vorbis_page = build_ogg_page(
        1,
        0,
        0,
        OGG_HEADER_BOS,
        &make_vorbis_ident_packet(1, 22_050, [0, 0, 0], (8, 10), 1),
    );
    let opus_page = build_ogg_page(
        2,
        0,
        0,
        OGG_HEADER_BOS,
        &make_opus_head_packet(2, 312, 48_000, 0, 0),
    );
    let unknown_page = build_ogg_page(3, 0, 0, OGG_HEADER_BOS, b"\x80theora\x03\x02\x01");
    let non_bos_page = build_ogg_page(4, 0, 0, 0, &make_opus_head_packet(2, 312, 48_000, 0, 0));

    assert!(
        matches!(probe_ogg_audio(&vorbis_page), Ok(OggAudioProbe::Vorbis(_))),
        "Vorbis BOS page must probe as Vorbis"
    );
    assert!(
        matches!(probe_ogg_audio(&opus_page), Ok(OggAudioProbe::Opus(_))),
        "Opus BOS page must probe as Opus"
    );
    assert!(
        matches!(
            probe_ogg_audio(&unknown_page),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "unknown codec header must return InvalidCodecHeader"
    );
    assert!(
        matches!(
            probe_ogg_audio(&non_bos_page),
            Err(OggError::InvalidCodecHeader(_))
        ),
        "first page without BOS flag must be rejected"
    );
}

#[test]
fn mumble_coordinate_and_direction_conversion_is_orthonormal_and_flips_handedness() {
    // Verify scale constants are consistent with 1 inch = 0.0254 m.
    let product = Q3_INCHES_PER_METER * Q3_MUMBLE_DEFAULT_SCALE;
    assert!(
        (product - 1.0).abs() < 1e-5,
        "Q3_INCHES_PER_METER * Q3_MUMBLE_DEFAULT_SCALE must equal ~1.0, got {product}"
    );

    // Position conversion swaps Y and Z and applies scale (CL_UpdateMumble).
    let q3_pos = [100.0_f32, -200.0, 50.0];
    let mumble_pos = q3_to_mumble_coords(q3_pos, Q3_MUMBLE_DEFAULT_SCALE);
    assert!(
        (mumble_pos[0] - 2.54).abs() < 1e-5
            && (mumble_pos[1] - 1.27).abs() < 1e-5
            && (mumble_pos[2] - (-5.08)).abs() < 1e-5,
        "q3_to_mumble_coords mismatch: {mumble_pos:?}"
    );

    // Basis vectors: Q3 Z-up maps to Mumble Y-up.
    assert_eq!(
        q3_to_mumble_dir([0.0, 0.0, 1.0]),
        [0.0, 1.0, 0.0],
        "Q3 +Z up must map to Mumble +Y up"
    );
    assert_eq!(
        q3_to_mumble_dir([1.0, 0.0, 0.0]),
        [1.0, 0.0, 0.0],
        "Q3 +X maps to Mumble +X"
    );
    assert_eq!(
        q3_to_mumble_dir([0.0, 1.0, 0.0]),
        [0.0, 0.0, 1.0],
        "Q3 +Y maps to Mumble +Z"
    );

    // Arbitrary rotated right-handed orthonormal triad in Q3: (fwd, left, up) with fwd x left = up.
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    let q3_fwd = [inv_sqrt2, inv_sqrt2, 0.0];
    let q3_left = [-inv_sqrt2, inv_sqrt2, 0.0];
    let q3_up = [0.0, 0.0, 1.0];

    let m_fwd = q3_to_mumble_dir(q3_fwd);
    let m_left = q3_to_mumble_dir(q3_left);
    let m_up = q3_to_mumble_dir(q3_up);

    assert!(
        (dot(m_fwd, m_fwd) - 1.0).abs() < 1e-6
            && (dot(m_left, m_left) - 1.0).abs() < 1e-6
            && (dot(m_up, m_up) - 1.0).abs() < 1e-6,
        "direction conversion must preserve unit norms"
    );
    assert!(
        dot(m_fwd, m_left).abs() < 1e-6
            && dot(m_fwd, m_up).abs() < 1e-6
            && dot(m_left, m_up).abs() < 1e-6,
        "direction conversion must preserve mutual orthogonality"
    );

    // In Mumble's left-handed frame, right = top x front; verify this equals -m_left.
    let m_right = cross(m_up, m_fwd);
    assert!(
        (m_right[0] + m_left[0]).abs() < 1e-6
            && (m_right[1] + m_left[1]).abs() < 1e-6
            && (m_right[2] + m_left[2]).abs() < 1e-6,
        "Mumble left-handed (top x front) must point right (-m_left): right={m_right:?}, left={m_left:?}"
    );
}

#[test]
fn mumble_link_state_tick_monotonicity_and_unlink_lifecycle() {
    let mut state = MumbleLinkState::new("ioquake3");
    assert_eq!(
        state.status(),
        MumbleLinkStatus::Linked,
        "new state must start linked"
    );
    assert!(state.is_linked(), "is_linked must return true initially");
    assert_eq!(
        state.frame().ui_version,
        MUMBLE_UI_VERSION,
        "ui_version must be 2"
    );
    assert_eq!(state.frame().ui_tick, 0, "initial ui_tick must be 0");

    let mut prev_tick = state.frame().ui_tick;
    for step in 1_u32..=5 {
        state.update_position_and_axes(
            [f32::from(u16::try_from(step).unwrap_or(0)), 0.0, 10.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        );
        let tick = state.frame().ui_tick;
        assert!(
            tick > prev_tick,
            "ui_tick must increase monotonically: prev={prev_tick}, now={tick}"
        );
        assert_eq!(
            state.frame().f_avatar_position,
            state.frame().f_camera_position,
            "update_position_and_axes must sync camera and avatar position"
        );
        prev_tick = tick;
    }

    // Independent avatar and camera update.
    state.update_avatar_and_camera(
        [10.0, 20.0, 30.0],
        [1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [40.0, 50.0, 60.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
    );
    assert_eq!(
        state.frame().ui_tick,
        prev_tick + 1,
        "update_avatar_and_camera must increment ui_tick"
    );
    assert_ne!(
        state.frame().f_avatar_position,
        state.frame().f_camera_position,
        "camera and avatar positions should differ after independent update"
    );

    // Unlink clears state and ignores subsequent mutations.
    state.unlink();
    assert_eq!(
        state.status(),
        MumbleLinkStatus::Unlinked,
        "status must be Unlinked after unlink()"
    );
    assert!(
        !state.is_linked(),
        "is_linked must return false after unlink"
    );
    assert_eq!(state.frame().ui_tick, 0, "unlink must reset ui_tick to 0");
    assert_eq!(
        state.frame().ui_version,
        0,
        "unlink must reset ui_version to 0"
    );

    state.update_position_and_axes([1.0, 2.0, 3.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    state.set_identity("ignored");
    state.set_context(b"ignored");
    assert_eq!(
        state.frame().ui_tick,
        0,
        "updates after unlink must be ignored"
    );
    assert!(
        state.frame().identity.is_empty(),
        "set_identity after unlink must be ignored"
    );
    assert!(
        state.frame().context.is_empty(),
        "set_context after unlink must be ignored"
    );
}

#[test]
fn mumble_link_binary_linked_mem_layout_matches_c_offsets() {
    let mut state = MumbleLinkState::new("ioquake3");
    state.set_scale(0.0254);
    state.set_identity("Sarge#42");
    state.set_context(b"q3dm17:server-1");
    state.set_description("Quake III Arena Mumble positional audio");
    state.update_position_and_axes([100.0, 200.0, 50.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);

    let bytes = state.serialize_binary_header();
    assert_eq!(
        bytes.len(),
        MUMBLE_LINKED_MEM_SIZE,
        "serialized LinkedMem size must match exact C struct layout"
    );

    // Exact C LinkedMem field offsets:
    let name_offset = 44;
    let cam_pos_offset = name_offset + MUMBLE_NAME_CHARS * MUMBLE_WCHAR_SIZE;
    let cam_front_offset = cam_pos_offset + 12;
    let cam_top_offset = cam_front_offset + 12;
    let identity_offset = cam_top_offset + 12;
    let context_len_offset = identity_offset + MUMBLE_IDENTITY_CHARS * MUMBLE_WCHAR_SIZE;
    let context_offset = context_len_offset + 4;
    let description_offset = context_offset + MUMBLE_CONTEXT_MAX_LEN;

    assert_eq!(
        read_u32_le_test(&bytes, 0),
        MUMBLE_UI_VERSION,
        "uiVersion at offset 0 must be 2"
    );
    assert_eq!(
        read_u32_le_test(&bytes, 4),
        1,
        "uiTick at offset 4 must be 1"
    );

    let expected_pos = q3_to_mumble_coords([100.0, 200.0, 50.0], 0.0254);
    assert_eq!(
        read_vec3_le_test(&bytes, 8),
        expected_pos,
        "fAvatarPosition at offset 8 must match"
    );
    assert_eq!(
        read_vec3_le_test(&bytes, 20),
        [1.0, 0.0, 0.0],
        "fAvatarFront at offset 20 must match"
    );
    assert_eq!(
        read_vec3_le_test(&bytes, 32),
        [0.0, 1.0, 0.0],
        "fAvatarTop at offset 32 must match"
    );
    assert_eq!(
        read_wchar_string_test(&bytes, name_offset, MUMBLE_NAME_CHARS),
        "ioquake3",
        "name wchar field must match"
    );
    assert_eq!(
        read_vec3_le_test(&bytes, cam_pos_offset),
        expected_pos,
        "fCameraPosition must match"
    );
    assert_eq!(
        read_vec3_le_test(&bytes, cam_front_offset),
        [1.0, 0.0, 0.0],
        "fCameraFront must match"
    );
    assert_eq!(
        read_vec3_le_test(&bytes, cam_top_offset),
        [0.0, 1.0, 0.0],
        "fCameraTop must match"
    );
    assert_eq!(
        read_wchar_string_test(&bytes, identity_offset, MUMBLE_IDENTITY_CHARS),
        "Sarge#42",
        "identity wchar field must match"
    );
    assert_eq!(
        read_u32_le_test(&bytes, context_len_offset),
        15,
        "context_len must equal 15"
    );
    assert_eq!(
        &bytes[context_offset..context_offset + 15],
        b"q3dm17:server-1",
        "context bytes must match"
    );
    assert!(
        bytes[context_offset + 15..context_offset + MUMBLE_CONTEXT_MAX_LEN]
            .iter()
            .all(|&b| b == 0),
        "unused context bytes must be zero-padded"
    );
    assert_eq!(
        read_wchar_string_test(&bytes, description_offset, MUMBLE_DESCRIPTION_CHARS),
        "Quake III Arena Mumble positional audio",
        "description wchar field must match"
    );
}

#[test]
fn mumble_link_clamps_oversized_identity_context_and_description() {
    let mut state = MumbleLinkState::new("ioquake3");
    let long_identity = "A".repeat(400);
    let long_context = vec![0x7E_u8; 400];
    let long_desc = "D".repeat(3000);
    state.set_identity(long_identity);
    state.set_context(&long_context);
    state.set_description(long_desc);

    assert_eq!(
        state.frame().identity.chars().count(),
        MUMBLE_IDENTITY_CHARS - 1,
        "identity must truncate to leave room for NUL terminator"
    );
    assert_eq!(
        state.frame().context.len(),
        MUMBLE_CONTEXT_MAX_LEN,
        "context must clamp to 256 bytes"
    );
    assert_eq!(
        state.frame().description.chars().count(),
        MUMBLE_DESCRIPTION_CHARS - 1,
        "description must truncate to leave room for NUL terminator"
    );

    let context_len_offset =
        44 + MUMBLE_NAME_CHARS * MUMBLE_WCHAR_SIZE + 36 + MUMBLE_IDENTITY_CHARS * MUMBLE_WCHAR_SIZE;
    let clamped_bytes = state.serialize_binary_header();
    assert_eq!(
        clamped_bytes.len(),
        MUMBLE_LINKED_MEM_SIZE,
        "oversized fields must not alter serialized LinkedMem byte size"
    );
    assert_eq!(
        read_u32_le_test(&clamped_bytes, context_len_offset),
        256,
        "clamped context_len must be 256"
    );
}

#[test]
fn ogg_error_display_and_error_trait_cover_all_variants() {
    let errors: [OggError; 6] = [
        OggError::Truncated,
        OggError::InvalidCapturePattern,
        OggError::UnsupportedVersion,
        OggError::ChecksumMismatch {
            expected: 0xDEAD_BEEF,
            actual: 0xCAFE_BABE,
        },
        OggError::InvalidCodecHeader("bad framing".to_owned()),
        OggError::UnsupportedChannels(0),
    ];

    for err in &errors {
        let rendered = err.to_string();
        assert!(
            !rendered.is_empty(),
            "Display output for {err:?} must not be empty"
        );
        let dyn_err: &dyn std::error::Error = err;
        assert!(
            dyn_err.source().is_none(),
            "OggError leaf variants should report no nested source"
        );
    }
}
