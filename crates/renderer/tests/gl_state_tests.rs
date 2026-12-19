//! Headless integration tests for the OpenGL 1.x state machine, texture
//! uploader, and backend draw executor (`crates/renderer/src/gl_state.rs`).

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering};

use ioq3_renderer::gl_state::{
    DEPTH_HACK_FAR, DepthRangeMode, DepthWrite, GL_ALPHA_TEST, GL_BACK, GL_BLEND, GL_CLAMP_TO_EDGE,
    GL_CLIP_PLANE0, GL_COLOR_BUFFER_BIT, GL_COMBINE, GL_COMBINE_RGB, GL_CULL_FACE,
    GL_DEPTH_BUFFER_BIT, GL_DEPTH_TEST, GL_DST_ALPHA, GL_DST_COLOR, GL_EQUAL, GL_EXTENSIONS,
    GL_FILL, GL_FRONT, GL_FRONT_AND_BACK, GL_GEQUAL, GL_GREATER, GL_LEQUAL, GL_LESS, GL_LINE,
    GL_LINEAR, GL_LINEAR_MIPMAP_LINEAR, GL_MAX_TEXTURE_SIZE, GL_MAX_TEXTURE_UNITS, GL_MODELVIEW,
    GL_MODULATE, GL_ONE, GL_ONE_MINUS_DST_ALPHA, GL_ONE_MINUS_DST_COLOR, GL_ONE_MINUS_SRC_ALPHA,
    GL_ONE_MINUS_SRC_COLOR, GL_OPERAND0_RGB, GL_OPERAND1_RGB, GL_POLYGON_OFFSET_FILL, GL_PREVIOUS,
    GL_PROJECTION, GL_RENDERER, GL_REPEAT, GL_RGB_SCALE, GL_SCISSOR_TEST, GL_SOURCE0_RGB,
    GL_SOURCE1_RGB, GL_SRC_ALPHA, GL_SRC_ALPHA_SATURATE, GL_SRC_COLOR, GL_TEXTURE, GL_TEXTURE_2D,
    GL_TEXTURE_ENV, GL_TEXTURE_ENV_MODE, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER,
    GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T, GL_TEXTURE0, GL_TEXTURE1, GL_UNPACK_ALIGNMENT, GL_VENDOR,
    GL_VERSION, GL_ZERO, GLS_2D_STATE_BITS, GlApi, GlCall, GlExtensionProcs, GlStateTracker,
    INITIAL_GL_STATE_BITS, MipmapFilter, MockGl, PolygonOffsetMode, SystemGl, TextureWrapMode,
    WindingMode, is_valid_gl_proc_ptr,
};
use ioq3_renderer::image_proc::{RgbaImageData, build_mip_chain};
use ioq3_renderer::shader::{
    CullType, GLS_ATEST_GE_80, GLS_ATEST_GT_0, GLS_ATEST_LT_80, GLS_DEFAULT, GLS_DEPTHFUNC_EQUAL,
    GLS_DEPTHMASK_TRUE, GLS_DEPTHTEST_DISABLE, GLS_DSTBLEND_DST_ALPHA, GLS_DSTBLEND_ONE,
    GLS_DSTBLEND_ONE_MINUS_DST_ALPHA, GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA,
    GLS_DSTBLEND_ONE_MINUS_SRC_COLOR, GLS_DSTBLEND_SRC_ALPHA, GLS_DSTBLEND_SRC_COLOR,
    GLS_DSTBLEND_ZERO, GLS_POLYMODE_LINE, GLS_SRCBLEND_ALPHA_SATURATE, GLS_SRCBLEND_DST_ALPHA,
    GLS_SRCBLEND_DST_COLOR, GLS_SRCBLEND_ONE, GLS_SRCBLEND_ONE_MINUS_DST_ALPHA,
    GLS_SRCBLEND_ONE_MINUS_DST_COLOR, GLS_SRCBLEND_ONE_MINUS_SRC_ALPHA, GLS_SRCBLEND_SRC_ALPHA,
    GLS_SRCBLEND_ZERO,
};

struct SampleTriangle {
    xyz: [[f32; 3]; 3],
    uv0: [[f32; 2]; 3],
    uv1: [[f32; 2]; 3],
    colors: [[u8; 4]; 3],
    indices: [u32; 3],
}

fn gl_i32(val: u32) -> i32 {
    i32::try_from(val).unwrap_or(0)
}

fn sample_triangle() -> SampleTriangle {
    SampleTriangle {
        xyz: [[0.0, 0.0, -10.0], [10.0, 0.0, -10.0], [5.0, 10.0, -10.0]],
        uv0: [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]],
        uv1: [[0.25, 0.25], [0.75, 0.25], [0.5, 0.75]],
        colors: [[255, 255, 255, 255]; 3],
        indices: [0_u32, 1, 2],
    }
}

fn build_gradient_image(width: u32, height: u32) -> RgbaImageData {
    let pixel_count = usize::try_from(width)
        .unwrap_or(0)
        .saturating_mul(usize::try_from(height).unwrap_or(0));
    let mut rgba = Vec::with_capacity(pixel_count.saturating_mul(4));
    for y in 0..height {
        for x in 0..width {
            let r = u8::try_from(x.saturating_mul(32).min(255)).unwrap_or(255);
            let g = u8::try_from(y.saturating_mul(64).min(255)).unwrap_or(255);
            rgba.extend_from_slice(&[r, g, 128, 255]);
        }
    }
    RgbaImageData {
        width,
        height,
        rgba,
    }
}

fn sample_matrices() -> ([f32; 16], [f32; 16]) {
    let proj = [
        1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.333, 0.0, 0.0, 0.0, 0.0, -1.002, -1.0, 0.0, 0.0, -8.008, 0.0,
    ];
    let mv = [
        0.0_f32, 0.0, -1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    (proj, mv)
}

#[test]
fn gl_state_all_src_blend_modes() {
    let cases = [
        (GLS_SRCBLEND_ZERO, GL_ZERO),
        (GLS_SRCBLEND_ONE, GL_ONE),
        (GLS_SRCBLEND_DST_COLOR, GL_DST_COLOR),
        (GLS_SRCBLEND_ONE_MINUS_DST_COLOR, GL_ONE_MINUS_DST_COLOR),
        (GLS_SRCBLEND_SRC_ALPHA, GL_SRC_ALPHA),
        (GLS_SRCBLEND_ONE_MINUS_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA),
        (GLS_SRCBLEND_DST_ALPHA, GL_DST_ALPHA),
        (GLS_SRCBLEND_ONE_MINUS_DST_ALPHA, GL_ONE_MINUS_DST_ALPHA),
        (GLS_SRCBLEND_ALPHA_SATURATE, GL_SRC_ALPHA_SATURATE),
    ];

    let mut tracker = GlStateTracker::new(MockGl::new());
    for (src_bit, expected_gl_src) in cases {
        tracker.gl_mut().clear_calls();
        let bits = INITIAL_GL_STATE_BITS | src_bit | GLS_DSTBLEND_ZERO;
        tracker.set_gl_state(bits);
        assert_eq!(
            tracker.gl().calls(),
            &[
                GlCall::Enable(GL_BLEND),
                GlCall::BlendFunc {
                    src: expected_gl_src,
                    dst: GL_ZERO,
                },
            ],
            "unexpected blend calls for src bit {src_bit:#x}"
        );
    }

    tracker.gl_mut().clear_calls();
    tracker.set_gl_state(INITIAL_GL_STATE_BITS);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Disable(GL_BLEND)],
        "clearing blend bits should disable GL_BLEND"
    );
}

#[test]
fn gl_state_all_dst_blend_modes() {
    let cases = [
        (GLS_DSTBLEND_ZERO, GL_ZERO),
        (GLS_DSTBLEND_ONE, GL_ONE),
        (GLS_DSTBLEND_SRC_COLOR, GL_SRC_COLOR),
        (GLS_DSTBLEND_ONE_MINUS_SRC_COLOR, GL_ONE_MINUS_SRC_COLOR),
        (GLS_DSTBLEND_SRC_ALPHA, GL_SRC_ALPHA),
        (GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA),
        (GLS_DSTBLEND_DST_ALPHA, GL_DST_ALPHA),
        (GLS_DSTBLEND_ONE_MINUS_DST_ALPHA, GL_ONE_MINUS_DST_ALPHA),
    ];

    let mut tracker = GlStateTracker::new(MockGl::new());
    for (dst_bit, expected_gl_dst) in cases {
        tracker.gl_mut().clear_calls();
        let bits = INITIAL_GL_STATE_BITS | GLS_SRCBLEND_ONE | dst_bit;
        tracker.set_gl_state(bits);
        assert_eq!(
            tracker.gl().calls(),
            &[
                GlCall::Enable(GL_BLEND),
                GlCall::BlendFunc {
                    src: GL_ONE,
                    dst: expected_gl_dst,
                },
            ],
            "unexpected blend calls for dst bit {dst_bit:#x}"
        );
    }
}

#[test]
fn gl_state_individual_depth_and_polymode_bits() {
    let mut tracker = GlStateTracker::new(MockGl::new());

    // Toggle depth mask off then back on.
    tracker.set_gl_state(GLS_DEPTHTEST_DISABLE);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::DepthMask(DepthWrite::Disabled)],
        "clearing GLS_DEPTHMASK_TRUE must disable depth writes"
    );
    tracker.set_gl_state(GLS_DEPTHTEST_DISABLE | GLS_DEPTHMASK_TRUE);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::DepthMask(DepthWrite::Enabled)],
        "setting GLS_DEPTHMASK_TRUE must enable depth writes"
    );

    // Toggle depth test on then off.
    tracker.set_gl_state(GLS_DEPTHMASK_TRUE);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::Enable(GL_DEPTH_TEST)],
        "clearing GLS_DEPTHTEST_DISABLE must enable depth testing"
    );
    tracker.set_gl_state(GLS_DEPTHTEST_DISABLE | GLS_DEPTHMASK_TRUE);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::Disable(GL_DEPTH_TEST)],
        "setting GLS_DEPTHTEST_DISABLE must disable depth testing"
    );

    // Toggle depth func EQUAL then LEQUAL.
    tracker.set_gl_state(INITIAL_GL_STATE_BITS | GLS_DEPTHFUNC_EQUAL);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::DepthFunc(GL_EQUAL)],
        "setting GLS_DEPTHFUNC_EQUAL must call DepthFunc(GL_EQUAL)"
    );
    tracker.set_gl_state(INITIAL_GL_STATE_BITS);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::DepthFunc(GL_LEQUAL)],
        "clearing GLS_DEPTHFUNC_EQUAL must call DepthFunc(GL_LEQUAL)"
    );

    // Toggle wireframe polygon mode then fill.
    tracker.set_gl_state(INITIAL_GL_STATE_BITS | GLS_POLYMODE_LINE);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::PolygonMode {
            face: GL_FRONT_AND_BACK,
            mode: GL_LINE,
        }],
        "setting GLS_POLYMODE_LINE must switch to GL_LINE"
    );
    tracker.set_gl_state(INITIAL_GL_STATE_BITS);
    assert_eq!(
        tracker.gl_mut().take_calls(),
        vec![GlCall::PolygonMode {
            face: GL_FRONT_AND_BACK,
            mode: GL_FILL,
        }],
        "clearing GLS_POLYMODE_LINE must restore GL_FILL"
    );
}

#[test]
fn gl_state_combined_transitions_and_caching() {
    let mut tracker = GlStateTracker::new(MockGl::new());

    let combined = GLS_DEPTHFUNC_EQUAL
        | GLS_SRCBLEND_SRC_ALPHA
        | GLS_DSTBLEND_ONE_MINUS_SRC_ALPHA
        | GLS_POLYMODE_LINE
        | GLS_ATEST_GE_80;
    tracker.set_gl_state(combined);
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::DepthFunc(GL_EQUAL),
            GlCall::Enable(GL_BLEND),
            GlCall::BlendFunc {
                src: GL_SRC_ALPHA,
                dst: GL_ONE_MINUS_SRC_ALPHA,
            },
            GlCall::DepthMask(DepthWrite::Disabled),
            GlCall::PolygonMode {
                face: GL_FRONT_AND_BACK,
                mode: GL_LINE,
            },
            GlCall::Enable(GL_DEPTH_TEST),
            GlCall::Enable(GL_ALPHA_TEST),
            GlCall::AlphaFunc {
                func: GL_GEQUAL,
                ref_val: 0.5,
            },
        ],
        "combined state transition should emit every changed bit in GL_State order"
    );
    assert_eq!(
        tracker.current_state_bits(),
        combined,
        "cached state bits should match applied bitmask"
    );

    // Repeating identical bits emits nothing.
    tracker.gl_mut().clear_calls();
    tracker.set_gl_state(combined);
    assert!(
        tracker.gl().calls().is_empty(),
        "identical state bits must not emit redundant GL calls"
    );

    // Revert every bit back to initial state.
    tracker.set_gl_state(INITIAL_GL_STATE_BITS);
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::DepthFunc(GL_LEQUAL),
            GlCall::Disable(GL_BLEND),
            GlCall::DepthMask(DepthWrite::Enabled),
            GlCall::PolygonMode {
                face: GL_FRONT_AND_BACK,
                mode: GL_FILL,
            },
            GlCall::Disable(GL_DEPTH_TEST),
            GlCall::Disable(GL_ALPHA_TEST),
        ],
        "reverting to initial state bits should undo every GL state flag"
    );
}

#[test]
fn gl_state_all_alpha_test_modes() {
    let cases = [
        (GLS_ATEST_GT_0, GL_GREATER, 0.0_f32),
        (GLS_ATEST_LT_80, GL_LESS, 0.5_f32),
        (GLS_ATEST_GE_80, GL_GEQUAL, 0.5_f32),
    ];

    let mut tracker = GlStateTracker::new(MockGl::new());
    for (atest_bit, expected_func, expected_ref) in cases {
        tracker.gl_mut().clear_calls();
        tracker.set_gl_state(INITIAL_GL_STATE_BITS | atest_bit);
        assert_eq!(
            tracker.gl().calls(),
            &[
                GlCall::Enable(GL_ALPHA_TEST),
                GlCall::AlphaFunc {
                    func: expected_func,
                    ref_val: expected_ref,
                },
            ],
            "unexpected alpha test calls for bit {atest_bit:#x}"
        );
    }

    tracker.gl_mut().clear_calls();
    tracker.set_gl_state(INITIAL_GL_STATE_BITS);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Disable(GL_ALPHA_TEST)],
        "clearing GLS_ATEST_BITS should disable GL_ALPHA_TEST"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_gl_state(INITIAL_GL_STATE_BITS | GLS_ATEST_GT_0 | GLS_ATEST_LT_80);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Disable(GL_ALPHA_TEST)],
        "undefined multi-bit alpha test mask should safely disable GL_ALPHA_TEST"
    );
}

#[test]
fn cull_normal_and_mirror_winding_flip() {
    let mut tracker = GlStateTracker::new(MockGl::new());

    tracker.set_cull(CullType::FrontSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Enable(GL_CULL_FACE), GlCall::CullFace(GL_FRONT)],
        "normal FrontSided should cull GL_FRONT"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_cull(CullType::FrontSided);
    assert!(
        tracker.gl().calls().is_empty(),
        "repeated FrontSided cull should be cached"
    );

    tracker.set_mirror_winding(WindingMode::Normal);
    assert_eq!(
        tracker.current_cull(),
        Some(CullType::FrontSided),
        "setting unchanged winding mode should keep cull cache intact"
    );

    tracker.set_cull(CullType::BackSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Enable(GL_CULL_FACE), GlCall::CullFace(GL_BACK)],
        "normal BackSided should cull GL_BACK"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_cull(CullType::TwoSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Disable(GL_CULL_FACE)],
        "TwoSided should disable GL_CULL_FACE"
    );

    // Enable mirror winding: invalidates cache and flips Front <-> Back.
    tracker.set_cull(CullType::FrontSided);
    tracker.gl_mut().clear_calls();
    tracker.set_mirror_winding(WindingMode::Mirrored);
    assert!(
        tracker.is_mirror_winding(),
        "mirror_winding flag should be active"
    );
    assert_eq!(
        tracker.current_cull(),
        None,
        "switching to mirror winding must invalidate cached cull"
    );

    tracker.set_cull(CullType::FrontSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Enable(GL_CULL_FACE), GlCall::CullFace(GL_BACK)],
        "mirrored FrontSided must flip to GL_BACK"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_cull(CullType::BackSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Enable(GL_CULL_FACE), GlCall::CullFace(GL_FRONT)],
        "mirrored BackSided must flip to GL_FRONT"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_cull(CullType::TwoSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Disable(GL_CULL_FACE)],
        "mirrored TwoSided must still disable GL_CULL_FACE"
    );

    // Returning to normal winding restores original orientation.
    tracker.set_cull(CullType::FrontSided);
    tracker.gl_mut().clear_calls();
    tracker.set_mirror_winding(WindingMode::Normal);
    tracker.set_cull(CullType::FrontSided);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::Enable(GL_CULL_FACE), GlCall::CullFace(GL_FRONT)],
        "returning to Normal winding must restore GL_FRONT culling"
    );
}

#[test]
fn bind_texture_caches_per_unit_and_switches_tmu() {
    let mut tracker = GlStateTracker::new(MockGl::default());

    tracker.bind_texture(0, 7);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::BindTexture2d(7)],
        "unit 0 starts active so binding tex 7 needs only BindTexture2d"
    );
    assert_eq!(
        tracker.bound_textures(),
        [7, 0],
        "bound_textures should record unit 0 = 7"
    );

    tracker.gl_mut().clear_calls();
    tracker.bind_texture(0, 7);
    assert!(
        tracker.gl().calls().is_empty(),
        "redundant bind on unit 0 must be skipped"
    );

    tracker.bind_texture(1, 12);
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::ActiveTexture(1),
            GlCall::ClientActiveTexture(1),
            GlCall::BindTexture2d(12),
        ],
        "binding unit 1 must switch TMU 1 and bind tex 12"
    );
    assert_eq!(
        tracker.bound_textures(),
        [7, 12],
        "bound_textures should track both units independently"
    );
    assert_eq!(
        tracker.active_texture_unit(),
        1,
        "active texture unit should now be 1"
    );

    tracker.gl_mut().clear_calls();
    tracker.bind_texture(2, 99);
    assert!(
        tracker.gl().calls().is_empty(),
        "out-of-range texture unit must be ignored"
    );

    tracker.delete_texture(12);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::DeleteTexture(12)],
        "delete_texture should forward to GlApi"
    );
    assert_eq!(
        tracker.bound_textures(),
        [7, 0],
        "delete_texture should clear cached binding for deleted texture"
    );
}

#[test]
fn upload_rgba_texture_mipmapped_builds_full_chain() {
    let img = build_gradient_image(8, 4);
    let expected_chain = build_mip_chain(&img);
    assert_eq!(
        expected_chain.len(),
        4,
        "8x4 image should yield 4 mip levels (8x4, 4x2, 2x1, 1x1)"
    );

    let mut tracker = GlStateTracker::new(MockGl::new());
    let tex_id =
        tracker.upload_rgba_texture(&img, MipmapFilter::Mipmapped, TextureWrapMode::Repeat);
    assert_eq!(tex_id, 1, "first generated texture ID should be 1");
    assert_eq!(
        tracker.bound_textures()[0],
        0,
        "upload_rgba_texture should unbind texture 0 after upload"
    );

    let calls = tracker.gl().calls();
    assert_eq!(
        &calls[..3],
        &[
            GlCall::GenTexture(1),
            GlCall::BindTexture2d(1),
            GlCall::PixelStoreI {
                pname: GL_UNPACK_ALIGNMENT,
                param: 1,
            },
        ],
        "upload prelude must generate texture, bind it, and set unpack alignment to 1"
    );

    let uploads: Vec<(i32, i32, i32, &[u8])> = calls
        .iter()
        .filter_map(|call| match call {
            GlCall::TexImage2dRgba {
                level,
                width,
                height,
                rgba,
            } => Some((*level, *width, *height, rgba.as_slice())),
            _ => None,
        })
        .collect();
    let expected_dims = [(0, 8, 4), (1, 4, 2), (2, 2, 1), (3, 1, 1)];
    assert_eq!(
        uploads.len(),
        expected_dims.len(),
        "mipmapped 8x4 texture must upload 4 mip levels"
    );
    for (idx, ((lvl, w, h, data), exp_dim)) in uploads.iter().zip(expected_dims).enumerate() {
        assert_eq!(
            (*lvl, *w, *h),
            exp_dim,
            "mip level {idx} dimensions mismatch"
        );
        assert_eq!(
            *data,
            expected_chain[idx].rgba.as_slice(),
            "mip level {idx} pixel bytes must match build_mip_chain"
        );
    }

    let expected_params = [
        (GL_TEXTURE_MIN_FILTER, GL_LINEAR_MIPMAP_LINEAR),
        (GL_TEXTURE_MAG_FILTER, GL_LINEAR),
        (GL_TEXTURE_WRAP_S, GL_REPEAT),
        (GL_TEXTURE_WRAP_T, GL_REPEAT),
    ];
    for (pname, param) in expected_params {
        assert!(
            calls.contains(&GlCall::TexParameterI {
                pname,
                param: gl_i32(param),
            }),
            "missing texture parameter {pname:#x} = {param:#x}"
        );
    }
    assert_eq!(
        calls.last(),
        Some(&GlCall::BindTexture2d(0)),
        "upload must end by unbinding texture 0"
    );
}

#[test]
fn upload_rgba_texture_no_mipmap_clamp_and_invalid_inputs() {
    let img = build_gradient_image(4, 4);
    let mut tracker = GlStateTracker::new(MockGl::new());

    let tex_id =
        tracker.upload_rgba_texture(&img, MipmapFilter::NoMipmap, TextureWrapMode::ClampToEdge);
    assert_eq!(
        tex_id, 1,
        "valid NoMipmap upload should return texture ID 1"
    );

    let calls = tracker.gl().calls();
    let upload_count = calls
        .iter()
        .filter(|c| matches!(c, GlCall::TexImage2dRgba { .. }))
        .count();
    assert_eq!(
        upload_count, 1,
        "NoMipmap upload must submit only base mip level 0"
    );
    let expected_params = [
        (GL_TEXTURE_MIN_FILTER, GL_LINEAR),
        (GL_TEXTURE_MAG_FILTER, GL_LINEAR),
        (GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE),
        (GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE),
    ];
    for (pname, param) in expected_params {
        assert!(
            calls.contains(&GlCall::TexParameterI {
                pname,
                param: gl_i32(param),
            }),
            "missing NoMipmap/ClampToEdge parameter {pname:#x} = {param:#x}"
        );
    }

    let invalid_images = [
        RgbaImageData {
            width: 0,
            height: 4,
            rgba: Vec::new(),
        },
        RgbaImageData {
            width: 4,
            height: 0,
            rgba: Vec::new(),
        },
        RgbaImageData {
            width: 4,
            height: 4,
            rgba: vec![0_u8; 12],
        },
    ];
    for (case_idx, bad) in invalid_images.iter().enumerate() {
        tracker.gl_mut().clear_calls();
        let bad_id =
            tracker.upload_rgba_texture(bad, MipmapFilter::Mipmapped, TextureWrapMode::Repeat);
        assert_eq!(bad_id, 0, "invalid image case {case_idx} must return 0");
        assert!(
            tracker.gl().calls().is_empty(),
            "invalid image case {case_idx} must not emit GL calls"
        );
    }
}

#[test]
fn set_3d_view_configures_matrices_viewport_and_state() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let (proj, mv) = sample_matrices();

    tracker.set_cull(CullType::FrontSided);
    tracker.set_depth_range(DepthRangeMode::DepthHack);
    tracker.gl_mut().clear_calls();

    tracker.set_3d_view([10, 20, 800, 600], &proj, &mv, None);
    assert!(!tracker.is_2d_mode(), "set_3d_view must clear 2D mode flag");
    assert_eq!(
        tracker.current_cull(),
        None,
        "set_3d_view must invalidate cached cull like RB_BeginDrawingView"
    );
    assert_eq!(
        tracker.current_state_bits(),
        GLS_DEFAULT,
        "set_3d_view must establish GLS_DEFAULT"
    );
    assert_eq!(
        tracker.current_depth_range(),
        DepthRangeMode::Normal,
        "set_3d_view must restore Normal depth range"
    );
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::Viewport {
                x: 10,
                y: 20,
                w: 800,
                h: 600,
            },
            GlCall::Scissor {
                x: 10,
                y: 20,
                w: 800,
                h: 600,
            },
            GlCall::Enable(GL_SCISSOR_TEST),
            GlCall::MatrixMode(GL_PROJECTION),
            GlCall::LoadMatrixF(proj),
            GlCall::MatrixMode(GL_MODELVIEW),
            GlCall::LoadMatrixF(mv),
            GlCall::Enable(GL_DEPTH_TEST),
            GlCall::DepthRange {
                near: 0.0,
                far: 1.0,
            },
            GlCall::Disable(GL_CLIP_PLANE0),
        ],
        "set_3d_view call sequence mismatch"
    );
}

#[test]
fn set_2d_view_and_roundtrip_to_3d_view() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let (proj, mv) = sample_matrices();

    tracker.set_3d_view([0, 0, 800, 600], &proj, &mv, None);
    tracker.gl_mut().clear_calls();

    tracker.set_2d_view(800, 600);
    assert!(tracker.is_2d_mode(), "set_2d_view must set 2D mode flag");
    assert_eq!(
        tracker.current_state_bits(),
        GLS_2D_STATE_BITS,
        "set_2d_view must set 2D blend and depth-disable state bits"
    );
    assert_eq!(
        tracker.current_cull(),
        Some(CullType::TwoSided),
        "set_2d_view must set TwoSided culling"
    );
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::Viewport {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            GlCall::Scissor {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            GlCall::MatrixMode(GL_PROJECTION),
            GlCall::LoadIdentity,
            GlCall::Ortho {
                left: 0.0,
                right: 800.0,
                bottom: 600.0,
                top: 0.0,
                z_near: 0.0,
                z_far: 1.0,
            },
            GlCall::MatrixMode(GL_MODELVIEW),
            GlCall::LoadIdentity,
            GlCall::Enable(GL_BLEND),
            GlCall::BlendFunc {
                src: GL_SRC_ALPHA,
                dst: GL_ONE_MINUS_SRC_ALPHA,
            },
            GlCall::DepthMask(DepthWrite::Disabled),
            GlCall::Disable(GL_DEPTH_TEST),
            GlCall::Disable(GL_CULL_FACE),
            GlCall::Disable(GL_CLIP_PLANE0),
        ],
        "set_2d_view (RB_SetGL2D) call sequence mismatch"
    );

    // Transition 2D -> 3D restores depth mask, depth test, and disables blending.
    tracker.gl_mut().clear_calls();
    tracker.set_3d_view([0, 0, 800, 600], &proj, &mv, None);
    assert!(!tracker.is_2d_mode(), "returning to 3D must clear 2D mode");
    let calls = tracker.into_inner().take_calls();
    assert!(
        calls.contains(&GlCall::Disable(GL_BLEND)),
        "2D -> 3D transition must disable GL_BLEND"
    );
    assert!(
        calls.contains(&GlCall::DepthMask(DepthWrite::Enabled)),
        "2D -> 3D transition must re-enable depth writes"
    );
    assert!(
        calls.contains(&GlCall::Enable(GL_DEPTH_TEST)),
        "2D -> 3D transition must re-enable depth test"
    );
}

#[test]
fn set_3d_view_oblique_clip_plane_enable_and_disable() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let identity = [
        1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let portal_plane = [0.0_f64, 1.0, 0.0, -64.0];

    tracker.set_3d_view([0, 0, 640, 480], &identity, &identity, Some(portal_plane));
    let calls = tracker.gl().calls();

    let mv_pos = calls
        .iter()
        .position(|c| *c == GlCall::MatrixMode(GL_MODELVIEW))
        .expect("GL_MODELVIEW must be selected");
    let clip_pos = calls
        .iter()
        .position(|c| {
            *c == GlCall::ClipPlane {
                plane_idx: 0,
                eq: portal_plane,
            }
        })
        .expect("ClipPlane 0 must be configured");
    let enable_pos = calls
        .iter()
        .position(|c| *c == GlCall::Enable(GL_CLIP_PLANE0))
        .expect("GL_CLIP_PLANE0 must be enabled");

    assert!(
        mv_pos < clip_pos && clip_pos < enable_pos,
        "modelview must be loaded before glClipPlane and glEnable(GL_CLIP_PLANE0)"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_3d_view([0, 0, 640, 480], &identity, &identity, None);
    assert!(
        tracker
            .gl()
            .calls()
            .contains(&GlCall::Disable(GL_CLIP_PLANE0)),
        "view without clip plane must disable GL_CLIP_PLANE0"
    );
    assert!(
        !tracker
            .gl()
            .calls()
            .iter()
            .any(|c| matches!(c, GlCall::ClipPlane { .. })),
        "view without clip plane must not call ClipPlane"
    );
}

#[test]
fn depth_range_polygon_offset_and_clear_buffers() {
    let mut tracker = GlStateTracker::new(MockGl::new());

    tracker.set_depth_range(DepthRangeMode::DepthHack);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::DepthRange {
            near: 0.0,
            far: DEPTH_HACK_FAR,
        }],
        "DepthHack must set depth range [0.0, 0.3]"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_depth_range(DepthRangeMode::DepthHack);
    assert!(
        tracker.gl().calls().is_empty(),
        "redundant DepthHack must be skipped"
    );

    tracker.set_depth_range(DepthRangeMode::Normal);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::DepthRange {
            near: 0.0,
            far: 1.0,
        }],
        "Normal must restore depth range [0.0, 1.0]"
    );

    tracker.gl_mut().clear_calls();
    tracker.set_polygon_offset(PolygonOffsetMode::Enabled {
        factor: -1.0,
        units: -2.0,
    });
    tracker.set_polygon_offset(PolygonOffsetMode::Disabled);
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::Enable(GL_POLYGON_OFFSET_FILL),
            GlCall::PolygonOffset {
                factor: -1.0,
                units: -2.0,
            },
            GlCall::Disable(GL_POLYGON_OFFSET_FILL),
        ],
        "polygon offset enable/disable mismatch"
    );

    tracker.gl_mut().clear_calls();
    let clear_rgba = [0.1_f32, 0.2, 0.3, 1.0];
    tracker.clear_buffers(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT, Some(clear_rgba));
    tracker.clear_buffers(GL_DEPTH_BUFFER_BIT, None);
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::ClearColor(clear_rgba),
            GlCall::Clear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT),
            GlCall::Clear(GL_DEPTH_BUFFER_BIT),
        ],
        "clear_buffers sequence mismatch"
    );
}

#[test]
fn draw_single_stage_sets_state_binds_and_draws() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let tri = sample_triangle();

    tracker.draw_single_stage(
        GLS_DEFAULT,
        CullType::FrontSided,
        5,
        &tri.xyz,
        &tri.uv0,
        &tri.colors,
        &[],
    );
    assert!(
        tracker.gl().calls().is_empty(),
        "empty index slice must emit zero GL calls"
    );

    let state = GLS_DEFAULT | GLS_ATEST_GT_0;
    tracker.draw_single_stage(
        state,
        CullType::BackSided,
        5,
        &tri.xyz,
        &tri.uv0,
        &tri.colors,
        &tri.indices,
    );
    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::Enable(GL_CULL_FACE),
            GlCall::CullFace(GL_BACK),
            GlCall::Enable(GL_DEPTH_TEST),
            GlCall::Enable(GL_ALPHA_TEST),
            GlCall::AlphaFunc {
                func: GL_GREATER,
                ref_val: 0.0,
            },
            GlCall::Enable(GL_TEXTURE_2D),
            GlCall::TexEnvI {
                target: GL_TEXTURE_ENV,
                pname: GL_TEXTURE_ENV_MODE,
                param: gl_i32(GL_MODULATE),
            },
            GlCall::BindTexture2d(5),
            GlCall::DrawArraysStage {
                xyz: tri.xyz.to_vec(),
                uv0: tri.uv0.to_vec(),
                uv1: None,
                colors: tri.colors.to_vec(),
                indices: tri.indices.to_vec(),
            },
        ],
        "draw_single_stage call sequence mismatch"
    );
}

#[test]
fn draw_multitexture_stage_overbright_combine_scales() {
    let cases = [
        (0_u8, 1_i32),
        (1_u8, 2_i32),
        (2_u8, 4_i32),
        (5_u8, 4_i32), // clamped to OpenGL max GL_RGB_SCALE = 4
    ];
    let tri = sample_triangle();

    for (overbright_bits, expected_scale) in cases {
        let mut tracker = GlStateTracker::new(MockGl::new());
        tracker.draw_multitexture_stage(
            GLS_DEFAULT,
            CullType::FrontSided,
            10,
            20,
            overbright_bits,
            &tri.xyz,
            &tri.uv0,
            &tri.uv1,
            &tri.colors,
            &tri.indices,
        );

        assert_eq!(
            tracker.active_texture_unit(),
            0,
            "multitexture stage must restore active texture unit 0 (overbright={overbright_bits})"
        );
        assert_eq!(
            tracker.bound_textures(),
            [10, 20],
            "both diffuse and lightmap texture IDs must be tracked (overbright={overbright_bits})"
        );

        assert_eq!(
            tracker.gl().calls(),
            &[
                GlCall::Enable(GL_CULL_FACE),
                GlCall::CullFace(GL_FRONT),
                GlCall::Enable(GL_DEPTH_TEST),
                GlCall::Enable(GL_TEXTURE_2D),
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_TEXTURE_ENV_MODE,
                    param: gl_i32(GL_MODULATE),
                },
                GlCall::BindTexture2d(10),
                GlCall::ActiveTexture(1),
                GlCall::ClientActiveTexture(1),
                GlCall::Enable(GL_TEXTURE_2D),
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_TEXTURE_ENV_MODE,
                    param: gl_i32(GL_COMBINE),
                },
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_COMBINE_RGB,
                    param: gl_i32(GL_MODULATE),
                },
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_SOURCE0_RGB,
                    param: gl_i32(GL_TEXTURE),
                },
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_SOURCE1_RGB,
                    param: gl_i32(GL_PREVIOUS),
                },
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_OPERAND0_RGB,
                    param: gl_i32(GL_SRC_COLOR),
                },
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_OPERAND1_RGB,
                    param: gl_i32(GL_SRC_COLOR),
                },
                GlCall::TexEnvI {
                    target: GL_TEXTURE_ENV,
                    pname: GL_RGB_SCALE,
                    param: expected_scale,
                },
                GlCall::BindTexture2d(20),
                GlCall::DrawArraysStage {
                    xyz: tri.xyz.to_vec(),
                    uv0: tri.uv0.to_vec(),
                    uv1: Some(tri.uv1.to_vec()),
                    colors: tri.colors.to_vec(),
                    indices: tri.indices.to_vec(),
                },
                GlCall::Disable(GL_TEXTURE_2D),
                GlCall::ActiveTexture(0),
                GlCall::ClientActiveTexture(0),
            ],
            "multitexture combine sequence mismatch for overbright={overbright_bits}"
        );
    }
}

#[test]
fn draw_stretch_pic_2d_quad_geometry_color_and_auto_2d_switch() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    tracker.set_2d_view(640, 480);
    tracker.gl_mut().clear_calls();

    let color = [1.0_f32, 0.5, 0.0, 0.25];
    let rect = [16.0_f32, 32.0, 100.0, 40.0];
    let uv = [0.0_f32, 0.25, 0.5, 1.0];
    tracker.draw_stretch_pic_2d(42, color, rect, uv);

    assert_eq!(
        tracker.gl().calls(),
        &[
            GlCall::Color4f(color),
            GlCall::Enable(GL_TEXTURE_2D),
            GlCall::TexEnvI {
                target: GL_TEXTURE_ENV,
                pname: GL_TEXTURE_ENV_MODE,
                param: gl_i32(GL_MODULATE),
            },
            GlCall::BindTexture2d(42),
            GlCall::DrawArraysStage {
                xyz: vec![
                    [16.0, 32.0, 0.0],
                    [116.0, 32.0, 0.0],
                    [116.0, 72.0, 0.0],
                    [16.0, 72.0, 0.0],
                ],
                uv0: vec![[0.0, 0.25], [0.5, 0.25], [0.5, 1.0], [0.0, 1.0]],
                uv1: None,
                colors: vec![[255, 127, 0, 63]; 4],
                indices: vec![3, 0, 2, 2, 0, 1],
            },
        ],
        "draw_stretch_pic_2d must emit exact RB_StretchPic quad geometry, UVs, colors, and indices"
    );

    // Calling draw_stretch_pic_2d while in 3D mode automatically transitions to 2D ortho.
    let identity = [
        1.0_f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    tracker.set_3d_view([0, 0, 1024, 768], &identity, &identity, None);
    tracker.gl_mut().clear_calls();

    tracker.draw_stretch_pic_2d(
        42,
        [-0.5, 2.0, f32::NAN, 1.0],
        [0.0, 0.0, 10.0, 10.0],
        [0.0, 0.0, 1.0, 1.0],
    );
    assert!(
        tracker.is_2d_mode(),
        "draw_stretch_pic_2d after 3D view must switch back into 2D mode"
    );
    assert!(
        tracker.gl().calls().contains(&GlCall::Ortho {
            left: 0.0,
            right: 1024.0,
            bottom: 768.0,
            top: 0.0,
            z_near: 0.0,
            z_far: 1.0,
        }),
        "auto 2D switch must configure orthographic projection for last viewport size"
    );
    let clamped_colors = tracker.gl().calls().iter().find_map(|call| match call {
        GlCall::DrawArraysStage { colors, .. } => Some(colors.as_slice()),
        _ => None,
    });
    assert_eq!(
        clamped_colors,
        Some(&[[0, 255, 0, 255]; 4][..]),
        "out-of-range and NaN color channels must clamp cleanly to 0..=255"
    );
}

#[test]
fn set_default_state_and_read_pixels_rgba() {
    let mut mock = MockGl::new();
    let expected_pixels = vec![10_u8, 20, 30, 255, 40, 50, 60, 255];
    mock.set_read_pixels_response(expected_pixels.clone());

    let mut tracker = GlStateTracker::new(mock);
    tracker.set_default_state();
    assert_eq!(
        tracker.current_state_bits(),
        INITIAL_GL_STATE_BITS,
        "set_default_state must set initial GLS bits"
    );
    assert_eq!(
        tracker.current_cull(),
        Some(CullType::TwoSided),
        "set_default_state disables GL_CULL_FACE"
    );
    assert_eq!(
        tracker.active_texture_unit(),
        0,
        "set_default_state must leave unit 0 active"
    );
    assert!(
        tracker.gl().calls().contains(&GlCall::DepthFunc(GL_LEQUAL)),
        "set_default_state must set GL_LEQUAL depth func"
    );
    assert!(
        tracker
            .gl()
            .calls()
            .contains(&GlCall::Enable(GL_SCISSOR_TEST)),
        "set_default_state must enable GL_SCISSOR_TEST"
    );

    let pixels = tracker.read_pixels_rgba(0, 0, 2, 1);
    assert_eq!(
        pixels, expected_pixels,
        "read_pixels_rgba should return framebuffer bytes from GlApi"
    );
    assert_eq!(
        tracker.gl().calls().last(),
        Some(&GlCall::ReadPixelsRgba {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        }),
        "read_pixels_rgba must record exact rectangle coordinates"
    );
}

#[test]
fn system_gl_safe_guards_reject_invalid_inputs_without_gl_context() {
    let mut tracker = GlStateTracker::new(SystemGl::new());
    let gl = tracker.gl_mut();

    gl.tex_image_2d_rgba(-1, 4, 4, &[0_u8; 64]);
    gl.tex_image_2d_rgba(0, 0, 4, &[]);
    gl.tex_image_2d_rgba(0, 4, -2, &[0_u8; 64]);
    gl.tex_image_2d_rgba(0, 4, 4, &[0_u8; 16]);

    let tri = sample_triangle();
    gl.draw_arrays_stage(&tri.xyz, &tri.uv0, None, &tri.colors, &[]);
    gl.draw_arrays_stage(&[], &tri.uv0, None, &tri.colors, &[0]);
    gl.draw_arrays_stage(
        &tri.xyz,
        &tri.uv0,
        Some(&tri.uv1[..2]),
        &tri.colors,
        &[0, 1, 2],
    );
    gl.draw_arrays_stage(&tri.xyz, &tri.uv0, None, &tri.colors, &[0, 1, 99]);

    assert!(
        gl.read_pixels_rgba(0, 0, 0, 4).is_empty(),
        "zero-width read_pixels_rgba must return empty Vec safely"
    );
    assert!(
        gl.read_pixels_rgba(0, 0, -4, 4).is_empty(),
        "negative-width read_pixels_rgba must return empty Vec safely"
    );
    assert!(
        gl.read_pixels_rgba(0, 0, i32::MAX, i32::MAX).is_empty(),
        "overflowing read_pixels_rgba dimensions must return empty Vec safely"
    );
}

#[test]
fn system_gl_driver_info_constants_and_no_context_fallback() {
    assert_eq!(GL_VENDOR, 0x1f00, "GL_VENDOR enum matches OpenGL spec");
    assert_eq!(GL_RENDERER, 0x1f01, "GL_RENDERER enum matches OpenGL spec");
    assert_eq!(GL_VERSION, 0x1f02, "GL_VERSION enum matches OpenGL spec");
    assert_eq!(
        GL_EXTENSIONS, 0x1f03,
        "GL_EXTENSIONS enum matches OpenGL spec"
    );
    assert_eq!(
        GL_MAX_TEXTURE_SIZE, 0x0d33,
        "GL_MAX_TEXTURE_SIZE enum matches OpenGL spec"
    );
    assert_eq!(
        GL_MAX_TEXTURE_UNITS, 0x84e2,
        "GL_MAX_TEXTURE_UNITS enum matches OpenGL spec"
    );

    // Without a current GL context, glGetString returns NULL and glGetIntegerv leaves 0.
    let info = SystemGl::new().query_driver_info();
    assert_eq!(info.vendor, "", "vendor is empty without GL context");
    assert_eq!(info.renderer, "", "renderer is empty without GL context");
    assert_eq!(info.version, "", "version is empty without GL context");
    assert_eq!(
        info.extensions, "",
        "extensions is empty without GL context"
    );
    assert!(
        info.max_texture_size >= 0,
        "max_texture_size is clamped non-negative"
    );
    assert!(
        info.max_texture_units >= 0,
        "max_texture_units is clamped non-negative"
    );
}

static LAST_ACTIVE_UNIT: AtomicU32 = AtomicU32::new(0);
static LAST_CLIENT_ACTIVE_UNIT: AtomicU32 = AtomicU32::new(0);
static LAST_ARB_ACTIVE_UNIT: AtomicU32 = AtomicU32::new(0);
static LAST_ARB_CLIENT_ACTIVE_UNIT: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn stub_active_texture(unit: u32) {
    LAST_ACTIVE_UNIT.store(unit, Ordering::SeqCst);
}

unsafe extern "system" fn stub_client_active_texture(unit: u32) {
    LAST_CLIENT_ACTIVE_UNIT.store(unit, Ordering::SeqCst);
}

unsafe extern "system" fn stub_active_texture_arb(unit: u32) {
    LAST_ARB_ACTIVE_UNIT.store(unit, Ordering::SeqCst);
}

unsafe extern "system" fn stub_client_active_texture_arb(unit: u32) {
    LAST_ARB_CLIENT_ACTIVE_UNIT.store(unit, Ordering::SeqCst);
}

fn gl_fn_to_void_ptr(func: unsafe extern "system" fn(u32)) -> *mut c_void {
    #[expect(
        clippy::as_conversions,
        reason = "converting extern fn pointer to opaque *mut c_void mirrors SDL_GL_GetProcAddress"
    )]
    {
        func as *mut c_void
    }
}

fn cstr_from_loader_arg(name: *const c_char) -> &'static str {
    if name.is_null() {
        return "";
    }
    // SAFETY: `GlExtensionProcs::probe` only passes valid static NUL-terminated ASCII C strings.
    unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("")
}

#[test]
fn gl_proc_loader_resolves_primary_gl13_symbols_and_dispatches() {
    fn primary_loader(name: *const c_char) -> *mut c_void {
        match cstr_from_loader_arg(name) {
            "glActiveTexture" => gl_fn_to_void_ptr(stub_active_texture),
            "glClientActiveTexture" => gl_fn_to_void_ptr(stub_client_active_texture),
            _ => std::ptr::null_mut(),
        }
    }

    let procs = GlExtensionProcs::probe(primary_loader);
    assert!(
        procs.has_multitexture(),
        "primary OpenGL 1.3 loader must resolve both multitexture entry points"
    );
    assert_eq!(
        procs.active_texture_symbol(),
        Some("glActiveTexture"),
        "primary loader must prefer core glActiveTexture"
    );
    assert_eq!(
        procs.client_active_texture_symbol(),
        Some("glClientActiveTexture"),
        "primary loader must prefer core glClientActiveTexture"
    );

    LAST_ACTIVE_UNIT.store(0, Ordering::SeqCst);
    LAST_CLIENT_ACTIVE_UNIT.store(0, Ordering::SeqCst);
    // SAFETY: `procs` holds pointers to `stub_active_texture` and `stub_client_active_texture`.
    let called_active = unsafe { procs.call_active_texture(1) };
    // SAFETY: `procs` holds pointers to `stub_active_texture` and `stub_client_active_texture`.
    let called_client = unsafe { procs.call_client_active_texture(0) };
    assert!(called_active, "call_active_texture must invoke loaded proc");
    assert!(
        called_client,
        "call_client_active_texture must invoke loaded proc"
    );
    assert_eq!(
        LAST_ACTIVE_UNIT.load(Ordering::SeqCst),
        GL_TEXTURE1,
        "unit 1 must map to GL_TEXTURE1"
    );
    assert_eq!(
        LAST_CLIENT_ACTIVE_UNIT.load(Ordering::SeqCst),
        GL_TEXTURE0,
        "unit 0 must map to GL_TEXTURE0"
    );
}

#[test]
fn gl_proc_loader_falls_back_to_arb_multitexture_symbols() {
    fn arb_only_loader(name: *const c_char) -> *mut c_void {
        match cstr_from_loader_arg(name) {
            "glActiveTextureARB" => gl_fn_to_void_ptr(stub_active_texture_arb),
            "glClientActiveTextureARB" => gl_fn_to_void_ptr(stub_client_active_texture_arb),
            _ => std::ptr::null_mut(),
        }
    }

    let procs = GlExtensionProcs::probe(arb_only_loader);
    assert!(
        procs.has_multitexture(),
        "ARB fallback loader must resolve both multitexture entry points"
    );
    assert_eq!(
        procs.active_texture_symbol(),
        Some("glActiveTextureARB"),
        "missing glActiveTexture must fall back to glActiveTextureARB"
    );
    assert_eq!(
        procs.client_active_texture_symbol(),
        Some("glClientActiveTextureARB"),
        "missing glClientActiveTexture must fall back to glClientActiveTextureARB"
    );

    LAST_ARB_ACTIVE_UNIT.store(0, Ordering::SeqCst);
    LAST_ARB_CLIENT_ACTIVE_UNIT.store(0, Ordering::SeqCst);
    // SAFETY: `procs` holds pointers to the ARB stub functions with `extern "system"` ABI.
    let called_active = unsafe { procs.call_active_texture(GL_TEXTURE1) };
    // SAFETY: `procs` holds pointers to the ARB stub functions with `extern "system"` ABI.
    let called_client = unsafe { procs.call_client_active_texture(1) };
    assert!(called_active, "ARB active texture proc must be invoked");
    assert!(
        called_client,
        "ARB client active texture proc must be invoked"
    );
    assert_eq!(
        LAST_ARB_ACTIVE_UNIT.load(Ordering::SeqCst),
        GL_TEXTURE1,
        "ARB active texture stub must receive GL_TEXTURE1"
    );
    assert_eq!(
        LAST_ARB_CLIENT_ACTIVE_UNIT.load(Ordering::SeqCst),
        GL_TEXTURE1,
        "ARB client active texture stub must receive GL_TEXTURE1"
    );
}

#[test]
fn gl_proc_loader_rejects_null_and_windows_wgl_error_sentinels() {
    fn sentinel_loader(name: *const c_char) -> *mut c_void {
        match cstr_from_loader_arg(name) {
            "glActiveTexture" => std::ptr::without_provenance_mut::<c_void>(1),
            "glActiveTextureARB" => std::ptr::without_provenance_mut::<c_void>(usize::MAX),
            "glClientActiveTexture" => std::ptr::without_provenance_mut::<c_void>(2),
            "glClientActiveTextureARB" => std::ptr::without_provenance_mut::<c_void>(3),
            _ => std::ptr::null_mut(),
        }
    }

    for sentinel in [0_usize, 1, 2, 3, usize::MAX] {
        let ptr = std::ptr::without_provenance_mut::<c_void>(sentinel);
        assert!(
            !is_valid_gl_proc_ptr(ptr),
            "sentinel address {sentinel:#x} must be rejected as an invalid GL proc pointer"
        );
    }
    assert!(
        is_valid_gl_proc_ptr(gl_fn_to_void_ptr(stub_active_texture)),
        "real function pointer must be accepted as a valid GL proc pointer"
    );

    let procs = GlExtensionProcs::probe(sentinel_loader);
    assert!(
        !procs.has_active_texture(),
        "Windows wglGetProcAddress sentinels must not be treated as valid glActiveTexture"
    );
    assert!(
        !procs.has_client_active_texture(),
        "Windows wglGetProcAddress sentinels must not be treated as valid glClientActiveTexture"
    );
    assert!(
        !procs.has_multitexture(),
        "sentinel-only loader must report no multitexture support"
    );
    // SAFETY: `procs` has no loaded pointers; call cleanly no-ops and returns false.
    let called_active = unsafe { procs.call_active_texture(0) };
    assert!(
        !called_active,
        "missing active_texture proc must safely return false"
    );
    // SAFETY: `procs` has no loaded pointers; call cleanly no-ops and returns false.
    let called_client = unsafe { procs.call_client_active_texture(0) };
    assert!(
        !called_client,
        "missing client_active_texture proc must safely return false"
    );
}

#[test]
fn gl_proc_loader_handles_partial_and_missing_extensions_cleanly() {
    fn null_loader(_name: *const c_char) -> *mut c_void {
        std::ptr::null_mut()
    }
    fn partial_loader(name: *const c_char) -> *mut c_void {
        match cstr_from_loader_arg(name) {
            "glActiveTexture" => gl_fn_to_void_ptr(stub_active_texture),
            _ => std::ptr::null_mut(),
        }
    }

    let empty = GlExtensionProcs::probe(null_loader);
    assert!(
        !empty.has_active_texture() && !empty.has_client_active_texture(),
        "null loader must resolve neither multitexture proc"
    );
    assert!(
        !empty.has_multitexture(),
        "null loader must report multitexture unavailable"
    );

    let partial = GlExtensionProcs::probe(partial_loader);
    assert!(
        partial.has_active_texture(),
        "partial loader must resolve glActiveTexture"
    );
    assert!(
        !partial.has_client_active_texture(),
        "partial loader must report missing glClientActiveTexture"
    );
    assert!(
        !partial.has_multitexture(),
        "partial multitexture resolution must report has_multitexture() == false"
    );
}
