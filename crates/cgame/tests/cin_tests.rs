//! Integration tests for the `RoQ` cinematic video and audio decoder (`crates/cgame/src/cin.rs`).

use ioq3_cgame::cin::{
    CinStatus, LoopMode, Quad4Op, Quad8Op, ROQ_AUDIO_SAMPLE_RATE, ROQ_DEFAULT_FPS, ROQ_IDENT,
    ROQ_MAX_CHUNK_SIZE, ROQ_QUAD_CODEBOOK, ROQ_QUAD_HANG, ROQ_QUAD_INFO, ROQ_QUAD_JPEG,
    ROQ_SOUND_MONO, RoqAudioChannels, RoqChunk, RoqChunkHeader, RoqCodebook2x2, RoqCodebook4x4,
    RoqDecoder, RoqEncoder, RoqError, RoqStep, RoqVideoFrame, RoqYuvTables, build_roq_chunk,
    decode_dpcm_mono, decode_dpcm_mono_to_stereo, decode_dpcm_stereo, encode_motion_byte,
    parse_roq_chunk, roq_sqr_table,
};

fn assert_rect_color(
    frame: &RoqVideoFrame,
    rect: (u32, u32, u32, u32),
    expected: [u8; 4],
    label: &str,
) {
    let (x0, y0, w, h) = rect;
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let actual = frame.pixel(x, y);
            assert_eq!(
                actual,
                Some(expected),
                "{label}: pixel mismatch at ({x}, {y})"
            );
        }
    }
}

#[test]
fn header_validation_accepts_valid_magic_and_fps() {
    let stream_24 = RoqEncoder::new(24).finish();
    let dec_24 = RoqDecoder::open(&stream_24).expect("valid 24 fps RoQ header should open");
    assert_eq!(dec_24.fps(), 24, "explicit FPS should be preserved");
    assert_eq!(
        dec_24.status(),
        CinStatus::Play,
        "newly opened decoder should be in Play state"
    );

    let stream_zero_fps = RoqEncoder::new(0).finish();
    let dec_default =
        RoqDecoder::open(&stream_zero_fps).expect("0 fps header should default to 30 fps");
    assert_eq!(
        dec_default.fps(),
        ROQ_DEFAULT_FPS,
        "zero header FPS must default to 30 FPS like cl_cin.c"
    );
}

#[test]
fn header_validation_rejects_bad_magic_and_truncation() {
    let short = [0x84_u8, 0x10, 0xff, 0xff];
    assert_eq!(
        RoqDecoder::open(&short).unwrap_err(),
        RoqError::TruncatedHeader { actual_len: 4 },
        "header shorter than 8 bytes must fail with TruncatedHeader"
    );

    let bad_magic = [0x34_u8, 0x12, 0xff, 0xff, 0xff, 0xff, 30, 0];
    assert_eq!(
        RoqDecoder::open(&bad_magic).unwrap_err(),
        RoqError::InvalidMagic { found: 0x1234 },
        "wrong magic must fail with InvalidMagic"
    );

    let swapped_magic = [0x10_u8, 0x84, 0xff, 0xff, 0xff, 0xff, 30, 0];
    assert_eq!(
        RoqDecoder::open(&swapped_magic).unwrap_err(),
        RoqError::InvalidMagic { found: 0x8410 },
        "byte-swapped magic must be rejected"
    );
}

#[test]
fn chunk_validation_catches_truncated_oversized_and_invalid_dimensions() {
    // Truncated chunk header (3 trailing bytes after valid file header).
    let mut bytes = RoqEncoder::new(30).finish();
    bytes.extend_from_slice(&[0x01, 0x10, 0x08]);
    let mut dec = RoqDecoder::open(&bytes).expect("file header is valid");
    assert!(
        matches!(
            dec.decode_next_frame(),
            Err(RoqError::TruncatedChunk { chunk_id: 0, .. })
        ),
        "partial 8-byte chunk header must report TruncatedChunk"
    );

    // Declared payload larger than remaining stream bytes.
    let mut trunc_payload = RoqEncoder::new(30).finish();
    let hdr = RoqChunkHeader {
        id: ROQ_QUAD_INFO,
        size: 8,
        arg: 0,
    };
    trunc_payload.extend_from_slice(&hdr.to_bytes());
    trunc_payload.extend_from_slice(&[16, 0, 16, 0]);
    let mut dec_trunc = RoqDecoder::open(&trunc_payload).expect("file header is valid");
    assert_eq!(
        dec_trunc.decode_next_frame().unwrap_err(),
        RoqError::TruncatedChunk {
            chunk_id: ROQ_QUAD_INFO,
            expected: 8,
            available: 4,
        },
        "truncated chunk payload must report exact expected vs available bytes"
    );

    // Oversized chunk exceeding ROQ_MAX_CHUNK_SIZE.
    let mut huge = RoqEncoder::new(30).finish();
    let huge_hdr = RoqChunkHeader {
        id: ROQ_SOUND_MONO,
        size: ROQ_MAX_CHUNK_SIZE + 1,
        arg: 0,
    };
    huge.extend_from_slice(&huge_hdr.to_bytes());
    let mut dec_huge = RoqDecoder::open(&huge).expect("file header is valid");
    assert_eq!(
        dec_huge.decode_next_frame().unwrap_err(),
        RoqError::ChunkTooLarge {
            chunk_id: ROQ_SOUND_MONO,
            size: ROQ_MAX_CHUNK_SIZE + 1,
        },
        "chunk size above 65536 must fail with ChunkTooLarge"
    );

    // Invalid dimensions in ROQ_QUAD_INFO (zero, non-multiple of 16, oversized).
    for (w, h) in [(0_u16, 16_u16), (16, 0), (15, 16), (16, 24), (4112, 16)] {
        let mut raw = RoqEncoder::new(30).finish();
        let [w0, w1] = w.to_le_bytes();
        let [h0, h1] = h.to_le_bytes();
        let chunk = build_roq_chunk(ROQ_QUAD_INFO, 0, &[w0, w1, h0, h1, 8, 0, 4, 0])
            .expect("8-byte payload fits chunk limit");
        raw.extend_from_slice(&chunk);
        let mut d = RoqDecoder::open(&raw).expect("file header is valid");
        assert_eq!(
            d.decode_next_frame().unwrap_err(),
            RoqError::InvalidDimensions {
                width: w,
                height: h,
            },
            "dimensions {w}x{h} must be rejected"
        );
    }

    // ROQ_QUAD_VQ before ROQ_QUAD_INFO.
    let mut missing_info = RoqEncoder::new(30);
    missing_info
        .push_quad_vq(0, 0, &[Quad8Op::Mot; 4])
        .expect("encoding VQ chunk should succeed");
    let mut dec_missing = RoqDecoder::open(missing_info.as_bytes()).expect("header is valid");
    assert_eq!(
        dec_missing.decode_next_frame().unwrap_err(),
        RoqError::MissingQuadInfo,
        "VQ frame before ROQ_QUAD_INFO must return MissingQuadInfo"
    );

    // Unknown chunk ID.
    let mut unknown = RoqEncoder::new(30);
    unknown
        .push_raw_chunk(0x1999, 0, &[1, 2, 3, 4])
        .expect("raw chunk build should succeed");
    let mut dec_unknown = RoqDecoder::open(unknown.as_bytes()).expect("header is valid");
    assert_eq!(
        dec_unknown.decode_next_frame().unwrap_err(),
        RoqError::UnknownChunk { chunk_id: 0x1999 },
        "unrecognized chunk ID must fail with UnknownChunk"
    );
}

#[test]
fn yuv_to_rgba_tables_match_ioq3_reference_values() {
    let tables = RoqYuvTables::new();

    // Check ROQ_YY_tab endpoints: (i << 6) | (i >> 2).
    assert_eq!(tables.yy_table()[0], 0, "YY[0] must be 0");
    assert_eq!(
        tables.yy_table()[255],
        (255 << 6) | (255 >> 2),
        "YY[255] must equal (255 << 6) | (255 >> 2)"
    );

    // Pure black (Y=0, neutral chroma U=128, V=128).
    // In ioq3's exact ROQ_GenYUVTables, x = 2*128 - 255 = +1, yielding [1, 0, 1, 255].
    let black = tables.yuv_to_rgba(0, 128, 128);
    assert_eq!(
        black,
        [1, 0, 1, 255],
        "black (Y=0, U=128, V=128) must match ioq3's exact ROQ_GenYUVTables formula"
    );
    assert!(
        black[0] <= 1 && black[1] <= 1 && black[2] <= 1 && black[3] == 255,
        "black luminance must produce near-zero RGB and opaque alpha"
    );

    // Pure white (Y=255, U=128, V=128).
    assert_eq!(
        tables.yuv_to_rgba(255, 128, 128),
        [255, 255, 255, 255],
        "white (Y=255, U=128, V=128) must decode to [255, 255, 255, 255]"
    );

    // Pure red (BT.601 Y=76, U=85, V=255).
    assert_eq!(
        tables.yuv_to_rgba(76, 85, 255),
        [255, 0, 0, 255],
        "red YUV must decode to pure red RGBA"
    );

    // Pure green (BT.601 Y=150, U=43, V=21).
    assert_eq!(
        tables.yuv_to_rgba(150, 43, 21),
        [0, 255, 0, 255],
        "green YUV must decode to pure green RGBA"
    );

    // Pure blue (BT.601 Y=29, U=255, V=107).
    assert_eq!(
        tables.yuv_to_rgba(29, 255, 107),
        [0, 0, 255, 255],
        "blue YUV must decode to pure blue RGBA"
    );

    // Extreme clamping and RGB565 parity:
    // UG[0] = (long)(-11.51248 * -255) = 2935, VG[0] = (long)(-23.35248 * -255 + 32) = 5986,
    // g = (2935 + 5986) >> 6 = 8921 >> 6 = 139.
    assert_eq!(
        tables.yuv_to_rgba(0, 0, 0),
        [0, 139, 0, 255],
        "negative R and B channels must clamp cleanly to 0 while G equals exact ioq3 139"
    );
    assert_eq!(
        tables.yuv_to_rgb565(255, 128, 128),
        0xffff,
        "white RGB565 must equal 0xFFFF"
    );
    assert_eq!(
        tables.yuv_to_rgb565(76, 85, 255),
        0xf800,
        "pure red RGB565 must equal 0xF800"
    );
    assert_eq!(
        tables.yuv_to_rgb565(150, 43, 21),
        0x07e0,
        "pure green RGB565 must equal 0x07E0"
    );
    assert_eq!(
        tables.yuv_to_rgb565(29, 255, 107),
        0x001f,
        "pure blue RGB565 must equal 0x001F"
    );
}

fn build_four_mode_video_stream() -> Result<Vec<u8>, RoqError> {
    let cb_red = RoqCodebook2x2::solid(76, 85, 255);
    let cb_green = RoqCodebook2x2::solid(150, 43, 21);
    let cb_blue = RoqCodebook2x2::solid(29, 255, 107);
    let cb_white = RoqCodebook2x2::solid(255, 128, 128);
    let cb_grad = RoqCodebook2x2 {
        y: [32, 96, 160, 224],
        u: 128,
        v: 128,
    };

    let two = [cb_red, cb_green, cb_blue, cb_white, cb_grad];
    let four = [
        RoqCodebook4x4 {
            indices: [0, 1, 2, 3],
        },
        RoqCodebook4x4::uniform(1),
        RoqCodebook4x4::uniform(2),
    ];

    let mut enc = RoqEncoder::new(30);
    enc.push_quad_info(16, 16)?.push_codebook(&two, &four)?;

    // Frame 0 exercises SLD (8x8 and 4x4), CCC (8x8 -> 4x4 -> 2x2), and MOT.
    let frame0_ops = [
        Quad8Op::Sld(0),
        Quad8Op::Ccc([
            Quad4Op::Sld(0),
            Quad4Op::Ccc([4, 0, 1, 2]),
            Quad4Op::Sld(1),
            Quad4Op::Mot,
        ]),
        Quad8Op::Sld(2),
        Quad8Op::Mot,
    ];
    enc.push_quad_vq(0, 0, &frame0_ops)?;

    // Frame 1 exercises MOT hold, 8x8 FCC, and 4x4 FCC with non-zero global mean (4, -2).
    let mean_x = 4_i8;
    let mean_y = -2_i8;
    let mv_left_8 = encode_motion_byte(-8, 0, mean_x, mean_y).unwrap_or(0);
    let mv_diag_4x4 = encode_motion_byte(4, -4, mean_x, mean_y).unwrap_or(0);
    let frame1_ops = [
        Quad8Op::Mot,
        Quad8Op::Fcc(mv_left_8),
        Quad8Op::Ccc([
            Quad4Op::Fcc(mv_diag_4x4),
            Quad4Op::Mot,
            Quad4Op::Sld(1),
            Quad4Op::Ccc([3, 3, 0, 0]),
        ]),
        Quad8Op::Fcc(mv_left_8),
    ];
    enc.push_quad_vq(mean_x, mean_y, &frame1_ops)?;

    // Frame 2 verifies ping-pong buffering: MOT holds Buffer 0 (Frame 0), FCC copies Buffer 1 (Frame 1).
    let mv_zero = encode_motion_byte(0, 0, 0, 0).unwrap_or(0);
    let frame2_ops = [
        Quad8Op::Mot,
        Quad8Op::Mot,
        Quad8Op::Fcc(mv_zero),
        Quad8Op::Mot,
    ];
    enc.push_quad_vq(0, 0, &frame2_ops)?;
    Ok(enc.finish())
}

#[test]
fn quadtree_vq_frame0_decodes_sld_ccc_and_mot() {
    let tables = RoqYuvTables::new();
    let px_red = tables.yuv_to_rgba(76, 85, 255);
    let px_green = tables.yuv_to_rgba(150, 43, 21);
    let px_blue = tables.yuv_to_rgba(29, 255, 107);
    let px_white = tables.yuv_to_rgba(255, 128, 128);

    let stream = build_four_mode_video_stream().expect("four-mode video stream should build");
    let mut dec = RoqDecoder::open(&stream).expect("stream should open");

    let Some(RoqStep::Video(f0)) = dec.decode_next_frame().expect("frame 0 should decode") else {
        panic!("expected Video step for frame 0");
    };
    assert_eq!(f0.width, 16, "frame 0 width must be 16");
    assert_eq!(f0.height, 16, "frame 0 height must be 16");
    assert_eq!(f0.frame_index, 0, "frame 0 index must be 0");
    assert_eq!(
        dec.dimensions(),
        Some((16, 16)),
        "decoder dimensions should reflect ROQ_QUAD_INFO"
    );

    // (0, 0) 8x8 SLD(0) pixel-doubled quadrants.
    assert_rect_color(&f0, (0, 0, 4, 4), px_red, "f0 vq8[0] top-left");
    assert_rect_color(&f0, (4, 0, 4, 4), px_green, "f0 vq8[0] top-right");
    assert_rect_color(&f0, (0, 4, 4, 4), px_blue, "f0 vq8[0] bottom-left");
    assert_rect_color(&f0, (4, 4, 4, 4), px_white, "f0 vq8[0] bottom-right");

    // (8, 0) 4x4 SLD(0).
    assert_rect_color(&f0, (8, 0, 2, 2), px_red, "f0 vq4[0] top-left");
    assert_rect_color(&f0, (10, 0, 2, 2), px_green, "f0 vq4[0] top-right");
    assert_rect_color(&f0, (8, 2, 2, 2), px_blue, "f0 vq4[0] bottom-left");
    assert_rect_color(&f0, (10, 2, 2, 2), px_white, "f0 vq4[0] bottom-right");

    // (12, 0) 4x4 CCC([4, 0, 1, 2]) including exact 2x2 pixel orientation in cb_grad.
    assert_eq!(
        f0.pixel(12, 0),
        Some(tables.yuv_to_rgba(32, 128, 128)),
        "cb_grad y0 at (12, 0)"
    );
    assert_eq!(
        f0.pixel(13, 0),
        Some(tables.yuv_to_rgba(96, 128, 128)),
        "cb_grad y1 at (13, 0)"
    );
    assert_eq!(
        f0.pixel(12, 1),
        Some(tables.yuv_to_rgba(160, 128, 128)),
        "cb_grad y2 at (12, 1)"
    );
    assert_eq!(
        f0.pixel(13, 1),
        Some(tables.yuv_to_rgba(224, 128, 128)),
        "cb_grad y3 at (13, 1)"
    );
    assert_rect_color(&f0, (14, 0, 2, 2), px_red, "f0 ccc top-right 2x2");
    assert_rect_color(&f0, (12, 2, 2, 2), px_green, "f0 ccc bottom-left 2x2");
    assert_rect_color(&f0, (14, 2, 2, 2), px_blue, "f0 ccc bottom-right 2x2");

    // Remaining blocks: SLD(1), MOT, SLD(2), MOT.
    assert_rect_color(&f0, (8, 4, 4, 4), px_green, "f0 (8,4) 4x4 SLD(1)");
    assert_rect_color(&f0, (12, 4, 4, 4), [0, 0, 0, 0], "f0 (12,4) 4x4 MOT");
    assert_rect_color(&f0, (0, 8, 8, 8), px_blue, "f0 (0,8) 8x8 SLD(2)");
    assert_rect_color(&f0, (8, 8, 8, 8), [0, 0, 0, 0], "f0 (8,8) 8x8 MOT");
}

#[test]
fn quadtree_vq_frame1_and_frame2_decode_fcc_motion_and_ping_pong_mot() {
    let tables = RoqYuvTables::new();
    let px_red = tables.yuv_to_rgba(76, 85, 255);
    let px_green = tables.yuv_to_rgba(150, 43, 21);
    let px_blue = tables.yuv_to_rgba(29, 255, 107);
    let px_white = tables.yuv_to_rgba(255, 128, 128);

    let stream = build_four_mode_video_stream().expect("four-mode video stream should build");
    let mut dec = RoqDecoder::open(&stream).expect("stream should open");
    let _ = dec.decode_next_frame().expect("frame 0 should decode");

    // Frame 1: MOT hold + 8x8 FCC + 4x4 FCC with mean_x=4, mean_y=-2.
    let Some(RoqStep::Video(f1)) = dec.decode_next_frame().expect("frame 1 should decode") else {
        panic!("expected Video step for frame 1");
    };
    assert_eq!(f1.frame_index, 1, "frame 1 index must be 1");
    assert_rect_color(&f1, (0, 0, 4, 4), px_red, "f1 MOT top-left");
    assert_rect_color(&f1, (4, 4, 4, 4), px_white, "f1 MOT bottom-right");
    assert_rect_color(&f1, (8, 0, 4, 4), px_red, "f1 FCC 8x8 top-left");
    assert_rect_color(&f1, (12, 0, 4, 4), px_green, "f1 FCC 8x8 top-right");
    assert_rect_color(&f1, (8, 4, 4, 4), px_blue, "f1 FCC 8x8 bottom-left");
    assert_rect_color(&f1, (12, 4, 4, 4), px_white, "f1 FCC 8x8 bottom-right");
    assert_rect_color(&f1, (0, 8, 4, 4), px_white, "f1 FCC 4x4 from (4,4)");
    assert_rect_color(&f1, (4, 8, 4, 4), px_blue, "f1 MOT 4x4 retained blue");
    assert_rect_color(&f1, (0, 12, 4, 4), px_green, "f1 SLD 4x4 green");
    assert_rect_color(&f1, (4, 12, 4, 2), px_white, "f1 CCC top white");
    assert_rect_color(&f1, (4, 14, 4, 2), px_red, "f1 CCC bottom red");
    assert_rect_color(&f1, (8, 8, 8, 8), px_blue, "f1 FCC 8x8 solid blue");

    // Frame 2: MOT retains Buffer 0 (Frame 0 = zeroed), FCC(0,0) copies Buffer 1 (Frame 1).
    let Some(RoqStep::Video(f2)) = dec.decode_next_frame().expect("frame 2 should decode") else {
        panic!("expected Video step for frame 2");
    };
    assert_eq!(f2.frame_index, 2, "frame 2 index must be 2");
    assert_rect_color(
        &f2,
        (8, 8, 8, 8),
        [0, 0, 0, 0],
        "f2 MOT retains Buffer 0 from Frame 0",
    );
    assert_rect_color(
        &f2,
        (0, 8, 4, 4),
        px_white,
        "f2 FCC(0,0) copies Buffer 1 from Frame 1",
    );
    assert_rect_color(
        &f2,
        (0, 12, 4, 4),
        px_green,
        "f2 FCC(0,0) preserves Frame 1 green sub-block",
    );
}

fn build_32x16_packet_stream() -> Result<Vec<u8>, RoqError> {
    let red = RoqCodebook2x2::solid(76, 85, 255);
    let green = RoqCodebook2x2::solid(150, 43, 21);
    let blue = RoqCodebook2x2::solid(29, 255, 107);
    let white = RoqCodebook2x2::solid(255, 128, 128);

    let mut inner_cb = RoqEncoder::new(30);
    inner_cb.push_codebook(
        &[red, green, blue],
        &[RoqCodebook4x4::uniform(0), RoqCodebook4x4::uniform(1)],
    )?;
    let cb_chunk = inner_cb.finish()[8..].to_vec();

    // 32x16 = two macroblocks = eight 8x8 blocks; subdividing three spans 3 celdata words (20 codes).
    let mut inner_vq = RoqEncoder::new(30);
    let ops_f0 = [
        Quad8Op::Ccc([
            Quad4Op::Sld(0),
            Quad4Op::Sld(1),
            Quad4Op::Ccc([2, 2, 2, 2]),
            Quad4Op::Sld(0),
        ]),
        Quad8Op::Sld(1),
        Quad8Op::Ccc([
            Quad4Op::Ccc([0, 1, 2, 0]),
            Quad4Op::Sld(0),
            Quad4Op::Sld(1),
            Quad4Op::Sld(0),
        ]),
        Quad8Op::Sld(0),
        Quad8Op::Sld(1),
        Quad8Op::Ccc([
            Quad4Op::Sld(1),
            Quad4Op::Sld(0),
            Quad4Op::Sld(1),
            Quad4Op::Ccc([2, 2, 2, 2]),
        ]),
        Quad8Op::Sld(0),
        Quad8Op::Sld(1),
    ];
    inner_vq.push_quad_vq(0, 0, &ops_f0)?;
    let vq_chunk = inner_vq.finish()[8..].to_vec();

    let mut enc = RoqEncoder::new(30);
    enc.push_quad_info(32, 16)?
        .push_raw_chunk(ROQ_QUAD_JPEG, 0, &[0xff, 0xd8, 0xff, 0xd9])?
        .push_raw_chunk(ROQ_QUAD_HANG, 0, &[])?
        .push_packet(&[cb_chunk, vq_chunk])?;

    // Partial codebook update: overwrite only vq2[0] -> white, leaving vq2[1..3] and vq4[0..2] intact.
    enc.push_codebook(&[white], &[])?;
    let ops_f1 = [
        Quad8Op::Ccc([
            Quad4Op::Ccc([0, 1, 2, 0]),
            Quad4Op::Sld(0),
            Quad4Op::Mot,
            Quad4Op::Mot,
        ]),
        Quad8Op::Mot,
        Quad8Op::Mot,
        Quad8Op::Mot,
        Quad8Op::Mot,
        Quad8Op::Mot,
        Quad8Op::Mot,
        Quad8Op::Mot,
    ];
    enc.push_quad_vq(0, 0, &ops_f1)?;
    Ok(enc.finish())
}

#[test]
fn multi_codeword_32x16_partial_codebook_and_roq_packet_decode() {
    let tables = RoqYuvTables::new();
    let stream = build_32x16_packet_stream().expect("32x16 packet stream should build");
    let mut dec = RoqDecoder::open(&stream).expect("stream should open");

    let Some(RoqStep::Video(f0)) = dec.decode_next_frame().expect("frame 0 inside packet") else {
        panic!("expected Video step for frame 0");
    };
    assert_eq!(f0.width, 32, "width must be 32");
    assert_eq!(f0.height, 16, "height must be 16");
    assert_rect_color(
        &f0,
        (28, 4, 4, 4),
        tables.yuv_to_rgba(29, 255, 107),
        "3rd celdata word CCC blue block in macroblock 1",
    );

    let Some(RoqStep::Video(f1)) = dec
        .decode_next_frame()
        .expect("frame 1 after partial codebook")
    else {
        panic!("expected Video step for frame 1");
    };
    assert_rect_color(
        &f1,
        (0, 0, 2, 2),
        tables.yuv_to_rgba(255, 128, 128),
        "updated vq2[0] should now be white",
    );
    assert_rect_color(
        &f1,
        (2, 0, 2, 2),
        tables.yuv_to_rgba(150, 43, 21),
        "preserved vq2[1] should remain green",
    );
    assert_rect_color(
        &f1,
        (4, 0, 4, 4),
        tables.yuv_to_rgba(76, 85, 255),
        "preserved vq4[0] should remain red",
    );
}

#[test]
fn motion_vector_out_of_bounds_returns_error() {
    let mut enc = RoqEncoder::new(30);
    enc.push_quad_info(16, 16)
        .expect("quad info should succeed")
        .push_codebook(
            &[RoqCodebook2x2::solid(128, 128, 128)],
            &[RoqCodebook4x4::uniform(0)],
        )
        .expect("codebook should succeed")
        .push_quad_vq(0, 0, &[Quad8Op::Sld(0); 4])
        .expect("frame 0 should succeed");

    // At (0, 0), dx = -1 -> src_x = -1 (out of bounds!).
    let bad_mv = encode_motion_byte(-1, 0, 0, 0).expect("dx=-1 fits motion byte");
    enc.push_quad_vq(
        0,
        0,
        &[
            Quad8Op::Fcc(bad_mv),
            Quad8Op::Mot,
            Quad8Op::Mot,
            Quad8Op::Mot,
        ],
    )
    .expect("frame 1 encoding should succeed");

    let mut dec = RoqDecoder::open(enc.as_bytes()).expect("stream opens");
    let _ = dec.decode_next_frame().expect("frame 0 decodes");
    assert_eq!(
        dec.decode_next_frame().unwrap_err(),
        RoqError::MotionOutOfBounds {
            x: -1,
            y: 0,
            block_size: 8,
            width: 16,
            height: 16,
        },
        "negative motion vector source coordinate must return MotionOutOfBounds"
    );
}

#[test]
fn sqr_table_matches_ioq3_formula() {
    let sqr = roq_sqr_table();
    for z in 0..128_usize {
        let z_i16 = i16::try_from(z).expect("0..128 fits i16");
        assert_eq!(
            sqr[z],
            z_i16 * z_i16,
            "positive sqr_table[{z}] must equal z*z"
        );
        assert_eq!(
            sqr[z + 128],
            -(z_i16 * z_i16),
            "negative sqr_table[{}] must equal -(z*z)",
            z + 128
        );
    }
}

#[test]
fn dpcm_mono_and_stereo_audio_match_ioq3_decoder() {
    // Mono DPCM: initial = 1000, deltas include wraparound via two +127^2 (+16129) steps.
    let mono_bytes = [10_u8, 128 + 5, 0, 128, 127, 127];
    let mono_initial = 1000_u16;
    let expected_mono = vec![
        1100_i16,
        1075,
        1075,
        1075,
        17204,
        17204_i16.wrapping_add(16129),
    ];
    assert_eq!(
        decode_dpcm_mono(&mono_bytes, mono_initial),
        expected_mono,
        "decode_dpcm_mono must match ioq3 RllDecodeMonoToMono with wrapping"
    );

    let mono_to_stereo = decode_dpcm_mono_to_stereo(&mono_bytes, mono_initial);
    let expected_mono_stereo: Vec<i16> = expected_mono.iter().flat_map(|&s| [s, s]).collect();
    assert_eq!(
        mono_to_stereo, expected_mono_stereo,
        "decode_dpcm_mono_to_stereo must duplicate each mono sample to L and R"
    );

    // Stereo DPCM: initial = 0x10FE -> L seeds at 0x1000 (+4096), R seeds at 0xFE00 (-512).
    let stereo_initial = 0x10FE_u16;
    let stereo_bytes = [20_u8, 128 + 10, 128 + 30, 15];
    let expected_stereo = vec![4496_i16, -612, 3596, -387];
    assert_eq!(
        decode_dpcm_stereo(&stereo_bytes, stereo_initial).expect("even stereo payload succeeds"),
        expected_stereo,
        "decode_dpcm_stereo must match ioq3 RllDecodeStereoToStereo"
    );
    assert_eq!(
        decode_dpcm_stereo(&[1, 2, 3], stereo_initial).unwrap_err(),
        RoqError::OddStereoAudioLength { length: 3 },
        "odd stereo payload length must be rejected"
    );

    let mut enc = RoqEncoder::new(30);
    enc.push_sound_mono(mono_initial, &mono_bytes)
        .expect("mono chunk build should succeed")
        .push_sound_stereo(stereo_initial, &stereo_bytes)
        .expect("stereo chunk build should succeed");

    let mut dec = RoqDecoder::open(enc.as_bytes()).expect("audio-only RoQ stream opens");
    let Some(RoqStep::Audio(a_mono)) = dec.decode_next_frame().expect("mono step decodes") else {
        panic!("expected Audio step for mono chunk");
    };
    assert_eq!(
        a_mono.sample_rate, ROQ_AUDIO_SAMPLE_RATE,
        "RoQ audio sample rate must be 22050 Hz"
    );
    assert_eq!(
        a_mono.channels,
        RoqAudioChannels::Mono,
        "mono chunk must report Mono channel layout"
    );
    assert_eq!(a_mono.channels.count(), 1, "mono channel count must be 1");
    assert_eq!(
        a_mono.samples, expected_mono,
        "decoded mono PCM samples must match"
    );

    let Some(RoqStep::Audio(a_stereo)) = dec.decode_next_frame().expect("stereo step decodes")
    else {
        panic!("expected Audio step for stereo chunk");
    };
    assert_eq!(
        a_stereo.channels,
        RoqAudioChannels::Stereo,
        "stereo chunk must report Stereo channel layout"
    );
    assert_eq!(
        a_stereo.channels.count(),
        2,
        "stereo channel count must be 2"
    );
    assert_eq!(
        a_stereo.samples, expected_stereo,
        "decoded stereo PCM samples must match"
    );
    assert_eq!(
        dec.decode_next_frame().expect("EOF after audio chunks"),
        None,
        "stream should reach EOF after all audio chunks"
    );
    assert_eq!(
        dec.status(),
        CinStatus::Eof,
        "status must transition to Eof"
    );
}

fn build_two_frame_red_blue_stream() -> Result<Vec<u8>, RoqError> {
    let mut enc = RoqEncoder::new(30);
    enc.push_quad_info(16, 16)?
        .push_codebook(
            &[
                RoqCodebook2x2::solid(76, 85, 255),
                RoqCodebook2x2::solid(29, 255, 107),
            ],
            &[RoqCodebook4x4::uniform(0), RoqCodebook4x4::uniform(1)],
        )?
        .push_quad_vq(0, 0, &[Quad8Op::Sld(0); 4])?
        .push_quad_vq(0, 0, &[Quad8Op::Sld(1); 4])?;
    Ok(enc.finish())
}

#[test]
fn once_and_hold_at_end_state_transitions() {
    let stream = build_two_frame_red_blue_stream().expect("two-frame stream should build");

    // LoopMode::Once -> Play -> Play -> Eof.
    let mut dec_once = RoqDecoder::open(&stream).expect("stream opens");
    assert_eq!(dec_once.loop_mode(), LoopMode::Once, "default mode is Once");
    let Some(RoqStep::Video(_)) = dec_once.decode_next_frame().expect("f0") else {
        panic!("expected frame 0");
    };
    assert_eq!(dec_once.status(), CinStatus::Play, "still Play after f0");
    let Some(RoqStep::Video(pass1_f1)) = dec_once.decode_next_frame().expect("f1") else {
        panic!("expected frame 1");
    };
    assert_eq!(dec_once.frames_decoded(), 2, "2 frames decoded");
    assert_eq!(
        dec_once.decode_next_frame().expect("eof"),
        None,
        "Once mode returns None at end"
    );
    assert_eq!(dec_once.status(), CinStatus::Eof, "status becomes Eof");
    assert_eq!(
        dec_once.decode_next_frame().expect("stay eof"),
        None,
        "repeated calls at Eof keep returning None"
    );

    // LoopMode::HoldAtEnd -> transitions to Idle and preserves final frame buffer.
    let mut dec_hold = RoqDecoder::open(&stream).expect("stream opens");
    dec_hold.set_loop_mode(LoopMode::HoldAtEnd);
    let _ = dec_hold.decode_next_frame().expect("f0");
    let _ = dec_hold.decode_next_frame().expect("f1");
    assert_eq!(
        dec_hold.decode_next_frame().expect("hold at end"),
        None,
        "HoldAtEnd returns None at end"
    );
    assert_eq!(
        dec_hold.status(),
        CinStatus::Idle,
        "HoldAtEnd sets status to Idle"
    );
    assert_eq!(
        dec_hold.current_frame_rgba(),
        Some(pass1_f1.rgba.as_slice()),
        "HoldAtEnd retains last frame pixel buffer"
    );
}

#[test]
fn loop_mode_stop_and_midstream_ident_sentinel() {
    let stream = build_two_frame_red_blue_stream().expect("two-frame stream should build");

    // LoopMode::Loop -> emits Looped (CinStatus::Loop), then replays identical frames in Play.
    let mut dec_loop = RoqDecoder::open(&stream).expect("stream opens");
    dec_loop.set_loop_mode(LoopMode::Loop);
    let Some(RoqStep::Video(l1_f0)) = dec_loop.decode_next_frame().expect("loop pass1 f0") else {
        panic!("expected pass 1 frame 0");
    };
    let Some(RoqStep::Video(l1_f1)) = dec_loop.decode_next_frame().expect("loop pass1 f1") else {
        panic!("expected pass 1 frame 1");
    };
    assert_eq!(
        dec_loop.decode_next_frame().expect("loop wrap"),
        Some(RoqStep::Looped),
        "Loop mode emits RoqStep::Looped at end of stream"
    );
    assert_eq!(
        dec_loop.status(),
        CinStatus::Loop,
        "status transitions to CinStatus::Loop on wrap"
    );
    let Some(RoqStep::Video(l2_f0)) = dec_loop.decode_next_frame().expect("loop pass2 f0") else {
        panic!("expected pass 2 frame 0");
    };
    assert_eq!(
        dec_loop.status(),
        CinStatus::Play,
        "status returns to CinStatus::Play on resumed decoding"
    );
    let Some(RoqStep::Video(l2_f1)) = dec_loop.decode_next_frame().expect("loop pass2 f1") else {
        panic!("expected pass 2 frame 1");
    };
    assert_eq!(
        l2_f0, l1_f0,
        "looped frame 0 must be bit-for-bit identical to pass 1 frame 0"
    );
    assert_eq!(
        l2_f1, l1_f1,
        "looped frame 1 must be bit-for-bit identical to pass 1 frame 1"
    );

    // Explicit stop() transitions immediately to Eof.
    dec_loop.stop();
    assert_eq!(dec_loop.status(), CinStatus::Eof, "stop() sets Eof");
    assert_eq!(
        dec_loop.decode_next_frame().expect("after stop"),
        None,
        "decode_next_frame after stop() returns None"
    );

    // Mid-stream ROQ_IDENT (0x1084) sentinel terminates playback like cl_cin.c.
    let mut with_sentinel = stream;
    let sentinel = RoqChunkHeader {
        id: ROQ_IDENT,
        size: u32::MAX,
        arg: 30,
    };
    with_sentinel.extend_from_slice(&sentinel.to_bytes());
    let mut dec_sent = RoqDecoder::open(&with_sentinel).expect("stream with sentinel opens");
    let _ = dec_sent.decode_next_frame().expect("f0");
    let _ = dec_sent.decode_next_frame().expect("f1");
    assert_eq!(
        dec_sent.decode_next_frame().expect("sentinel EOF"),
        None,
        "mid-stream ROQ_IDENT sentinel must trigger EOF"
    );
    assert_eq!(
        dec_sent.status(),
        CinStatus::Eof,
        "mid-stream sentinel transitions to Eof"
    );
}

#[test]
fn parse_roq_chunk_inspects_individual_chunks() {
    let mut enc = RoqEncoder::new(30);
    enc.push_quad_info(64, 32)
        .expect("quad info should succeed")
        .push_sound_mono(0x0100, &[1, 2, 3])
        .expect("mono chunk should succeed");
    let raw = enc.finish();

    let (chunk0, len0) = parse_roq_chunk(&raw[8..]).expect("parse QuadInfo chunk");
    assert_eq!(len0, 16, "QuadInfo chunk is 8-byte header + 8-byte payload");
    let RoqChunk::QuadInfo(info) = chunk0 else {
        panic!("expected QuadInfo chunk");
    };
    assert_eq!(info.width, 64, "parsed width must be 64");
    assert_eq!(info.height, 32, "parsed height must be 32");
    assert_eq!(info.max_quad_size, 8, "max_quad_size must be 8");
    assert_eq!(info.min_quad_size, 4, "min_quad_size must be 4");

    let (chunk1, len1) = parse_roq_chunk(&raw[8 + len0..]).expect("parse SoundMono chunk");
    assert_eq!(
        len1, 11,
        "SoundMono chunk is 8-byte header + 3-byte payload"
    );
    assert_eq!(
        chunk1,
        RoqChunk::SoundMono {
            initial: 0x0100,
            payload: vec![1, 2, 3],
        },
        "parsed SoundMono chunk must preserve initial predictor and payload"
    );
}

#[test]
fn full_256_codebook_and_truncated_codebook_handling() {
    let tables = RoqYuvTables::new();
    let mut two = vec![RoqCodebook2x2::solid(0, 128, 128); 256];
    two[255] = RoqCodebook2x2::solid(76, 85, 255);
    let mut four = vec![RoqCodebook4x4::uniform(0); 256];
    four[255] = RoqCodebook4x4::uniform(255);

    let mut enc = RoqEncoder::new(30);
    enc.push_quad_info(16, 16)
        .expect("quad info should succeed")
        .push_codebook(&two, &four)
        .expect("full 256+256 codebook (flags=0x0000) should encode")
        .push_quad_vq(0, 0, &[Quad8Op::Sld(255); 4])
        .expect("VQ frame using entry 255 should encode");

    let mut dec = RoqDecoder::open(enc.as_bytes()).expect("stream opens");
    let Some(RoqStep::Video(frame)) = dec.decode_next_frame().expect("frame decodes") else {
        panic!("expected Video frame");
    };
    assert_rect_color(
        &frame,
        (0, 0, 16, 16),
        tables.yuv_to_rgba(76, 85, 255),
        "entry 255 from full flags=0x0000 codebook must fill entire frame with red",
    );

    // Truncated codebook chunk (flags=0x0000 implies 256*6 + 256*4 = 2560 bytes, only 12 provided).
    let mut trunc_cb = RoqEncoder::new(30);
    trunc_cb
        .push_raw_chunk(ROQ_QUAD_CODEBOOK, 0x0000, &[0_u8; 12])
        .expect("raw chunk build succeeds");
    let mut dec_trunc = RoqDecoder::open(trunc_cb.as_bytes()).expect("header opens");
    assert_eq!(
        dec_trunc.decode_next_frame().unwrap_err(),
        RoqError::TruncatedChunk {
            chunk_id: ROQ_QUAD_CODEBOOK,
            expected: 2560,
            available: 12,
        },
        "short flags=0x0000 codebook must fail with TruncatedChunk"
    );
}
