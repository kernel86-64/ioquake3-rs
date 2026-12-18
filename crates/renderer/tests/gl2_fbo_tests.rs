//! Integration tests for GL2 FBO registry, DSA state cache, and HDR post-processing pipeline.

use ioq3_renderer::gl2_fbo::{
    AutoExposureState, BindOutcome, BlitFilter, BokehMode, DEFAULT_CUBEMAP_SIZE,
    DEFAULT_SHADOW_MAP_SIZE, DsaStateCache, FBO_MASK_COLOR, FBO_MASK_DEPTH, FboBlitOp,
    FboColorFormat, FboDepthFormat, FboError, FboHandle, FboRegistry, FboSpec, FramebufferTarget,
    HdrMode, MAX_FBOS, MAX_RENDERBUFFER_SIZE, PSHADOW_MAP_SIZE, PostProcessConfig,
    PostProcessPassKind, SCRATCH_FBO_SIZE, SsaoMode, SunRaysMode, compute_filmic_tonemap,
    compute_luminance_log_average, linear_to_srgb, plan_postprocess_frame, srgb_to_linear,
};

fn require_ok<T, E: std::fmt::Debug>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(value) => value,
        Err(err) => panic!("{ctx}: unexpected error {err:?}"),
    }
}

fn require_some<T>(opt: Option<T>, ctx: &str) -> T {
    let Some(value) = opt else {
        panic!("{ctx}: expected Some, got None");
    };
    value
}

fn require_spec(reg: &FboRegistry, handle: FboHandle) -> &FboSpec {
    require_some(reg.get(handle), "expected FBO handle to exist in registry")
}

#[test]
fn standard_fbos_ldr_non_msaa_layout() {
    let reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 0, HdrMode::Ldr8Bit),
        "init LDR non-MSAA standard FBOs",
    );
    let std_fbos = require_some(reg.standard(), "standard FBOs must be populated");

    assert!(
        std_fbos.render.is_none(),
        "LDR non-MSAA should render straight to default screen framebuffer"
    );
    assert!(
        std_fbos.msaa_resolve.is_none(),
        "non-MSAA should not allocate msaaResolve FBO"
    );
    assert_eq!(
        reg.viewport_size(),
        (1280, 720),
        "registry should record viewport dimensions"
    );

    let depth = require_spec(&reg, std_fbos.render_depth);
    assert_eq!(depth.width, 1280, "renderDepth width should match viewport");
    assert_eq!(
        depth.height, 720,
        "renderDepth height should match viewport"
    );
    assert_eq!(
        depth.depth_format,
        FboDepthFormat::Depth24,
        "renderDepth should have Depth24 attachment"
    );

    let shadow_mask = require_spec(&reg, std_fbos.screen_shadow);
    assert_eq!(
        (shadow_mask.width, shadow_mask.height),
        (1280, 720),
        "screenShadow should be full resolution"
    );

    for scratch in std_fbos.texture_scratch {
        let spec = require_spec(&reg, scratch);
        assert_eq!(
            (spec.width, spec.height),
            (SCRATCH_FBO_SIZE, SCRATCH_FBO_SIZE),
            "textureScratch FBOs must be 256x256"
        );
    }

    for levels in [std_fbos.calc_levels, std_fbos.target_levels] {
        let spec = require_spec(&reg, levels);
        assert_eq!((spec.width, spec.height), (1, 1), "levels FBOs must be 1x1");
        assert_eq!(
            spec.color_format,
            FboColorFormat::Rgba8,
            "LDR levels FBOs should use Rgba8"
        );
    }

    for quarter in std_fbos.quarter {
        let spec = require_spec(&reg, quarter);
        assert_eq!(
            (spec.width, spec.height),
            (640, 360),
            "quarter FBOs must be half width by half height"
        );
    }

    for cascade in std_fbos.sun_shadow {
        let spec = require_spec(&reg, cascade);
        assert_eq!(
            (spec.width, spec.height),
            (DEFAULT_SHADOW_MAP_SIZE, DEFAULT_SHADOW_MAP_SIZE),
            "sunShadow cascades must be 1024x1024"
        );
        assert_eq!(
            spec.color_format,
            FboColorFormat::None,
            "sunShadow cascades should be depth-only"
        );
        assert_eq!(
            spec.depth_format,
            FboDepthFormat::Depth24,
            "sunShadow cascades should use Depth24"
        );
    }

    let pshadow = require_spec(&reg, std_fbos.pshadow);
    assert_eq!(
        (pshadow.width, pshadow.height),
        (PSHADOW_MAP_SIZE, PSHADOW_MAP_SIZE),
        "pshadow must be 512x512"
    );

    let cube = require_spec(&reg, std_fbos.render_cube);
    assert_eq!(
        (cube.width, cube.height),
        (DEFAULT_CUBEMAP_SIZE, DEFAULT_CUBEMAP_SIZE),
        "renderCube must be 128x128"
    );
    assert_eq!(
        cube.color_format,
        FboColorFormat::Rgba8,
        "LDR renderCube should use Rgba8"
    );
}

#[test]
fn standard_fbos_hdr_non_msaa_layout() {
    let reg = require_ok(
        FboRegistry::init_standard_fbos(1920, 1080, 0, HdrMode::Hdr16F),
        "init HDR non-MSAA standard FBOs",
    );
    let std_fbos = require_some(reg.standard(), "standard FBOs must be populated");
    let render_handle = require_some(std_fbos.render, "HDR mode must allocate _render FBO");

    assert!(
        std_fbos.msaa_resolve.is_none(),
        "HDR non-MSAA must not allocate _msaaResolve FBO"
    );

    let render = require_spec(&reg, render_handle);
    assert_eq!(
        render.color_format,
        FboColorFormat::Rgba16F,
        "HDR _render must use Rgba16F"
    );
    assert_eq!(
        render.msaa_samples, 0,
        "non-MSAA _render must have 0 msaa_samples"
    );

    let calc = require_spec(&reg, std_fbos.calc_levels);
    assert_eq!(
        calc.color_format,
        FboColorFormat::Rgba16F,
        "HDR _calcLevels must use Rgba16F"
    );
    let cube = require_spec(&reg, std_fbos.render_cube);
    assert_eq!(
        cube.color_format,
        FboColorFormat::Rgba16F,
        "HDR _renderCube must use Rgba16F"
    );
}

#[test]
fn standard_fbos_msaa_allocates_render_and_resolve() {
    let hdr_reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 4, HdrMode::Hdr16F),
        "init HDR 4x MSAA standard FBOs",
    );
    let hdr_std = require_some(hdr_reg.standard(), "HDR MSAA standard FBOs must exist");
    let render_h = require_some(hdr_std.render, "MSAA must allocate _render");
    let resolve_h = require_some(hdr_std.msaa_resolve, "MSAA must allocate _msaaResolve");

    let render = require_spec(&hdr_reg, render_h);
    let resolve = require_spec(&hdr_reg, resolve_h);
    assert_eq!(render.msaa_samples, 4, "_render must have 4x MSAA");
    assert_eq!(
        resolve.msaa_samples, 0,
        "_msaaResolve must be single-sampled"
    );
    assert_eq!(
        render.color_format, resolve.color_format,
        "_render and _msaaResolve must share color format"
    );

    let ldr_reg = require_ok(
        FboRegistry::init_standard_fbos(800, 600, 2, HdrMode::Ldr8Bit),
        "init LDR 2x MSAA standard FBOs",
    );
    let ldr_std = require_some(ldr_reg.standard(), "LDR MSAA standard FBOs must exist");
    let ldr_render_h = require_some(ldr_std.render, "LDR MSAA must allocate _render");
    let ldr_render = require_spec(&ldr_reg, ldr_render_h);
    assert_eq!(
        ldr_render.color_format,
        FboColorFormat::Rgba8,
        "LDR MSAA _render must use Rgba8"
    );
    assert_eq!(ldr_render.msaa_samples, 2, "LDR MSAA should use 2x samples");
}

#[test]
fn standard_fbos_rejects_invalid_dimensions_and_msaa() {
    let err_zero_w = FboRegistry::init_standard_fbos(0, 720, 0, HdrMode::Hdr16F);
    assert!(
        matches!(
            err_zero_w,
            Err(FboError::InvalidDimensions {
                width: 0,
                height: 720,
                ..
            })
        ),
        "zero width must return InvalidDimensions"
    );

    let err_zero_h = FboRegistry::init_standard_fbos(1280, 0, 0, HdrMode::Ldr8Bit);
    assert!(
        matches!(
            err_zero_h,
            Err(FboError::InvalidDimensions {
                width: 1280,
                height: 0,
                ..
            })
        ),
        "zero height must return InvalidDimensions"
    );

    let err_huge =
        FboRegistry::init_standard_fbos(MAX_RENDERBUFFER_SIZE + 1, 720, 0, HdrMode::Hdr16F);
    assert!(
        matches!(err_huge, Err(FboError::InvalidDimensions { .. })),
        "dimensions above MAX_RENDERBUFFER_SIZE must fail"
    );

    let err_non_pow2_msaa = FboRegistry::init_standard_fbos(640, 480, 3, HdrMode::Hdr16F);
    assert!(
        matches!(
            err_non_pow2_msaa,
            Err(FboError::InvalidMsaaSamples { samples: 3, .. })
        ),
        "non-power-of-two MSAA sample count must fail"
    );

    let err_excess_msaa = FboRegistry::init_standard_fbos(640, 480, 32, HdrMode::Hdr16F);
    assert!(
        matches!(
            err_excess_msaa,
            Err(FboError::InvalidMsaaSamples { samples: 32, .. })
        ),
        "MSAA count above maximum must fail"
    );
}

#[test]
fn custom_fbo_validation_and_capacity_limits() {
    let mut reg = FboRegistry::new();

    let empty_name = reg.create_fbo(FboSpec {
        name: String::new(),
        width: 64,
        height: 64,
        color_format: FboColorFormat::Rgba8,
        depth_format: FboDepthFormat::None,
        msaa_samples: 0,
    });
    assert!(
        matches!(empty_name, Err(FboError::InvalidName { len: 0 })),
        "empty FBO name must be rejected"
    );

    let missing_attach = reg.create_fbo(FboSpec {
        name: String::from("_empty"),
        width: 64,
        height: 64,
        color_format: FboColorFormat::None,
        depth_format: FboDepthFormat::None,
        msaa_samples: 0,
    });
    assert_eq!(
        missing_attach,
        Err(FboError::MissingAttachment),
        "FBO without color or depth attachment must fail"
    );

    for i in 0..MAX_FBOS {
        let handle = require_ok(
            reg.create_fbo(FboSpec {
                name: format!("_custom{i}"),
                width: 32,
                height: 32,
                color_format: FboColorFormat::Rgb10A2,
                depth_format: FboDepthFormat::Depth32F,
                msaa_samples: 0,
            }),
            "create custom FBO within capacity",
        );
        assert_eq!(
            reg.find_by_name(&format!("_custom{i}")),
            Some(handle),
            "find_by_name must locate created FBO"
        );
    }

    assert_eq!(reg.len(), MAX_FBOS, "registry should hold MAX_FBOS entries");
    assert!(
        reg.total_estimated_bytes() > 0,
        "VRAM estimate should be positive"
    );

    let overflow = reg.create_fbo(FboSpec {
        name: String::from("_overflow"),
        width: 32,
        height: 32,
        color_format: FboColorFormat::Rgba8,
        depth_format: FboDepthFormat::None,
        msaa_samples: 0,
    });
    assert_eq!(
        overflow,
        Err(FboError::RegistryFull { capacity: MAX_FBOS }),
        "exceeding MAX_FBOS must return RegistryFull"
    );
}

#[test]
fn fbo_blit_validation_and_scissor_box() {
    let reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 4, HdrMode::Hdr16F),
        "init HDR 4x MSAA registry for blit tests",
    );
    let std_fbos = require_some(reg.standard(), "standard FBOs must exist");
    let render_h = require_some(std_fbos.render, "MSAA _render must exist");
    let resolve_h = require_some(std_fbos.msaa_resolve, "MSAA _msaaResolve must exist");

    let valid_resolve = FboBlitOp::from_boxes(
        Some(render_h),
        [0, 0, 1280, 720],
        Some(resolve_h),
        [0, 0, 1280, 720],
        FBO_MASK_COLOR | FBO_MASK_DEPTH,
        BlitFilter::Nearest,
    );
    assert!(
        reg.validate_blit(&valid_resolve).is_ok(),
        "valid nearest same-size MSAA resolve blit should succeed"
    );

    let bad_linear_depth = FboBlitOp::from_boxes(
        Some(resolve_h),
        [0, 0, 1280, 720],
        None,
        [0, 0, 1280, 720],
        FBO_MASK_COLOR | FBO_MASK_DEPTH,
        BlitFilter::Linear,
    );
    assert!(
        matches!(
            reg.validate_blit(&bad_linear_depth),
            Err(FboError::InvalidBlit { .. })
        ),
        "GL_LINEAR on depth blit must fail validation"
    );

    let bad_msaa_scale = FboBlitOp::from_boxes(
        Some(render_h),
        [0, 0, 1280, 720],
        Some(std_fbos.quarter[0]),
        [0, 0, 640, 360],
        FBO_MASK_COLOR,
        BlitFilter::Nearest,
    );
    assert!(
        matches!(
            reg.validate_blit(&bad_msaa_scale),
            Err(FboError::InvalidBlit { .. })
        ),
        "MSAA resolve with mismatched dimensions must fail"
    );

    let bad_handle = FboBlitOp::from_boxes(
        Some(FboHandle(999)),
        [0, 0, 64, 64],
        None,
        [0, 0, 64, 64],
        FBO_MASK_COLOR,
        BlitFilter::Nearest,
    );
    assert_eq!(
        reg.validate_blit(&bad_handle),
        Err(FboError::UnknownHandle(FboHandle(999))),
        "blit with unknown handle must fail"
    );

    // Flipped Y box matching RB_BokehBlur / RB_SunRays quarterBox convention.
    let flipped = FboBlitOp::from_boxes(
        Some(resolve_h),
        [0, 0, 1280, 720],
        Some(std_fbos.quarter[0]),
        [0, 360, 640, -360],
        FBO_MASK_COLOR,
        BlitFilter::Linear,
    );
    assert!(
        reg.validate_blit(&flipped).is_ok(),
        "single-sampled linear color downsample should succeed"
    );
    assert_eq!(
        flipped.dst_scissor_box(),
        [0, 0, 640, 360],
        "negative dst height should normalize into non-negative scissor box"
    );
}

#[test]
fn dsa_cache_eliminates_redundant_fbo_binds() {
    let mut cache = DsaStateCache::new();

    assert_eq!(
        cache.bind_framebuffer(FramebufferTarget::Both, 0),
        BindOutcome::Redundant,
        "initial default FBO 0 bind is redundant"
    );
    assert_eq!(
        cache.bind_framebuffer(FramebufferTarget::Both, 5),
        BindOutcome::Rebound,
        "binding new FBO 5 to Both must rebind"
    );
    assert_eq!(cache.read_fbo(), 5, "read_fbo must be updated to 5");
    assert_eq!(cache.draw_fbo(), 5, "draw_fbo must be updated to 5");

    assert_eq!(
        cache.bind_framebuffer(FramebufferTarget::Read, 5),
        BindOutcome::Redundant,
        "read FBO already 5"
    );
    assert_eq!(
        cache.bind_framebuffer(FramebufferTarget::Draw, 7),
        BindOutcome::Rebound,
        "draw FBO changing from 5 to 7 must rebind"
    );
    assert_eq!(
        cache.bind_framebuffer(FramebufferTarget::Both, 7),
        BindOutcome::Rebound,
        "Both=7 must rebind because read_fbo is still 5"
    );
    assert_eq!(
        cache.bind_fbo_handle(FramebufferTarget::Both, Some(FboHandle(7))),
        BindOutcome::Redundant,
        "Both=7 via FboHandle must now hit cache"
    );

    let stats = cache.stats();
    assert_eq!(stats.fbo_hits, 3, "expected 3 FBO cache hits");
    assert_eq!(stats.fbo_misses, 3, "expected 3 FBO cache misses");

    cache.bind_null_framebuffers();
    assert_eq!(
        cache.read_fbo(),
        0,
        "bind_null_framebuffers resets read_fbo"
    );
    assert_eq!(
        cache.draw_fbo(),
        0,
        "bind_null_framebuffers resets draw_fbo"
    );
}

#[test]
fn dsa_cache_tracks_texture_units_and_bounds() {
    let mut cache = DsaStateCache::new();

    assert_eq!(
        cache.bind_texture(0, 42),
        Some(BindOutcome::Rebound),
        "first bind on unit 0 must miss"
    );
    assert_eq!(
        cache.bind_texture(0, 42),
        Some(BindOutcome::Redundant),
        "repeated bind of texture 42 on unit 0 must hit"
    );
    assert_eq!(
        cache.bind_texture(31, 99),
        Some(BindOutcome::Rebound),
        "binding unit 31 (highest valid unit) must succeed"
    );
    assert_eq!(
        cache.active_texture_unit(),
        31,
        "active texture unit should track latest bound unit"
    );
    assert_eq!(
        cache.bound_texture(0),
        Some(42),
        "unit 0 binding must remain intact after unit 31 bind"
    );
    assert_eq!(
        cache.bound_texture(31),
        Some(99),
        "unit 31 binding must be 99"
    );
    assert_eq!(
        cache.bind_texture(32, 1),
        None,
        "unit 32 is out of range and must return None"
    );
    assert_eq!(
        cache.set_active_texture_unit(32),
        None,
        "activating unit 32 must return None"
    );
    assert_eq!(
        cache.set_active_texture_unit(31),
        Some(BindOutcome::Redundant),
        "unit 31 is already active"
    );

    let stats = cache.stats();
    assert_eq!(stats.texture_hits, 2, "expected 2 texture cache hits");
    assert_eq!(stats.texture_misses, 2, "expected 2 texture cache misses");

    cache.bind_null_textures();
    assert_eq!(
        cache.bound_texture(0),
        Some(0),
        "bind_null_textures clears unit 0"
    );
    assert_eq!(
        cache.bound_texture(31),
        Some(0),
        "bind_null_textures clears unit 31"
    );
    assert_eq!(
        cache.active_texture_unit(),
        0,
        "bind_null_textures resets active unit to 0"
    );
}

#[test]
fn dsa_cache_tracks_program_vao_vbo_ibo_and_stats() {
    let mut cache = DsaStateCache::new();

    assert_eq!(
        cache.bind_program(10),
        BindOutcome::Rebound,
        "first program bind misses"
    );
    assert_eq!(
        cache.bind_program(10),
        BindOutcome::Redundant,
        "duplicate program bind hits"
    );
    assert_eq!(
        cache.bind_vao(3),
        BindOutcome::Rebound,
        "first VAO bind misses"
    );
    assert_eq!(
        cache.bind_vao(3),
        BindOutcome::Redundant,
        "duplicate VAO bind hits"
    );
    assert_eq!(
        cache.bind_vbo(11),
        BindOutcome::Rebound,
        "first VBO bind misses"
    );
    assert_eq!(
        cache.bind_vbo(11),
        BindOutcome::Redundant,
        "duplicate VBO bind hits"
    );
    assert_eq!(
        cache.bind_ibo(22),
        BindOutcome::Rebound,
        "first IBO bind misses"
    );
    assert_eq!(
        cache.bind_ibo(22),
        BindOutcome::Redundant,
        "duplicate IBO bind hits"
    );

    let stats = cache.stats();
    assert_eq!(stats.hits, 4, "expected 4 total hits");
    assert_eq!(stats.misses, 4, "expected 4 total misses");
    assert_eq!(stats.program_hits, 1, "expected 1 program hit");
    assert_eq!(stats.buffer_hits, 3, "expected 3 buffer hits");
    assert_eq!(stats.total_binds(), 8, "expected 8 total bind calls");
    assert!(
        (stats.hit_rate() - 0.5).abs() < 1.0e-9,
        "hit rate should be exactly 0.5"
    );

    cache.reset_bindings();
    assert_eq!(cache.bound_program(), 0, "reset_bindings clears program");
    assert_eq!(cache.bound_vao(), 0, "reset_bindings clears VAO");
    assert_eq!(cache.bound_vbo(), 0, "reset_bindings clears VBO");
    assert_eq!(cache.bound_ibo(), 0, "reset_bindings clears IBO");

    cache.reset_stats();
    assert_eq!(
        cache.stats().total_binds(),
        0,
        "reset_stats zeroes telemetry counters"
    );
}

#[test]
fn auto_exposure_adapts_smoothly_to_bright_and_dark_scenes() {
    let cfg = PostProcessConfig::default();

    // Bright scene: exposure should decrease smoothly over time.
    let mut bright_state = AutoExposureState::default();
    let mut prev = bright_state.current_exposure();
    for _ in 0..30 {
        let next = bright_state.update_exposure(4.0, 1.0 / 60.0, &cfg);
        assert!(
            next < prev,
            "exposure should decrease monotonically toward bright scene ({next} < {prev})"
        );
        prev = next;
    }

    // Dark scene: exposure should increase smoothly over time.
    let mut dark_state = AutoExposureState::default();
    let mut prev_dark = dark_state.current_exposure();
    for _ in 0..30 {
        let next = dark_state.update_exposure(0.125, 1.0 / 60.0, &cfg);
        assert!(
            next > prev_dark,
            "exposure should increase monotonically toward dark scene ({next} > {prev_dark})"
        );
        prev_dark = next;
    }
}

#[test]
fn auto_exposure_clamps_to_min_and_max_ev_bounds() {
    let cfg = PostProcessConfig {
        auto_exposure_min: -2.0,
        auto_exposure_max: 2.0,
        tone_min_avg_max_linear: [1.0 / 256.0, 0.25, 1.0],
        ..PostProcessConfig::default()
    };
    let min_expected = 0.25 * (-2.0_f32).exp2();
    let max_expected = 0.25 * (2.0_f32).exp2();

    let mut state = AutoExposureState::default();
    let no_step = state.update_exposure(100.0, 0.0, &cfg);
    assert!(
        (no_step - 0.25).abs() < 1.0e-6,
        "zero dt should not change adapted exposure"
    );

    let mut exp_bright = 0.0;
    for _ in 0..200 {
        exp_bright = state.update_exposure(1.0e6, 0.1, &cfg);
    }
    assert!(
        (exp_bright - min_expected).abs() < 1.0e-5,
        "extreme bright scene must clamp exposure to min EV ({exp_bright} vs {min_expected})"
    );

    let mut exp_dark = 0.0;
    for _ in 0..200 {
        exp_dark = state.update_exposure(0.0, 0.1, &cfg);
    }
    assert!(
        (exp_dark - max_expected).abs() < 1.0e-5,
        "total darkness must clamp exposure to max EV ({exp_dark} vs {max_expected})"
    );
}

#[test]
fn filmic_tonemap_is_monotonic_and_saturates_at_white_point() {
    let white_point = 11.2;
    let exposure = 1.0;

    let black = compute_filmic_tonemap([0.0, 0.0, 0.0], exposure, white_point);
    assert!(
        black.iter().all(|&c| c.abs() < 1.0e-6),
        "black input must map to [0, 0, 0], got {black:?}"
    );

    let mut prev = -1.0_f32;
    for step in 0..=40_u16 {
        let v = f32::from(step) * 0.25;
        let mapped = compute_filmic_tonemap([v, v, v], exposure, white_point);
        assert!(
            mapped[0] >= prev,
            "filmic curve must be monotonically non-decreasing at v={v}: {} < {prev}",
            mapped[0]
        );
        assert!(
            (0.0..=1.0).contains(&mapped[0]),
            "filmic output must stay in [0, 1], got {}",
            mapped[0]
        );
        prev = mapped[0];
    }

    let at_white = compute_filmic_tonemap([white_point; 3], exposure, white_point);
    assert!(
        at_white.iter().all(|&c| (c - 1.0).abs() < 1.0e-5),
        "input equal to white_point must map to 1.0, got {at_white:?}"
    );

    let above_white = compute_filmic_tonemap([white_point * 4.0; 3], exposure, white_point);
    assert!(
        above_white.iter().all(|&c| (c - 1.0).abs() < 1.0e-6),
        "input above white_point must saturate at 1.0, got {above_white:?}"
    );

    let bad_inputs = compute_filmic_tonemap([f32::NAN, -5.0, f32::INFINITY], 1.0, white_point);
    assert!(
        bad_inputs.iter().all(|&c| c.is_finite() && c >= 0.0),
        "non-finite and negative channels must be sanitized safely: {bad_inputs:?}"
    );
}

#[test]
fn srgb_and_linear_round_trip_accurately() {
    assert!(
        linear_to_srgb(0.0).abs() < 1.0e-7 && srgb_to_linear(0.0).abs() < 1.0e-7,
        "0.0 must map to 0.0 in both directions"
    );
    assert!(
        (linear_to_srgb(1.0) - 1.0).abs() < 1.0e-7 && (srgb_to_linear(1.0) - 1.0).abs() < 1.0e-7,
        "1.0 must map to 1.0 in both directions"
    );

    for i in 0_u16..=100 {
        let lin = f32::from(i) / 100.0;
        let srgb = linear_to_srgb(lin);
        let recovered = srgb_to_linear(srgb);
        assert!(
            (recovered - lin).abs() < 1.0e-5,
            "sRGB round-trip failed for linear={lin}: srgb={srgb}, recovered={recovered}"
        );
    }

    // Verify linear segment near zero and out-of-range clamping.
    let small_lin = 0.001;
    let small_srgb = linear_to_srgb(small_lin);
    assert!(
        (small_srgb - 0.012_92).abs() < 1.0e-6,
        "toe region should use 12.92 slope"
    );
    assert!(
        linear_to_srgb(-0.5).abs() < 1.0e-7 && (linear_to_srgb(2.0) - 1.0).abs() < 1.0e-7,
        "linear_to_srgb must clamp out-of-range values"
    );
    assert!(
        srgb_to_linear(f32::NAN).abs() < 1.0e-7,
        "srgb_to_linear must map NaN to 0.0"
    );
}

#[test]
fn luminance_log_average_matches_calclevels4x() {
    assert!(
        compute_luminance_log_average(&[]).abs() < 1.0e-7,
        "empty HDR buffer must return 0.0"
    );

    let uniform = [[0.5, 0.5, 0.5]; 16];
    let avg_uniform = compute_luminance_log_average(&uniform);
    assert!(
        (avg_uniform - 0.5).abs() < 1.0e-5,
        "uniform 0.5 gray must have log-average luminance 0.5, got {avg_uniform}"
    );

    // Geometric mean of 1.0 and 4.0 is 2.0.
    let two_tone = [[1.0, 1.0, 1.0], [4.0, 4.0, 4.0]];
    let geo_mean = compute_luminance_log_average(&two_tone);
    assert!(
        (geo_mean - 2.0).abs() < 1.0e-5,
        "log-average of 1.0 and 4.0 must equal geometric mean 2.0, got {geo_mean}"
    );

    // Rec. 709 weighting: pure green > pure red > pure blue.
    let lum_r = compute_luminance_log_average(&[[1.0, 0.0, 0.0]]);
    let lum_g = compute_luminance_log_average(&[[0.0, 1.0, 0.0]]);
    let lum_b = compute_luminance_log_average(&[[0.0, 0.0, 1.0]]);
    assert!(
        lum_g > lum_r && lum_r > lum_b,
        "luminance weights must satisfy green ({lum_g}) > red ({lum_r}) > blue ({lum_b})"
    );

    // Extreme dark clamps at 2^-10, extreme bright clamps at 2^10.
    let lum_black = compute_luminance_log_average(&[[0.0, 0.0, 0.0]]);
    assert!(
        (lum_black - (-10.0_f32).exp2()).abs() < 1.0e-6,
        "pure black should clamp at 2^-10"
    );
    let lum_sun = compute_luminance_log_average(&[[1.0e6, 1.0e6, 1.0e6]]);
    assert!(
        (lum_sun - (10.0_f32).exp2()).abs() < 1.0e-3,
        "extreme bright pixel should clamp at 2^10"
    );
}

#[test]
fn plan_postprocess_ldr_minimal_and_ldr_msaa() {
    let ldr_cfg = PostProcessConfig {
        hdr: HdrMode::Ldr8Bit,
        ssao: SsaoMode::Disabled,
        sun_rays: SunRaysMode::Disabled,
        bokeh: BokehMode::Disabled,
        ..PostProcessConfig::default()
    };

    // LDR without MSAA renders straight to screen: zero post-process passes.
    let ldr_reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 0, HdrMode::Ldr8Bit),
        "init LDR non-MSAA registry",
    );
    let passes = plan_postprocess_frame(&ldr_reg, &ldr_cfg, 1.0, None);
    assert!(
        passes.is_empty(),
        "LDR non-MSAA minimal should emit zero offscreen passes"
    );

    // LDR with MSAA only needs FinalBlit from msaaResolve to screen (None).
    let msaa_reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 4, HdrMode::Ldr8Bit),
        "init LDR MSAA registry",
    );
    let msaa_std = require_some(msaa_reg.standard(), "standard FBOs must exist");
    let msaa_passes = plan_postprocess_frame(&msaa_reg, &ldr_cfg, 1.0, None);
    assert_eq!(
        msaa_passes.len(),
        1,
        "LDR MSAA minimal should emit only FinalBlit"
    );
    assert_eq!(
        msaa_passes[0].kind,
        PostProcessPassKind::FinalBlit,
        "sole pass must be FinalBlit"
    );
    assert_eq!(
        msaa_passes[0].src_fbo, msaa_std.msaa_resolve,
        "FinalBlit must read from msaaResolve"
    );
    assert_eq!(
        msaa_passes[0].dst_fbo, None,
        "FinalBlit must target default screen framebuffer"
    );
}

#[test]
fn plan_postprocess_full_hdr_ssao_godrays_bokeh_order() {
    let reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 0, HdrMode::Hdr16F),
        "init HDR registry",
    );
    let std_fbos = require_some(reg.standard(), "standard FBOs must exist");
    let cfg = PostProcessConfig {
        hdr: HdrMode::Hdr16F,
        ssao: SsaoMode::Enabled,
        sun_rays: SunRaysMode::Enabled,
        bokeh: BokehMode::Enabled,
        dof_focus_dist: 512.0,
        dof_scale: 0.75,
        ..PostProcessConfig::default()
    };

    let passes = plan_postprocess_frame(&reg, &cfg, 0.5, Some([0.65, 0.8]));
    let kinds: Vec<PostProcessPassKind> = passes.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        vec![
            PostProcessPassKind::Ssao,
            PostProcessPassKind::DepthBlurH,
            PostProcessPassKind::DepthBlurV,
            PostProcessPassKind::CalcLevels4x,
            PostProcessPassKind::AutoExposureUpdate,
            PostProcessPassKind::ToneMap,
            PostProcessPassKind::GodRays,
            PostProcessPassKind::BokehDof,
            PostProcessPassKind::FinalBlit,
        ],
        "full pipeline must emit all 9 passes in deterministic GL2 order"
    );

    assert_eq!(
        passes[0].viewport,
        [0, 0, 640, 360],
        "SSAO runs at half resolution"
    );
    assert_eq!(
        passes[3].viewport,
        [0, 0, 256, 256],
        "CalcLevels4x runs at 256x256 scratch resolution"
    );
    assert_eq!(
        passes[4].viewport,
        [0, 0, 1, 1],
        "AutoExposureUpdate runs on 1x1 levels FBO"
    );
    assert_eq!(
        passes[5].dst_fbo,
        Some(std_fbos.screen_scratch),
        "ToneMap writes to screenScratch FBO"
    );
    assert!(
        (passes[6].uniforms[0] - 0.65).abs() < 1.0e-6
            && (passes[6].uniforms[1] - 0.8).abs() < 1.0e-6,
        "GodRays uniforms must carry sun screen UV coordinates"
    );
    assert_eq!(
        passes[8].src_fbo,
        Some(std_fbos.screen_scratch),
        "FinalBlit reads tone-mapped screenScratch"
    );
    assert_eq!(
        passes[8].dst_fbo, None,
        "FinalBlit targets default screen framebuffer"
    );
}

#[test]
fn plan_postprocess_skips_godrays_when_sun_behind_camera() {
    let reg = require_ok(
        FboRegistry::init_standard_fbos(1280, 720, 0, HdrMode::Hdr16F),
        "init HDR registry",
    );
    let cfg = PostProcessConfig {
        hdr: HdrMode::Hdr16F,
        ssao: SsaoMode::Enabled,
        sun_rays: SunRaysMode::Enabled,
        bokeh: BokehMode::Enabled,
        ..PostProcessConfig::default()
    };

    let passes = plan_postprocess_frame(&reg, &cfg, 0.5, None);
    let kinds: Vec<PostProcessPassKind> = passes.iter().map(|p| p.kind).collect();
    assert!(
        !kinds.contains(&PostProcessPassKind::GodRays),
        "GodRays must be skipped when sun_screen_pos is None"
    );
    assert_eq!(
        kinds.len(),
        8,
        "all 8 non-GodRays passes should still be scheduled"
    );

    let nan_passes = plan_postprocess_frame(&reg, &cfg, 0.5, Some([f32::NAN, 0.5]));
    assert!(
        !nan_passes
            .iter()
            .any(|p| p.kind == PostProcessPassKind::GodRays),
        "GodRays must be skipped for non-finite sun coordinates"
    );

    let zero_dof_cfg = PostProcessConfig {
        dof_scale: 0.0,
        ..cfg
    };
    let no_bokeh = plan_postprocess_frame(&reg, &zero_dof_cfg, 0.5, None);
    assert!(
        !no_bokeh
            .iter()
            .any(|p| p.kind == PostProcessPassKind::BokehDof),
        "BokehDof must be skipped when dof_scale is 0.0"
    );
}

#[test]
fn plan_postprocess_hdr_msaa_reads_resolved_target() {
    let reg = require_ok(
        FboRegistry::init_standard_fbos(1920, 1080, 4, HdrMode::Hdr16F),
        "init HDR 4x MSAA registry",
    );
    let std_fbos = require_some(reg.standard(), "standard FBOs must exist");
    let cfg = PostProcessConfig {
        hdr: HdrMode::Hdr16F,
        ssao: SsaoMode::Disabled,
        sun_rays: SunRaysMode::Disabled,
        bokeh: BokehMode::Disabled,
        ..PostProcessConfig::default()
    };

    let passes = plan_postprocess_frame(&reg, &cfg, 0.25, None);
    let kinds: Vec<PostProcessPassKind> = passes.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        vec![
            PostProcessPassKind::CalcLevels4x,
            PostProcessPassKind::AutoExposureUpdate,
            PostProcessPassKind::ToneMap,
            PostProcessPassKind::FinalBlit,
        ],
        "HDR minimal pipeline should emit 4 passes"
    );
    assert_eq!(
        passes[0].src_fbo, std_fbos.msaa_resolve,
        "CalcLevels4x must read from resolved MSAA FBO, not raw MSAA render FBO"
    );
    assert_eq!(
        passes[2].src_fbo, std_fbos.msaa_resolve,
        "ToneMap must read from resolved MSAA FBO"
    );
}
