use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::mixer::{MAX_CHANNELS, SfxHandle, SoundSystem};
use ioq3_sound::wav::{SoundError, WAV_FORMAT_PCM, parse_wav, resample_sfx};

fn make_wav(
    format: u16,
    channels: u16,
    rate: u32,
    bits_per_sample: u16,
    data: &[u8],
    extra_chunks_before_fmt: &[(&[u8; 4], &[u8])],
    extra_fmt_bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");

    for (tag, payload) in extra_chunks_before_fmt {
        body.extend_from_slice(*tag);
        let Ok(len) = u32::try_from(payload.len()) else {
            panic!("chunk payload fits in u32");
        };
        body.extend_from_slice(&len.to_le_bytes());
        body.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            body.push(0);
        }
    }

    // "fmt " chunk
    let fmt_len = 16 + extra_fmt_bytes.len();
    body.extend_from_slice(b"fmt ");
    let Ok(fmt_len_u32) = u32::try_from(fmt_len) else {
        panic!("fmt len fits in u32");
    };
    body.extend_from_slice(&fmt_len_u32.to_le_bytes());
    body.extend_from_slice(&format.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    let byte_rate = rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    let block_align = channels * (bits_per_sample / 8);
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&bits_per_sample.to_le_bytes());
    body.extend_from_slice(extra_fmt_bytes);
    if fmt_len % 2 == 1 {
        body.push(0);
    }

    // "data" chunk
    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(data.len()) else {
        panic!("data len fits in u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(data);

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("riff len fits in u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[test]
fn parses_8bit_unsigned_mono_wav() {
    let raw = [0_u8, 128, 255];
    let wav = make_wav(WAV_FORMAT_PCM, 1, 11025, 8, &raw, &[], &[]);
    let Ok((info, pcm)) = parse_wav(&wav) else {
        panic!("valid 8-bit mono WAV should parse");
    };

    assert_eq!(info.format, WAV_FORMAT_PCM, "format should be PCM");
    assert_eq!(info.rate, 11025, "rate should be 11025");
    assert_eq!(info.width, 1, "width should be 1 byte");
    assert_eq!(info.channels, 1, "channels should be 1");
    assert_eq!(info.samples, 3, "samples should be 3 frames");
    assert_eq!(info.data_size, 3, "data_size should be 3 bytes");
    assert_eq!(
        pcm,
        vec![-32768, 0, 32512],
        "8-bit unsigned PCM should map to signed i16"
    );
}

#[test]
fn parses_16bit_signed_stereo_wav_with_odd_junk_and_extended_fmt() {
    let samples_i16 = [1000_i16, -1000, 20000, -20000];
    let mut raw = Vec::new();
    for s in samples_i16 {
        raw.extend_from_slice(&s.to_le_bytes());
    }
    let wav = make_wav(
        WAV_FORMAT_PCM,
        2,
        22050,
        16,
        &raw,
        &[(b"JUNK", b"odd")],
        &[0x00, 0x00],
    );

    let Ok((info, pcm)) = parse_wav(&wav) else {
        panic!("valid 16-bit stereo WAV with JUNK should parse");
    };
    assert_eq!(info.rate, 22050, "rate should be 22050");
    assert_eq!(info.width, 2, "width should be 2 bytes");
    assert_eq!(info.channels, 2, "channels should be 2");
    assert_eq!(info.samples, 2, "stereo frame count should be 2");
    assert_eq!(
        pcm,
        samples_i16.to_vec(),
        "16-bit stereo PCM should match input"
    );
}

#[test]
fn parses_data_before_fmt_and_wave_format_extensible_pcm() {
    // 1. WAV where "data" chunk precedes "fmt " chunk.
    let pcm_samples = [1200_i16, -1200, 3400, -3400];
    let mut pcm_bytes = Vec::new();
    for s in pcm_samples {
        pcm_bytes.extend_from_slice(&s.to_le_bytes());
    }
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(pcm_bytes.len()) else {
        panic!("data len fits u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(&pcm_bytes);
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    body.extend_from_slice(&2_u16.to_le_bytes()); // stereo
    body.extend_from_slice(&44_100_u32.to_le_bytes());
    body.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
    body.extend_from_slice(&4_u16.to_le_bytes());
    body.extend_from_slice(&16_u16.to_le_bytes());
    let mut out = Vec::from(*b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("riff len fits u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);

    let Ok((info, decoded)) = parse_wav(&out) else {
        panic!("WAV with data chunk before fmt chunk should parse cleanly");
    };
    assert_eq!(info.rate, 44_100);
    assert_eq!(info.channels, 2);
    assert_eq!(decoded, pcm_samples.to_vec());

    // 2. WAVE_FORMAT_EXTENSIBLE (0xFFFE) wrapping PCM 16-bit stereo.
    let mut extra_extensible = Vec::with_capacity(24);
    extra_extensible.extend_from_slice(&22_u16.to_le_bytes()); // cbSize
    extra_extensible.extend_from_slice(&16_u16.to_le_bytes()); // wValidBitsPerSample
    extra_extensible.extend_from_slice(&3_u32.to_le_bytes()); // dwChannelMask (L+R)
    extra_extensible.extend_from_slice(&[
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B,
        0x71,
    ]); // KSDATAFORMAT_SUBTYPE_PCM
    let ext_wav = make_wav(0xFFFE, 2, 22_050, 16, &pcm_bytes, &[], &extra_extensible);
    let Ok((ext_info, ext_decoded)) = parse_wav(&ext_wav) else {
        panic!("WAVE_FORMAT_EXTENSIBLE PCM WAV should parse cleanly");
    };
    assert_eq!(ext_info.format, WAV_FORMAT_PCM);
    assert_eq!(ext_info.rate, 22_050);
    assert_eq!(ext_decoded, pcm_samples.to_vec());
}

#[test]
fn rejects_malformed_wav_inputs_without_panicking() {
    let empty: &[u8] = &[];
    assert_eq!(
        parse_wav(empty),
        Err(SoundError::InvalidRiffHeader),
        "empty slice should fail with InvalidRiffHeader"
    );

    assert_eq!(
        parse_wav(b"NOTARIFFWAVE"),
        Err(SoundError::InvalidRiffHeader),
        "wrong magic should fail with InvalidRiffHeader"
    );

    // Missing fmt chunk
    let no_fmt = b"RIFF\x04\x00\x00\x00WAVE";
    assert_eq!(
        parse_wav(no_fmt),
        Err(SoundError::MissingFmtChunk),
        "header without fmt chunk should fail with MissingFmtChunk"
    );

    // Negative chunk length
    let mut neg_chunk = Vec::from(*b"RIFF\x10\x00\x00\x00WAVEJUNK");
    neg_chunk.extend_from_slice(&(-4_i32).to_le_bytes());
    assert_eq!(
        parse_wav(&neg_chunk),
        Err(SoundError::InvalidChunkLength),
        "negative chunk length should fail with InvalidChunkLength"
    );

    // Unsupported format tag (e.g. IEEE float = 3)
    let bad_fmt = make_wav(3, 1, 22050, 16, &[0, 0], &[], &[]);
    assert_eq!(
        parse_wav(&bad_fmt),
        Err(SoundError::UnsupportedFormat(3)),
        "non-PCM format tag should fail with UnsupportedFormat"
    );

    // Unsupported channel count (e.g. 6 channels)
    let bad_ch = make_wav(1, 6, 22050, 16, &[0, 0], &[], &[]);
    assert_eq!(
        parse_wav(&bad_ch),
        Err(SoundError::UnsupportedChannels(6)),
        "6 channels should fail with UnsupportedChannels"
    );

    // Unsupported bit depth (e.g. 24-bit)
    let bad_bits = make_wav(1, 1, 22050, 24, &[0, 0, 0], &[], &[]);
    assert_eq!(
        parse_wav(&bad_bits),
        Err(SoundError::UnsupportedBitDepth(24)),
        "24-bit depth should fail with UnsupportedBitDepth"
    );

    // Zero sample rate
    let bad_rate = make_wav(1, 1, 0, 16, &[0, 0], &[], &[]);
    assert_eq!(
        parse_wav(&bad_rate),
        Err(SoundError::UnsupportedSampleRate(0)),
        "zero sample rate should fail with UnsupportedSampleRate"
    );

    // Truncated data chunk
    let mut trunc = make_wav(1, 1, 22050, 16, &[1, 2, 3, 4], &[], &[]);
    trunc.pop();
    assert_eq!(
        parse_wav(&trunc),
        Err(SoundError::TruncatedData),
        "truncated data chunk should fail with TruncatedData"
    );
}

#[test]
fn resamples_mono_and_stereo_pcm() {
    let mono = [100_i16, 200, 300, 400];
    assert_eq!(
        resample_sfx(&mono, 22050, 1, 22050),
        mono.to_vec(),
        "matching rates should return identical samples"
    );

    assert_eq!(
        resample_sfx(&mono, 11025, 1, 22050),
        vec![100, 100, 200, 200, 300, 300, 400, 400],
        "2x upsampling should duplicate each mono sample"
    );

    assert_eq!(
        resample_sfx(&mono, 44100, 1, 22050),
        vec![100, 300],
        "2x downsampling should decimate every other mono sample"
    );

    let stereo = [10_i16, -10, 20, -20];
    assert_eq!(
        resample_sfx(&stereo, 22050, 2, 44100),
        vec![10, -10, 10, -10, 20, -20, 20, -20],
        "2x stereo upsampling should preserve L/R pairs"
    );

    assert!(
        resample_sfx(&[], 22050, 1, 44100).is_empty(),
        "empty input should return empty output"
    );
    assert!(
        resample_sfx(&mono, 0, 1, 22050).is_empty(),
        "zero input rate should return empty output"
    );
}

#[test]
fn spatializes_stereo_pan_and_distance_falloff() {
    let listener_origin = [0.0_f32, 0.0, 0.0];
    let listener_right = [1.0_f32, 0.0, 0.0];

    // Directly to the right within full-volume radius (50 < 80)
    let (l, r) =
        SoundSystem::spatialize_origin(listener_origin, listener_right, [50.0, 0.0, 0.0], 200);
    assert_eq!((l, r), (0, 200), "sound on right should pan fully right");

    // Directly to the left within full-volume radius
    let (l, r) =
        SoundSystem::spatialize_origin(listener_origin, listener_right, [-50.0, 0.0, 0.0], 200);
    assert_eq!((l, r), (200, 0), "sound on left should pan fully left");

    // Directly ahead (dot == 0) within full-volume radius
    let (l, r) =
        SoundSystem::spatialize_origin(listener_origin, listener_right, [0.0, 50.0, 0.0], 200);
    assert_eq!(
        (l, r),
        (100, 100),
        "sound straight ahead should split equally"
    );

    // Distance attenuation: 80 + 625 = 705 -> dist_factor = 1.0 - 625 * 0.0008 = 0.5
    let (l, r) =
        SoundSystem::spatialize_origin(listener_origin, listener_right, [0.0, 705.0, 0.0], 200);
    assert_eq!(
        (l, r),
        (50, 50),
        "distance 705 ahead should attenuate by 0.5"
    );

    // Beyond full attenuation (80 + 1250 = 1330)
    let (l, r) =
        SoundSystem::spatialize_origin(listener_origin, listener_right, [0.0, 1400.0, 0.0], 200);
    assert_eq!(
        (l, r),
        (0, 0),
        "sound beyond clip distance should be silent"
    );
}

#[test]
fn mixes_channels_and_clamps_overflow() {
    let mut sys = SoundSystem::new();
    let sfx = sys.register_sound(vec![30000_i16, -30000, 1000]);

    // Start 4 local sounds at master_vol = 127:
    // Each contributes (30000 * 127) >> 8 = 14882 per sample -> 4 * 14882 = 59528 -> clamped to i16::MAX.
    for _ in 0..4 {
        sys.start_local_sound(sfx);
    }
    assert_eq!(
        sys.active_channel_count(),
        4,
        "4 channels should be active before mixing"
    );

    let mut out = [0_i16; 8];
    sys.mix_samples(&mut out);

    assert_eq!(
        out[0],
        i16::MAX,
        "positive overflow should clamp to i16::MAX"
    );
    assert_eq!(out[1], i16::MAX, "right positive overflow should clamp");
    assert_eq!(
        out[2],
        i16::MIN,
        "negative overflow should clamp to i16::MIN"
    );
    assert_eq!(out[3], i16::MIN, "right negative overflow should clamp");

    let Ok(expected_third) = i16::try_from(((1000_i32 * 127) >> 8) * 4) else {
        panic!("expected_third fits in i16");
    };
    assert_eq!(out[4], expected_third, "third frame should mix linearly");
    assert_eq!(out[6], 0, "fourth frame should be silent after sfx ends");
    assert_eq!(
        sys.active_channel_count(),
        0,
        "channels should deactivate once sfx finishes"
    );
}

#[test]
fn updates_listener_and_steals_oldest_when_channels_full() {
    let mut sys = SoundSystem::new();
    let sfx = sys.register_sound(vec![1000_i16; 64]);
    sys.update_listener([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    sys.start_sound(Some([50.0, 0.0, 0.0]), 1, sfx);

    assert_eq!(
        sys.channels()[0].right_vol,
        127,
        "initially sound is on listener's right"
    );
    assert_eq!(sys.channels()[0].left_vol, 0, "initially left_vol is 0");

    // Move listener so sound is now on the left
    sys.update_listener([100.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    assert_eq!(
        sys.channels()[0].left_vol,
        127,
        "after moving listener past sound, left_vol should be 127"
    );
    assert_eq!(
        sys.channels()[0].right_vol,
        0,
        "after moving listener past sound, right_vol should be 0"
    );

    // Fill all MAX_CHANNELS + 5 extra sounds
    for i in 0..(MAX_CHANNELS + 5) {
        let Ok(ent) = i32::try_from(i) else {
            panic!("channel index fits in i32");
        };
        sys.start_sound(None, ent, sfx);
    }
    assert_eq!(
        sys.active_channel_count(),
        MAX_CHANNELS,
        "active channel count should cap at MAX_CHANNELS"
    );

    // Invalid handle should be ignored safely
    sys.start_sound(None, 0, SfxHandle(9999));
    assert_eq!(
        sys.active_channel_count(),
        MAX_CHANNELS,
        "invalid handle should not alter active channels"
    );
}

#[test]
fn parses_and_mixes_real_q3a_wav_assets_when_present() {
    let baseq3 = Path::new("/mnt/TOSHIBA2TB/Games/q3a/baseq3");
    if !baseq3.is_dir() {
        return;
    }

    let Ok(pak) = PakSet::open(baseq3) else {
        panic!("should open baseq3 pk3 archives");
    };
    let candidates = [
        "sound/weapons/rocket/rocklf1a.wav",
        "sound/weapons/plasma/hyprbf1a.wav",
        "sound/items/n_health.wav",
        "sound/misc/menu1.wav",
    ];

    let mut sys = SoundSystem::new();
    let mut loaded = 0_usize;

    for path in candidates {
        let Ok(maybe_bytes) = pak.read_file(path) else {
            panic!("pk3 read should not error for {path}");
        };
        if let Some(bytes) = maybe_bytes {
            let Ok((info, pcm)) = parse_wav(&bytes) else {
                panic!("real Q3A WAV {path} should parse cleanly");
            };
            assert_eq!(info.format, WAV_FORMAT_PCM, "{path} should be PCM");
            assert!(!pcm.is_empty(), "{path} should decode non-empty PCM");
            let resampled = resample_sfx(&pcm, info.rate, info.channels, 22050);
            assert!(!resampled.is_empty(), "{path} should resample cleanly");
            let handle = sys.register_sound(resampled);
            sys.start_local_sound(handle);
            loaded += 1;
        }
    }

    assert!(
        loaded > 0,
        "expected at least one real Q3A .wav asset in {baseq3:?}"
    );

    let mut mixed = vec![0_i16; 1024];
    sys.mix_samples(&mut mixed);
    assert!(
        mixed.iter().any(|&s| s != 0),
        "mixing real Q3A WAV assets should produce non-zero audio"
    );
}
