//! Integration tests for [`ioq3_renderer::r_cmds`] covering the render command queue,
//! gamma/overbright lookup tables, TGA screenshot encoding/decoding, and screenshot naming.

use ioq3_renderer::gl_state::{GlCall, MockGl};
use ioq3_renderer::image_proc::decode_rgba_image;
use ioq3_renderer::r_cmds::{
    CommandExecStats, CommandQueueError, DEFAULT_MAX_COMMANDS, DrawBufferTarget, GammaConfig,
    GammaTables, MipmapMode, RenderCommand, RenderCommandQueue, ScreenshotFormat, TGA_HEADER_LEN,
    TgaError, decode_tga_rgb, encode_tga_rgb, encode_tga_rgb_with_gamma, next_screenshot_filename,
};
use ioq3_renderer::shader::ShaderRegistry;
use ioq3_renderer::{EmptyAssets, Q3Renderer, QHandle, RefExport, StereoFrame};

#[test]
fn render_command_queue_defaults_and_helpers() {
    let default_queue = RenderCommandQueue::default();
    assert_eq!(
        default_queue.capacity(),
        DEFAULT_MAX_COMMANDS,
        "default queue capacity must equal DEFAULT_MAX_COMMANDS"
    );
    assert!(default_queue.is_empty(), "new queue must start empty");
    assert_eq!(default_queue.len(), 0, "new queue length must be 0");
    assert_eq!(
        default_queue.dropped_count(),
        0,
        "new queue dropped count must be 0"
    );
    assert_eq!(
        DrawBufferTarget::from_cvar_name("gl_front"),
        DrawBufferTarget::Front,
        "GL_FRONT parses case-insensitively to DrawBufferTarget::Front"
    );
    assert_eq!(
        DrawBufferTarget::from_cvar_name("GL_BACK"),
        DrawBufferTarget::Back,
        "GL_BACK parses to DrawBufferTarget::Back"
    );
    assert_eq!(
        DrawBufferTarget::from_cvar_name("unexpected"),
        DrawBufferTarget::Back,
        "unknown buffer names default to DrawBufferTarget::Back"
    );
    assert_eq!(
        RenderCommand::set_color(None),
        RenderCommand::SetColor {
            color: [1.0, 1.0, 1.0, 1.0],
        },
        "set_color(None) must default to opaque white"
    );
    assert_eq!(
        ScreenshotFormat::Tga.extension(),
        "tga",
        "Tga extension is tga"
    );
    assert_eq!(
        ScreenshotFormat::Jpeg.extension(),
        "jpg",
        "Jpeg extension is jpg"
    );
}

#[test]
fn render_command_queue_push_drain_clear_and_capacity_limit() {
    let mut queue = RenderCommandQueue::with_capacity(3);
    let cmd_a = RenderCommand::DrawBuffer {
        buffer: DrawBufferTarget::Front,
    };
    let cmd_b = RenderCommand::set_color(None);
    let cmd_c = RenderCommand::Screenshot {
        x: 0,
        y: 0,
        width: 640,
        height: 480,
        filename: "screenshots/shot0000.tga".to_owned(),
        format: ScreenshotFormat::Tga,
    };

    assert_eq!(queue.push(cmd_a.clone()), Ok(()), "first push succeeds");
    assert_eq!(queue.push(cmd_b.clone()), Ok(()), "second push succeeds");
    assert_eq!(queue.push(cmd_c.clone()), Ok(()), "third push succeeds");
    assert_eq!(queue.len(), 3, "queue should contain 3 commands");
    assert!(!queue.is_empty(), "populated queue is not empty");

    assert_eq!(
        queue.push(RenderCommand::ClearDepth),
        Err(CommandQueueError::CapacityExceeded),
        "fourth push must fail with CapacityExceeded"
    );
    assert_eq!(
        queue.push(RenderCommand::SwapBuffers),
        Err(CommandQueueError::CapacityExceeded),
        "fifth push must also fail with CapacityExceeded"
    );
    assert_eq!(
        queue.dropped_count(),
        2,
        "two overflow pushes must increment dropped_count to 2"
    );
    assert_eq!(
        CommandQueueError::CapacityExceeded.to_string(),
        "render command queue capacity exceeded",
        "CommandQueueError Display message matches"
    );

    let drained: Vec<RenderCommand> = queue.drain().collect();
    assert_eq!(
        drained,
        vec![cmd_a, cmd_b, cmd_c],
        "drain must yield commands in strict FIFO order"
    );
    assert!(queue.is_empty(), "queue must be empty after drain");
    assert_eq!(
        queue.dropped_count(),
        2,
        "drain preserves cumulative dropped_count"
    );

    assert_eq!(
        queue.push(RenderCommand::ColorMask {
            rgba: [true, false, true, true],
        }),
        Ok(()),
        "queue accepts new pushes after drain"
    );
    assert_eq!(queue.as_slice().len(), 1, "as_slice reflects pending items");
    queue.clear();
    assert!(queue.is_empty(), "clear empties pending commands");
    assert_eq!(
        queue.dropped_count(),
        2,
        "clear preserves dropped_count until explicitly reset"
    );
    queue.reset_dropped_count();
    assert_eq!(
        queue.dropped_count(),
        0,
        "reset_dropped_count zeroes the counter"
    );

    let mut zero_cap = RenderCommandQueue::with_capacity(0);
    assert_eq!(
        zero_cap.push(RenderCommand::SwapBuffers),
        Err(CommandQueueError::CapacityExceeded),
        "zero-capacity queue rejects every push"
    );
    assert_eq!(
        zero_cap.dropped_count(),
        1,
        "zero-capacity rejection increments dropped_count"
    );
}

fn build_mixed_2d_command_queue(quad_shader: QHandle) -> RenderCommandQueue {
    let mut queue = RenderCommandQueue::new();
    let commands = [
        RenderCommand::DrawBuffer {
            buffer: DrawBufferTarget::Back,
        },
        RenderCommand::SetColor {
            color: [1.0, 0.0, 0.0, 1.0],
        },
        RenderCommand::StretchPic {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 50.0,
            s1: 0.0,
            t1: 0.0,
            s2: 1.0,
            t2: 1.0,
            shader: quad_shader,
        },
        RenderCommand::ColorMask {
            rgba: [true, true, true, true],
        },
        RenderCommand::ClearDepth,
        RenderCommand::SetColor {
            color: [0.0, 0.0, 1.0, 1.0],
        },
        RenderCommand::StretchPic {
            x: 200.0,
            y: 120.0,
            w: 64.0,
            h: 32.0,
            s1: 0.25,
            t1: 0.25,
            s2: 0.75,
            t2: 0.75,
            shader: quad_shader,
        },
        RenderCommand::Screenshot {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
            filename: "screenshots/shot0000.tga".to_owned(),
            format: ScreenshotFormat::Tga,
        },
        RenderCommand::VideoFrame {
            width: 640,
            height: 480,
        },
        RenderCommand::SwapBuffers,
    ];

    for cmd in commands {
        assert_eq!(queue.push(cmd), Ok(()), "enqueueing test command succeeds");
    }
    queue
}

#[test]
fn execute_2d_commands_replays_onto_q3_renderer_mock_gl() {
    let mut shaders = ShaderRegistry::new();
    shaders.load_shader_text(
        "scripts/ui_test.shader",
        "ui/test_quad { { map *white rgbGen vertex alphaGen vertex } }",
    );
    let mut renderer =
        Q3Renderer::with_assets(MockGl::new(), shaders, Box::new(EmptyAssets), 640, 480);
    let _cfg = renderer.begin_registration();
    let quad_shader = renderer.register_shader_no_mip("ui/test_quad");
    assert!(
        quad_shader.is_valid(),
        "ui/test_quad shader should register"
    );
    renderer.gl_state_mut().gl_mut().clear_calls();
    renderer.begin_frame(StereoFrame::Center);

    let mut queue = build_mixed_2d_command_queue(quad_shader);
    let exec_stats = queue.execute_2d_commands(&mut renderer);
    assert_eq!(
        exec_stats,
        CommandExecStats {
            commands_processed: 10,
            set_color_count: 2,
            stretch_pic_count: 2,
            skipped_count: 6,
        },
        "execute_2d_commands must count processed, 2D, and skipped commands accurately"
    );
    assert!(
        queue.is_empty(),
        "execute_2d_commands must drain the command queue"
    );

    let (frame_count, _time_ms) = renderer.end_frame();
    assert_eq!(frame_count, 1, "renderer completed frame 1");
    assert_eq!(
        renderer.last_frame_stats().cmds_2d_drawn,
        2,
        "Q3Renderer must flush both replayed StretchPic commands"
    );

    let calls = renderer.gl_state().gl().calls();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, GlCall::Ortho { .. })),
        "replaying StretchPic onto Q3Renderer must configure 2D orthographic projection"
    );
    let stage_draws: Vec<&[[u8; 4]]> = calls
        .iter()
        .filter_map(|call| match call {
            GlCall::DrawArraysStage { colors, .. } => Some(colors.as_slice()),
            _ => None,
        })
        .collect();
    assert_eq!(
        stage_draws.len(),
        2,
        "expected exactly 2 DrawArraysStage calls for the 2 StretchPic quads"
    );
    assert_eq!(
        stage_draws[0],
        &[[255, 0, 0, 255]; 4],
        "first StretchPic quad must carry the first SetColor red modulation"
    );
    assert_eq!(
        stage_draws[1],
        &[[0, 0, 255, 255]; 4],
        "second StretchPic quad must carry the second SetColor blue modulation"
    );
}

#[test]
fn gamma_tables_identity_and_overbright_shifts() {
    let identity = GammaTables::compute(GammaConfig {
        gamma: 1.0,
        overbright_bits: 0,
        intensity: 1.0,
    });
    assert_eq!(identity.shift, 0, "overbright 0 keeps shift 0");
    assert!(
        (identity.identity_light() - 1.0).abs() < f32::EPSILON,
        "shift 0 identity_light is 1.0"
    );
    assert_eq!(
        identity.identity_light_byte(),
        255,
        "shift 0 identity_light_byte is 255"
    );
    for idx in 0_u16..256 {
        let i = usize::from(idx);
        let b = u8::try_from(idx).unwrap_or(255);
        assert_eq!(
            identity.gammatable[i], b,
            "identity gammatable[{i}] must equal {b}"
        );
        assert_eq!(
            identity.intensity_table[i], b,
            "identity intensity_table[{i}] must equal {b}"
        );
        assert_eq!(
            identity.hardware_ramp[i],
            (idx << 8) | idx,
            "identity hardware_ramp[{i}] must expand to (i << 8) | i"
        );
    }

    let ob1 = GammaTables::compute(GammaConfig {
        gamma: 1.0,
        overbright_bits: 1,
        intensity: 1.0,
    });
    assert_eq!(ob1.shift, 1, "overbright 1 shift");
    assert!(
        (ob1.identity_light() - 0.5).abs() < f32::EPSILON,
        "shift 1 identity_light is 0.5"
    );
    assert_eq!(
        ob1.identity_light_byte(),
        127,
        "shift 1 identity_light_byte is 127"
    );
    assert_eq!(ob1.gammatable[0], 0, "ob1 gammatable[0]");
    assert_eq!(ob1.gammatable[64], 128, "ob1 gammatable[64] = 64 << 1");
    assert_eq!(ob1.gammatable[127], 254, "ob1 gammatable[127] = 127 << 1");
    assert_eq!(
        ob1.gammatable[128], 255,
        "ob1 gammatable[128] clamps to 255"
    );
    assert_eq!(ob1.gammatable[255], 255, "ob1 gammatable[255]");
    assert_eq!(
        ob1.hardware_ramp[64], 0x8080,
        "ob1 hardware_ramp[64] expands 128 to 0x8080"
    );
    assert_eq!(
        ob1.hardware_ramp[128], 0xFFFF,
        "ob1 hardware_ramp[128] saturates at 0xFFFF"
    );

    let ob2 = GammaTables::compute(GammaConfig {
        gamma: 1.0,
        overbright_bits: 2,
        intensity: 1.0,
    });
    assert_eq!(ob2.shift, 2, "overbright 2 shift");
    assert!(
        (ob2.identity_light() - 0.25).abs() < f32::EPSILON,
        "shift 2 identity_light is 0.25"
    );
    assert_eq!(
        ob2.identity_light_byte(),
        63,
        "shift 2 identity_light_byte is 63"
    );
    assert_eq!(ob2.gammatable[0], 0, "ob2 gammatable[0]");
    assert_eq!(ob2.gammatable[32], 128, "ob2 gammatable[32] = 32 << 2");
    assert_eq!(ob2.gammatable[63], 252, "ob2 gammatable[63] = 63 << 2");
    assert_eq!(ob2.gammatable[64], 255, "ob2 gammatable[64] clamps to 255");
    assert_eq!(ob2.gammatable[255], 255, "ob2 gammatable[255]");
}

#[test]
fn gamma_tables_gamma_1_5_and_intensity_1_5_exact_values() {
    // Hand-verified against R_SetColorMappings in code/renderergl1/tr_image.c:
    // pow(64/255, 1/1.5) * 255 + 0.5 = 101.966 -> 101
    // pow(128/255, 1/1.5) * 255 + 0.5 = 161.563 -> 161
    // pow(192/255, 1/1.5) * 255 + 0.5 = 211.633 -> 211
    let g15 = GammaTables::compute(GammaConfig {
        gamma: 1.5,
        overbright_bits: 0,
        intensity: 1.5,
    });
    assert_eq!(g15.gammatable[0], 0, "gamma 1.5 gammatable[0]");
    assert_eq!(g15.gammatable[64], 101, "gamma 1.5 gammatable[64]");
    assert_eq!(g15.gammatable[128], 161, "gamma 1.5 gammatable[128]");
    assert_eq!(g15.gammatable[192], 211, "gamma 1.5 gammatable[192]");
    assert_eq!(g15.gammatable[255], 255, "gamma 1.5 gammatable[255]");
    assert_eq!(g15.intensity_table[0], 0, "intensity 1.5 table[0]");
    assert_eq!(g15.intensity_table[100], 150, "intensity 1.5 table[100]");
    assert_eq!(g15.intensity_table[170], 255, "intensity 1.5 table[170]");
    assert_eq!(
        g15.intensity_table[200], 255,
        "intensity 1.5 table[200] clamps at 255"
    );
    assert_eq!(g15.intensity_table[255], 255, "intensity 1.5 table[255]");
}

#[test]
fn gamma_tables_clamping_and_monotonic_invariant() {
    let low_clamped = GammaTables::compute(GammaConfig {
        gamma: 0.05,
        overbright_bits: 0,
        intensity: 0.25,
    });
    let at_min = GammaTables::compute(GammaConfig {
        gamma: 0.5,
        overbright_bits: 0,
        intensity: 1.0,
    });
    assert_eq!(
        low_clamped, at_min,
        "gamma < 0.5 and intensity < 1.0 must clamp to (0.5, 1.0)"
    );
    // For gamma = 0.5 (1 / 0.5 = 2.0): (128/255)^2 * 255 + 0.5 = 64.75 -> 64
    assert_eq!(
        at_min.gammatable[128], 64,
        "gamma 0.5 squares midpoint 128 down to 64"
    );

    let high_clamped = GammaTables::compute(GammaConfig {
        gamma: 9.0,
        overbright_bits: 9,
        intensity: 7.5,
    });
    let at_max = GammaTables::compute(GammaConfig {
        gamma: 3.0,
        overbright_bits: 2,
        intensity: 2.0,
    });
    assert_eq!(
        high_clamped, at_max,
        "gamma > 3.0, overbright_bits > 2, and intensity > 2.0 must clamp to (3.0, 2, 2.0)"
    );
    assert_eq!(high_clamped.shift, 2, "clamped shift is 2");
    assert_eq!(
        high_clamped.intensity_table[100], 200,
        "clamped max intensity 2.0 doubles 100 to 200"
    );

    let nan_config = GammaTables::compute(GammaConfig {
        gamma: f32::NAN,
        overbright_bits: 0,
        intensity: f32::NAN,
    });
    assert_eq!(
        nan_config,
        GammaTables::default(),
        "NaN gamma/intensity fall back safely to identity default"
    );

    for gamma in [0.5_f32, 0.75, 1.0, 1.25, 1.5, 2.2, 3.0] {
        for overbright_bits in 0_u32..=3 {
            for intensity in [1.0_f32, 1.25, 1.5, 2.0] {
                let tables = GammaTables::compute(GammaConfig {
                    gamma,
                    overbright_bits,
                    intensity,
                });
                assert_eq!(
                    tables.gammatable[0], 0,
                    "gammatable[0] == 0 for ({gamma}, {overbright_bits}, {intensity})"
                );
                assert_eq!(
                    tables.gammatable[255], 255,
                    "gammatable[255] == 255 for ({gamma}, {overbright_bits}, {intensity})"
                );
                assert!(
                    tables.gammatable.windows(2).all(|w| w[0] <= w[1]),
                    "gammatable must be monotonic non-decreasing for ({gamma}, {overbright_bits}, {intensity})"
                );
                assert!(
                    tables.intensity_table.windows(2).all(|w| w[0] <= w[1]),
                    "intensity_table must be monotonic non-decreasing for ({gamma}, {overbright_bits}, {intensity})"
                );
                assert!(
                    tables.hardware_ramp.windows(2).all(|w| w[0] <= w[1]),
                    "hardware_ramp must be monotonic non-decreasing for ({gamma}, {overbright_bits}, {intensity})"
                );
                assert_eq!(
                    tables.hardware_ramp[0], 0,
                    "hardware_ramp[0] == 0 for ({gamma}, {overbright_bits}, {intensity})"
                );
                assert_eq!(
                    tables.hardware_ramp[255], 0xFFFF,
                    "hardware_ramp[255] == 0xFFFF for ({gamma}, {overbright_bits}, {intensity})"
                );
            }
        }
    }
}

#[test]
fn light_scale_rgba_and_apply_gamma_pixel_verification() {
    let tables = GammaTables::compute(GammaConfig {
        gamma: 1.5,
        overbright_bits: 0,
        intensity: 1.5,
    });

    // Include 2 complete RGBA pixels plus 2 trailing bytes to verify alpha & tail safety.
    let original = [64_u8, 128, 192, 77, 100, 170, 0, 13, 0xAA, 0xBB];

    let mut only_gamma = original;
    tables.light_scale_rgba(&mut only_gamma, MipmapMode::OnlyGamma);
    assert_eq!(
        only_gamma,
        [
            tables.gammatable[64],
            tables.gammatable[128],
            tables.gammatable[192],
            77,
            tables.gammatable[100],
            tables.gammatable[170],
            0,
            13,
            0xAA,
            0xBB,
        ],
        "OnlyGamma maps RGB via gammatable and preserves alpha and trailing bytes"
    );

    let mut gamma_direct = original;
    tables.apply_gamma_rgba(&mut gamma_direct);
    assert_eq!(
        gamma_direct, only_gamma,
        "apply_gamma_rgba matches light_scale_rgba(OnlyGamma)"
    );

    let mut gamma_and_intensity = original;
    tables.light_scale_rgba(&mut gamma_and_intensity, MipmapMode::GammaAndIntensity);
    // Intensity runs BEFORE gamma: intensity[64]=96, intensity[128]=192, intensity[192]=255.
    assert_eq!(
        gamma_and_intensity,
        [
            tables.gammatable[96],
            tables.gammatable[192],
            255,
            77,
            tables.gammatable[150],
            255,
            0,
            13,
            0xAA,
            0xBB,
        ],
        "GammaAndIntensity applies intensity_table then gammatable while preserving alpha"
    );

    let mut rgb = [64_u8, 128, 192];
    tables.apply_gamma_rgb(&mut rgb);
    assert_eq!(
        rgb,
        [101, 161, 211],
        "apply_gamma_rgb maps every packed RGB channel byte"
    );
}

#[test]
fn tga_encode_header_bytes_bgr_swap_and_lossless_round_trip() {
    let width: u16 = 5;
    let height: u16 = 3;
    let mut rgba = Vec::with_capacity(usize::from(width) * usize::from(height) * 4);
    for y in 0..height {
        for x in 0..width {
            let r = u8::try_from((x * 47 + y * 13) % 256).unwrap_or(0);
            let g = u8::try_from((x * 19 + y * 71 + 40) % 256).unwrap_or(0);
            let b = u8::try_from((x * 83 + y * 29 + 100) % 256).unwrap_or(0);
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }

    let tga = match encode_tga_rgb(width, height, &rgba) {
        Ok(bytes) => bytes,
        Err(err) => panic!("encode_tga_rgb failed unexpectedly: {err}"),
    };

    assert_eq!(
        tga.len(),
        TGA_HEADER_LEN + usize::from(width) * usize::from(height) * 3,
        "encoded TGA length must equal 18 + width * height * 3"
    );
    assert_eq!(tga[0], 0, "TGA id_length must be 0");
    assert_eq!(tga[1], 0, "TGA colormap_type must be 0");
    assert_eq!(tga[2], 2, "TGA image_type at offset 2 must be 2");
    assert_eq!(&tga[3..12], &[0_u8; 9], "TGA colormap/origin bytes zeroed");
    assert_eq!(
        &tga[12..14],
        &width.to_le_bytes(),
        "TGA width LE at offset 12..14"
    );
    assert_eq!(
        &tga[14..16],
        &height.to_le_bytes(),
        "TGA height LE at offset 14..16"
    );
    assert_eq!(tga[16], 24, "TGA pixel_size at offset 16 must be 24");
    assert_eq!(tga[17], 0, "TGA descriptor at offset 17 must be 0");

    // Verify first pixel RGB->BGR swap directly in raw payload bytes.
    assert_eq!(
        &tga[18..21],
        &[rgba[2], rgba[1], rgba[0]],
        "first TGA pixel payload must be swapped to BGR order"
    );

    let (dec_w, dec_h, decoded) = match decode_tga_rgb(&tga) {
        Ok(result) => result,
        Err(err) => panic!("decode_tga_rgb failed unexpectedly: {err}"),
    };
    assert_eq!(
        (dec_w, dec_h),
        (width, height),
        "decoded dimensions match encoded dimensions"
    );
    assert_eq!(
        decoded, rgba,
        "decode_tga_rgb round-trip must losslessly match input multi-color RGBA8 image"
    );

    // Independent cross-check with `image` crate TGA decoder (which flips bottom-up TGA to top-down).
    let img_crate = match decode_rgba_image(&tga) {
        Ok(img) => img,
        Err(err) => panic!("third-party image crate failed to decode our TGA: {err}"),
    };
    assert_eq!(
        (img_crate.width, img_crate.height),
        (u32::from(width), u32::from(height)),
        "image crate decoded dimensions match"
    );
    let expected_bottom_left = [rgba[0], rgba[1], rgba[2], 255];
    assert_eq!(
        img_crate.pixel(0, u32::from(height - 1)),
        Some(expected_bottom_left),
        "image crate independently agrees on BGR->RGB channel order and bottom-left origin"
    );

    // Verify multi-byte little-endian dimensions (> 255).
    let wide_w: u16 = 300;
    let wide_h: u16 = 260;
    let wide_rgba = [12_u8, 34, 56, 255].repeat(usize::from(wide_w) * usize::from(wide_h));
    let wide_tga = match encode_tga_rgb(wide_w, wide_h, &wide_rgba) {
        Ok(bytes) => bytes,
        Err(err) => panic!("wide TGA encode failed: {err}"),
    };
    assert_eq!(
        &wide_tga[12..16],
        &[0x2C, 0x01, 0x04, 0x01],
        "300x260 dimensions encoded as little-endian u16 pairs"
    );
}

#[test]
fn tga_gamma_encoding_and_32bit_top_origin_decoding() {
    let tables = GammaTables::compute(GammaConfig {
        gamma: 1.5,
        overbright_bits: 0,
        intensity: 1.0,
    });
    let rgba = [64_u8, 128, 192, 200, 0, 255, 128, 50];
    let gamma_tga = match encode_tga_rgb_with_gamma(2, 1, &rgba, Some(&tables)) {
        Ok(bytes) => bytes,
        Err(err) => panic!("encode_tga_rgb_with_gamma failed: {err}"),
    };
    let (w, h, decoded) = match decode_tga_rgb(&gamma_tga) {
        Ok(res) => res,
        Err(err) => panic!("decode gamma TGA failed: {err}"),
    };
    assert_eq!((w, h), (2, 1), "gamma TGA dimensions");
    assert_eq!(
        decoded,
        vec![101, 161, 211, 255, 0, 255, 161, 255],
        "gamma-encoded TGA maps RGB through gammatable and decodes opaque alpha"
    );

    // 32-bit top-origin TGA with 4-byte ID field decodes alpha and flips rows to bottom-up.
    let mut tga32 = vec![0_u8; TGA_HEADER_LEN];
    tga32[0] = 4; // id_length
    tga32[2] = 2; // uncompressed RGB
    tga32[12..14].copy_from_slice(&1_u16.to_le_bytes());
    tga32[14..16].copy_from_slice(&2_u16.to_le_bytes());
    tga32[16] = 32; // 32-bit BGRA
    tga32[17] = 0x28; // top-origin (0x20) + 8-bit alpha
    tga32.extend_from_slice(b"Q3A!"); // 4-byte ID field
    tga32.extend_from_slice(&[10, 20, 30, 40]); // top row (BGRA -> RGBA [30, 20, 10, 40])
    tga32.extend_from_slice(&[50, 60, 70, 80]); // bottom row (BGRA -> RGBA [70, 60, 50, 80])
    let (w32, h32, rgba32) = match decode_tga_rgb(&tga32) {
        Ok(res) => res,
        Err(err) => panic!("32-bit top-origin TGA decode failed: {err}"),
    };
    assert_eq!((w32, h32), (1, 2), "32-bit TGA dimensions");
    assert_eq!(
        rgba32,
        vec![70, 60, 50, 80, 30, 20, 10, 40],
        "top-origin 32-bit TGA skips ID bytes, preserves alpha, and normalizes to bottom-up"
    );
}

#[test]
fn tga_error_variants_and_display() {
    assert_eq!(
        encode_tga_rgb(0, 4, &[]),
        Err(TgaError::InvalidDimensions),
        "zero width rejected with InvalidDimensions"
    );
    assert_eq!(
        encode_tga_rgb(4, 0, &[]),
        Err(TgaError::InvalidDimensions),
        "zero height rejected with InvalidDimensions"
    );
    assert_eq!(
        encode_tga_rgb(2, 2, &[0_u8; 15]),
        Err(TgaError::BufferTooSmall),
        "short RGBA buffer rejected with BufferTooSmall"
    );
    assert_eq!(
        decode_tga_rgb(&[0_u8; 17]),
        Err(TgaError::TruncatedData),
        "short header rejected with TruncatedData"
    );

    let mut bad_type = vec![0_u8; TGA_HEADER_LEN + 3];
    bad_type[2] = 10; // RLE
    bad_type[12] = 1;
    bad_type[14] = 1;
    bad_type[16] = 24;
    assert_eq!(
        decode_tga_rgb(&bad_type),
        Err(TgaError::UnsupportedHeader),
        "RLE type 10 rejected with UnsupportedHeader"
    );

    let mut bad_cmap = bad_type.clone();
    bad_cmap[1] = 1;
    bad_cmap[2] = 2;
    assert_eq!(
        decode_tga_rgb(&bad_cmap),
        Err(TgaError::UnsupportedHeader),
        "colormapped TGA rejected with UnsupportedHeader"
    );

    let mut bad_bpp = bad_type.clone();
    bad_bpp[2] = 2;
    bad_bpp[16] = 16;
    assert_eq!(
        decode_tga_rgb(&bad_bpp),
        Err(TgaError::UnsupportedHeader),
        "16-bit TGA rejected with UnsupportedHeader"
    );

    let mut zero_dim = bad_type.clone();
    zero_dim[2] = 2;
    zero_dim[12] = 0;
    assert_eq!(
        decode_tga_rgb(&zero_dim),
        Err(TgaError::InvalidDimensions),
        "zero header width rejected with InvalidDimensions"
    );

    let mut truncated_payload = bad_type;
    truncated_payload[2] = 2;
    truncated_payload.pop();
    assert_eq!(
        decode_tga_rgb(&truncated_payload),
        Err(TgaError::TruncatedData),
        "truncated pixel payload rejected with TruncatedData"
    );

    for err in [
        TgaError::InvalidDimensions,
        TgaError::BufferTooSmall,
        TgaError::UnsupportedHeader,
        TgaError::TruncatedData,
    ] {
        assert!(
            !err.to_string().is_empty(),
            "TgaError::{err:?} must format a non-empty Display string"
        );
    }
}

#[test]
fn next_screenshot_filename_sequencing_gap_filling_and_exhaustion() {
    assert_eq!(
        next_screenshot_filename(&[], "tga").as_deref(),
        Some("screenshots/shot0000.tga"),
        "empty existing list starts at shot0000.tga"
    );
    assert_eq!(
        next_screenshot_filename(&["screenshots/shot0000.tga"], "tga").as_deref(),
        Some("screenshots/shot0001.tga"),
        "advances from shot0000.tga to shot0001.tga"
    );
    assert_eq!(
        next_screenshot_filename(
            &[
                "screenshots/shot0000.tga",
                "screenshots/shot0002.tga",
                "screenshots/shot0003.tga",
            ],
            "tga",
        )
        .as_deref(),
        Some("screenshots/shot0001.tga"),
        "fills lowest gap at shot0001.tga"
    );

    // Case-insensitivity, Windows backslash path separator, leading dot on ext, and unrelated files.
    assert_eq!(
        next_screenshot_filename(
            &[
                "SCREENSHOTS\\SHOT0000.JPG",
                "screenshots/shot0001.tga",
                "screenshots/custom.jpg",
                "screenshots/shot10000.jpg",
                "screenshots/shot0001.jpg",
            ],
            ".jpg",
        )
        .as_deref(),
        Some("screenshots/shot0002.jpg"),
        "matches case-insensitively with backslashes, ignores other extensions and unrelated names"
    );
    assert_eq!(
        next_screenshot_filename(&[], ""),
        None,
        "empty extension returns None"
    );

    // Exhaustion boundary: 0..9999 leaves only shot9999, then 0..=9999 returns None.
    let all_owned: Vec<String> = (0..10_000)
        .map(|idx| format!("screenshots/shot{idx:04}.tga"))
        .collect();
    let all_refs: Vec<&str> = all_owned.iter().map(String::as_str).collect();
    assert_eq!(
        next_screenshot_filename(&all_refs[..9999], "tga").as_deref(),
        Some("screenshots/shot9999.tga"),
        "slot 9999 is the last valid screenshot filename"
    );
    assert_eq!(
        next_screenshot_filename(&all_refs, "tga"),
        None,
        "when all 0000..=9999 slots exist, next_screenshot_filename returns None"
    );
}
