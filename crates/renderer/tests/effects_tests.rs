//! Headless integration tests for shadow passes, `videoMap` dynamic textures,
//! fullscreen fade overlays, hardware gamma ramps, and screenshot capture
//! (`crates/renderer/src/effects.rs`).

use ioq3_qcommon::q_math::{cross_product, dot_product, vector_length, vector_subtract};
use ioq3_renderer::effects::{
    DEFAULT_PROJECTION_SHADOW_COLOR, EntityPerspective, GL_STENCIL_TEST, GammaTable,
    HardwareGammaSupport, MAX_GAMMA, MAX_VIDEO_MAP_SLOTS, MIN_GAMMA,
    PROJECTION_SHADOW_POLYGON_OFFSET, PROJECTION_SHADOW_STATE_BITS, ProjectionShadowPass,
    STENCIL_FINISH_COLOR, STENCIL_FINISH_STATE_BITS, STENCIL_SHADOW_EXTRUDE_DISTANCE,
    STENCIL_VOLUME_COLOR, STENCIL_VOLUME_STATE_BITS, ScreenFadeBlend, ScreenFadeEffect, ShadowMode,
    StencilOp, StencilShadowPass, TGA_HEADER_LEN, VideoMapBank, VideoMapTexture, VideoMapUpdate,
    capture_screenshot_tga, encode_tga_rgb24,
};
use ioq3_renderer::gl_state::{
    DepthWrite, GL_BACK, GL_BLEND, GL_CLAMP_TO_EDGE, GL_CLIP_PLANE0, GL_CULL_FACE, GL_DEPTH_TEST,
    GL_DST_COLOR, GL_FRONT, GL_LINEAR, GL_ONE, GL_ONE_MINUS_SRC_ALPHA, GL_POLYGON_OFFSET_FILL,
    GL_SRC_ALPHA, GL_STENCIL_BUFFER_BIT, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER,
    GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T, GL_ZERO, GlCall, GlStateTracker, MockGl,
    PolygonOffsetMode,
};
use ioq3_renderer::image_proc::RgbaImageData;
use ioq3_renderer::shader::{CullType, ShaderSort};
use ioq3_renderer::tess::ShaderCommands;
use ioq3_renderer::types::{GlConfig, RF_DEPTHHACK, RF_NOSHADOW, RF_SHADOW_PLANE, RefEntity};

const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

/// Closed 2-manifold unit cube `[0, 1]^3` with outward-facing CCW triangles.
fn closed_unit_cube() -> ([[f32; 3]; 8], [usize; 36]) {
    let verts = [
        [0.0, 0.0, 0.0], // 0: bottom-front-left
        [1.0, 0.0, 0.0], // 1: bottom-front-right
        [1.0, 1.0, 0.0], // 2: bottom-back-right
        [0.0, 1.0, 0.0], // 3: bottom-back-left
        [0.0, 0.0, 1.0], // 4: top-front-left
        [1.0, 0.0, 1.0], // 5: top-front-right
        [1.0, 1.0, 1.0], // 6: top-back-right
        [0.0, 1.0, 1.0], // 7: top-back-left
    ];
    let indices = [
        4, 5, 6, 4, 6, 7, // +Z top
        0, 2, 1, 0, 3, 2, // -Z bottom
        0, 1, 5, 0, 5, 4, // -Y front
        3, 7, 6, 3, 6, 2, // +Y back
        0, 4, 7, 0, 7, 3, // -X left
        1, 2, 6, 1, 6, 5, // +X right
    ];
    (verts, indices)
}

fn solid_rgba(width: u32, height: u32, pixel: [u8; 4]) -> RgbaImageData {
    let count = usize::try_from(width)
        .unwrap_or(0)
        .saturating_mul(usize::try_from(height).unwrap_or(0));
    let mut rgba = Vec::with_capacity(count.saturating_mul(4));
    for _ in 0..count {
        rgba.extend_from_slice(&pixel);
    }
    RgbaImageData {
        width,
        height,
        rgba,
    }
}

fn triangle_area(v0: [f32; 3], v1: [f32; 3], v2: [f32; 3]) -> f32 {
    let edge1 = vector_subtract(&v1, &v0);
    let edge2 = vector_subtract(&v2, &v0);
    let normal = cross_product(&edge1, &edge2);
    0.5 * vector_length(&normal)
}

#[test]
fn shadow_mode_cvar_mapping_and_stencil_clear_bits() {
    let cases = [
        (0, ShadowMode::None, false, 0),
        (1, ShadowMode::None, false, 0),
        (2, ShadowMode::StencilVolume, true, GL_STENCIL_BUFFER_BIT),
        (3, ShadowMode::Projection, false, 0),
        (-1, ShadowMode::None, false, 0),
        (99, ShadowMode::None, false, 0),
    ];
    for (cvar_val, expected_mode, needs_stencil, clear_bits) in cases {
        let mode = ShadowMode::from_r_shadows(cvar_val);
        assert_eq!(
            mode, expected_mode,
            "r_shadows={cvar_val} mapped to unexpected ShadowMode"
        );
        assert_eq!(
            mode.needs_stencil_buffer(),
            needs_stencil,
            "needs_stencil_buffer mismatch for r_shadows={cvar_val}"
        );
        assert_eq!(
            mode.clear_buffer_bits(),
            clear_bits,
            "clear_buffer_bits mismatch for r_shadows={cvar_val}"
        );
    }
    assert!(
        ShadowMode::StencilDarken.needs_stencil_buffer(),
        "StencilDarken must require a stencil buffer"
    );
    assert_eq!(
        ShadowMode::StencilDarken.clear_buffer_bits(),
        GL_STENCIL_BUFFER_BIT,
        "StencilDarken must request GL_STENCIL_BUFFER_BIT clear"
    );
}

#[test]
fn shadow_mode_entity_eligibility_matches_tr_mesh() {
    let world_ent = RefEntity::default();
    let no_shadow_ent = RefEntity {
        renderfx: RF_NOSHADOW,
        ..RefEntity::default()
    };
    let depth_hack_ent = RefEntity {
        renderfx: RF_DEPTHHACK,
        ..RefEntity::default()
    };
    let proj_ent = RefEntity {
        renderfx: RF_SHADOW_PLANE,
        ..RefEntity::default()
    };

    assert!(
        ShadowMode::StencilVolume.should_cast_entity_shadow(
            &world_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::World,
        ),
        "opaque world entity should cast stencil shadow"
    );
    assert!(
        !ShadowMode::StencilVolume.should_cast_entity_shadow(
            &world_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::Personal,
        ),
        "personal model must not cast stencil shadow"
    );
    assert!(
        !ShadowMode::StencilVolume.should_cast_entity_shadow(
            &no_shadow_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::World,
        ),
        "RF_NOSHADOW entity must not cast stencil shadow"
    );
    assert!(
        !ShadowMode::StencilVolume.should_cast_entity_shadow(
            &depth_hack_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::World,
        ),
        "RF_DEPTHHACK entity must not cast stencil shadow"
    );
    assert!(
        !ShadowMode::StencilVolume.should_cast_entity_shadow(
            &world_ent,
            1,
            ShaderSort::Opaque,
            EntityPerspective::World,
        ),
        "fogged entity must not cast stencil shadow"
    );
    assert!(
        !ShadowMode::StencilVolume.should_cast_entity_shadow(
            &world_ent,
            0,
            ShaderSort::Blend0,
            EntityPerspective::World,
        ),
        "non-opaque surface must not cast stencil shadow"
    );
    assert!(
        ShadowMode::Projection.should_cast_entity_shadow(
            &proj_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::Personal,
        ),
        "projection shadow works for personal models with RF_SHADOW_PLANE"
    );
    assert!(
        !ShadowMode::Projection.should_cast_entity_shadow(
            &world_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::World,
        ),
        "projection shadow requires RF_SHADOW_PLANE"
    );
    assert!(
        !ShadowMode::None.should_cast_entity_shadow(
            &proj_ent,
            0,
            ShaderSort::Opaque,
            EntityPerspective::World,
        ),
        "ShadowMode::None must never cast shadows"
    );
}

#[test]
fn stencil_shadow_volume_extrusion_closed_unit_cube_overhead() {
    let (verts, indices) = closed_unit_cube();
    let overhead = StencilShadowPass::build(&verts, &indices, [0.0, 0.0, 1.0]);

    assert_eq!(
        overhead.silhouette_edges.len(),
        4,
        "overhead light on unit cube must produce exactly 4 silhouette edges"
    );
    assert_eq!(overhead.quad_count(), 4, "quad_count must equal edge count");
    assert!(
        overhead.is_closed_silhouette(),
        "overhead unit cube silhouette must form a closed loop"
    );
    assert_eq!(
        overhead.front_pass.xyz.len(),
        16,
        "4 extruded quads should produce 16 vertices"
    );
    assert_eq!(
        overhead.front_pass.indices.len(),
        24,
        "4 extruded quads should produce 24 indices (8 triangles)"
    );
    assert_eq!(
        overhead.front_pass.triangle_count(),
        8,
        "front pass should have 8 triangles"
    );
    assert_eq!(
        overhead.back_pass.xyz, overhead.front_pass.xyz,
        "back pass must share identical extruded silhouette vertices"
    );
    assert_eq!(
        overhead.front_pass.cull,
        CullType::BackSided,
        "front volume pass uses CullType::BackSided"
    );
    assert_eq!(
        overhead.back_pass.cull,
        CullType::FrontSided,
        "back volume pass uses CullType::FrontSided"
    );
    assert_eq!(
        overhead.front_stencil_op(),
        StencilOp::Increment,
        "front volume pass increments stencil"
    );
    assert_eq!(
        overhead.back_stencil_op(),
        StencilOp::Decrement,
        "back volume pass decrements stencil"
    );
    assert_eq!(
        overhead.front_pass.state_bits, STENCIL_VOLUME_STATE_BITS,
        "stencil volume state bits must match RB_ShadowTessEnd"
    );

    for (quad_idx, quad) in overhead
        .front_pass
        .xyz
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let [v0, v1, v2, v3] = *quad;
        let dist0 = vector_length(&vector_subtract(&v1, &v0));
        let dist1 = vector_length(&vector_subtract(&v3, &v2));
        assert!(
            approx_eq(dist0, STENCIL_SHADOW_EXTRUDE_DISTANCE, 1e-4),
            "quad {quad_idx} first edge extrusion distance was {dist0}, expected 512.0"
        );
        assert!(
            approx_eq(dist1, STENCIL_SHADOW_EXTRUDE_DISTANCE, 1e-4),
            "quad {quad_idx} second edge extrusion distance was {dist1}, expected 512.0"
        );
        assert!(
            approx_eq(v1[2], 1.0 - STENCIL_SHADOW_EXTRUDE_DISTANCE, 1e-4)
                && approx_eq(v3[2], 1.0 - STENCIL_SHADOW_EXTRUDE_DISTANCE, 1e-4),
            "overhead extruded vertices should land at z=-511.0, got {} and {}",
            v1[2],
            v3[2]
        );
    }
}

#[test]
fn stencil_shadow_volume_quads_are_non_degenerate_with_consistent_winding() {
    let (verts, indices) = closed_unit_cube();
    let overhead = StencilShadowPass::build(&verts, &indices, [0.0, 0.0, 1.0]);

    for (quad_idx, tri_pair) in overhead
        .front_pass
        .indices
        .as_chunks::<6>()
        .0
        .iter()
        .enumerate()
    {
        let t0_v0 = overhead.front_pass.xyz[usize::try_from(tri_pair[0]).expect("idx fits")];
        let t0_v1 = overhead.front_pass.xyz[usize::try_from(tri_pair[1]).expect("idx fits")];
        let t0_v2 = overhead.front_pass.xyz[usize::try_from(tri_pair[2]).expect("idx fits")];
        let t1_v0 = overhead.front_pass.xyz[usize::try_from(tri_pair[3]).expect("idx fits")];
        let t1_v1 = overhead.front_pass.xyz[usize::try_from(tri_pair[4]).expect("idx fits")];
        let t1_v2 = overhead.front_pass.xyz[usize::try_from(tri_pair[5]).expect("idx fits")];

        let area0 = triangle_area(t0_v0, t0_v1, t0_v2);
        let area1 = triangle_area(t1_v0, t1_v1, t1_v2);
        assert!(
            approx_eq(area0, 256.0, 1e-3) && approx_eq(area1, 256.0, 1e-3),
            "quad {quad_idx} triangle areas ({area0}, {area1}) must both be 256.0"
        );

        let n0 = cross_product(
            &vector_subtract(&t0_v1, &t0_v0),
            &vector_subtract(&t0_v2, &t0_v0),
        );
        let n1 = cross_product(
            &vector_subtract(&t1_v1, &t1_v0),
            &vector_subtract(&t1_v2, &t1_v0),
        );
        assert!(
            dot_product(&n0, &n1) > 0.0,
            "quad {quad_idx} two triangles must share matching outward winding"
        );
    }
}

#[test]
fn stencil_shadow_volume_diagonal_cube_and_invalid_lights() {
    let (verts, indices) = closed_unit_cube();

    // Non-unit diagonal light [1, 1, 1] illuminates 3 faces (+X, +Y, +Z) -> 6-edge hexagon.
    let diagonal = StencilShadowPass::build(&verts, &indices, [1.0, 1.0, 1.0]);
    assert_eq!(
        diagonal.silhouette_edges.len(),
        6,
        "diagonal light on unit cube must produce a 6-edge closed silhouette"
    );
    assert!(
        diagonal.is_closed_silhouette(),
        "diagonal unit cube silhouette must be a closed loop"
    );
    assert!(
        approx_eq(vector_length(&diagonal.light_dir), 1.0, 1e-5),
        "StencilShadowPass must normalize input light_dir"
    );
    for (quad_idx, quad) in diagonal
        .front_pass
        .xyz
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let [v0, v1, v2, v3] = *quad;
        let dist0 = vector_length(&vector_subtract(&v1, &v0));
        let dist1 = vector_length(&vector_subtract(&v3, &v2));
        assert!(
            approx_eq(dist0, STENCIL_SHADOW_EXTRUDE_DISTANCE, 1e-3)
                && approx_eq(dist1, STENCIL_SHADOW_EXTRUDE_DISTANCE, 1e-3),
            "diagonal quad {quad_idx} distances ({dist0}, {dist1}) must be 512.0"
        );
        let area0 = triangle_area(v0, v1, v2);
        let area1 = triangle_area(v2, v1, v3);
        assert!(
            area0 > 200.0 && area1 > 200.0,
            "diagonal quad {quad_idx} must be non-degenerate (areas: {area0}, {area1})"
        );
    }

    let u32_indices: Vec<u32> = indices
        .iter()
        .map(|&idx| u32::try_from(idx).expect("cube index fits u32"))
        .collect();
    assert_eq!(
        StencilShadowPass::build_u32(&verts, &u32_indices, [1.0, 1.0, 1.0]),
        diagonal,
        "build_u32 must match build identically"
    );
    assert!(
        StencilShadowPass::build(&verts, &indices, [0.0, 0.0, 0.0]).is_empty(),
        "zero light direction must produce an empty stencil pass"
    );
    assert!(
        StencilShadowPass::build(&verts, &indices, [f32::NAN, 0.0, 1.0]).is_empty(),
        "non-finite light direction must produce an empty stencil pass"
    );
}

#[test]
fn stencil_shadow_volume_execute_records_two_pass_gl_calls() {
    let (verts, indices) = closed_unit_cube();
    let pass = StencilShadowPass::build(&verts, &indices, [0.0, 0.0, 1.0]);
    let mut tracker = GlStateTracker::new(MockGl::new());
    let white_tex = 7_u32;

    assert!(
        !pass.execute(&mut tracker, white_tex, 3),
        "stencil_bits < 4 must skip RB_ShadowTessEnd"
    );
    assert!(
        tracker.gl().calls().is_empty(),
        "skipped RB_ShadowTessEnd must emit zero GL calls"
    );

    assert!(
        pass.execute(&mut tracker, white_tex, 8),
        "stencil_bits == 8 must execute volume passes"
    );
    let volume_calls = tracker.gl_mut().take_calls();
    assert_eq!(
        volume_calls.first(),
        Some(&GlCall::Enable(GL_STENCIL_TEST)),
        "volume execution must enable GL_STENCIL_TEST first"
    );
    assert_eq!(
        volume_calls.last(),
        Some(&GlCall::Disable(GL_STENCIL_TEST)),
        "volume execution must disable GL_STENCIL_TEST when done"
    );
    assert!(
        volume_calls.contains(&GlCall::BlendFunc {
            src: GL_ONE,
            dst: GL_ZERO,
        }),
        "volume pass must set GLS_SRCBLEND_ONE | GLS_DSTBLEND_ZERO"
    );
    assert!(
        volume_calls.contains(&GlCall::DepthMask(DepthWrite::Disabled)),
        "volume pass must disable depth writes"
    );
    assert!(
        volume_calls.contains(&GlCall::Enable(GL_DEPTH_TEST)),
        "volume pass must enable depth test"
    );
    assert!(
        volume_calls.contains(&GlCall::BindTexture2d(white_tex)),
        "volume pass must bind white texture"
    );

    let cull_sequence: Vec<u32> = volume_calls
        .iter()
        .filter_map(|call| match *call {
            GlCall::CullFace(mode) => Some(mode),
            _ => None,
        })
        .collect();
    assert_eq!(
        cull_sequence,
        vec![GL_BACK, GL_FRONT],
        "RB_ShadowTessEnd must cull GL_BACK on front pass then GL_FRONT on back pass"
    );

    let draw_calls: Vec<_> = volume_calls
        .iter()
        .filter_map(|call| match call {
            GlCall::DrawArraysStage {
                xyz,
                colors,
                indices,
                ..
            } => Some((xyz.len(), colors.first().copied(), indices.len())),
            _ => None,
        })
        .collect();
    assert_eq!(
        draw_calls,
        vec![
            (16, Some(STENCIL_VOLUME_COLOR), 24),
            (16, Some(STENCIL_VOLUME_COLOR), 24),
        ],
        "two stencil volume passes must each submit 16 vertices and 24 indices"
    );
}

#[test]
fn stencil_shadow_finish_darkens_fullscreen_quad_on_mock_gl() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let white_tex = 9_u32;

    assert!(
        !StencilShadowPass::execute_finish(&mut tracker, white_tex, ShadowMode::StencilVolume, 3),
        "stencil_bits < 4 must skip RB_ShadowFinish"
    );
    assert!(
        !StencilShadowPass::execute_finish(&mut tracker, white_tex, ShadowMode::Projection, 8),
        "non-stencil ShadowMode must skip RB_ShadowFinish"
    );
    assert!(
        tracker.gl().calls().is_empty(),
        "skipped RB_ShadowFinish must emit zero GL calls"
    );

    // Simulate arriving from RB_ShadowTessEnd (depth writes disabled) so RB_ShadowFinish
    // must re-enable GLS_DEPTHMASK_TRUE.
    tracker.set_gl_state(STENCIL_VOLUME_STATE_BITS);
    tracker.gl_mut().clear_calls();

    assert!(
        StencilShadowPass::execute_finish(&mut tracker, white_tex, ShadowMode::StencilDarken, 8),
        "StencilDarken finish pass must execute with 8 stencil bits"
    );
    assert_eq!(
        tracker.current_state_bits(),
        STENCIL_FINISH_STATE_BITS,
        "tracker state bits after RB_ShadowFinish must equal STENCIL_FINISH_STATE_BITS"
    );
    let finish_calls = tracker.gl_mut().take_calls();
    assert_eq!(
        finish_calls.first(),
        Some(&GlCall::Enable(GL_STENCIL_TEST)),
        "RB_ShadowFinish must enable GL_STENCIL_TEST"
    );
    assert!(
        finish_calls.contains(&GlCall::Disable(GL_CLIP_PLANE0)),
        "RB_ShadowFinish must disable GL_CLIP_PLANE0"
    );
    assert!(
        finish_calls.contains(&GlCall::LoadIdentity),
        "RB_ShadowFinish must reset modelview with LoadIdentity"
    );
    assert!(
        finish_calls.contains(&GlCall::Disable(GL_CULL_FACE)),
        "RB_ShadowFinish must set CullType::TwoSided"
    );
    assert!(
        finish_calls.contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ZERO,
        }),
        "RB_ShadowFinish must darken with GL_DST_COLOR / GL_ZERO"
    );
    assert!(
        finish_calls.contains(&GlCall::DepthMask(DepthWrite::Enabled)),
        "RB_ShadowFinish sets GLS_DEPTHMASK_TRUE"
    );
    assert!(
        finish_calls.contains(&GlCall::Color4f([0.6, 0.6, 0.6, 1.0])),
        "RB_ShadowFinish sets darkening color (0.6, 0.6, 0.6, 1.0)"
    );
    assert!(
        finish_calls.contains(&GlCall::Color4f([1.0, 1.0, 1.0, 1.0])),
        "RB_ShadowFinish restores white color before exit"
    );
    assert_eq!(
        finish_calls.last(),
        Some(&GlCall::Disable(GL_STENCIL_TEST)),
        "RB_ShadowFinish must disable GL_STENCIL_TEST at end"
    );

    let finish_quad = StencilShadowPass::finish_quad();
    assert_eq!(
        finish_quad.state_bits, STENCIL_FINISH_STATE_BITS,
        "finish quad state bits mismatch"
    );
    assert_eq!(
        finish_quad.colors,
        vec![STENCIL_FINISH_COLOR; 4],
        "finish quad vertex colors mismatch"
    );
}

#[test]
fn projection_shadow_flattens_onto_shadow_plane_along_tilted_light() {
    let local_verts = [[0.0_f32, 0.0, 10.0], [4.0, 0.0, 10.0], [2.0, 6.0, 26.0]];
    let indices = [0_u32, 1, 2];

    // Tilted light [0.4, 0.2, 0.8] -> d = 0.8 >= 0.5, light = [0.5, 0.25, 1.0].
    let shadow_plane = -12.0_f32;
    let pass = ProjectionShadowPass::build(
        &local_verts,
        &indices,
        [0.4, 0.2, 0.8],
        IDENTITY_AXIS,
        [0.0, 0.0, 0.0],
        shadow_plane,
    );
    assert_eq!(
        pass.triangle_count(),
        1,
        "single triangle must project to 1 triangle"
    );
    assert_eq!(
        pass.geometry.state_bits, PROJECTION_SHADOW_STATE_BITS,
        "projection shadow must use GLS_SRCBLEND_DST_COLOR | GLS_DSTBLEND_ZERO"
    );
    assert_eq!(
        pass.geometry.colors,
        vec![DEFAULT_PROJECTION_SHADOW_COLOR; 3],
        "projection shadow must populate darkening vertex colors"
    );

    let expected = [
        [-11.0_f32, -5.5, -12.0],
        [-7.0, -5.5, -12.0],
        [-17.0, -3.5, -12.0],
    ];
    for (idx, (actual, exp)) in pass.geometry.xyz.iter().zip(expected.iter()).enumerate() {
        for comp in 0..3 {
            assert!(
                approx_eq(actual[comp], exp[comp], 1e-4),
                "projected vertex {idx} component {comp}: got {}, expected {}",
                actual[comp],
                exp[comp]
            );
        }
    }

    // Raised & rotated entity (30 deg pitch around Y) projecting onto z = 4.0.
    let (sin_a, cos_a) = 30.0_f32.to_radians().sin_cos();
    let rotated_axis = [[cos_a, 0.0, -sin_a], [0.0, 1.0, 0.0], [sin_a, 0.0, cos_a]];
    let entity_origin = [10.0_f32, -5.0, 32.0];
    let raised_plane = 4.0_f32;
    let rotated_pass = ProjectionShadowPass::build(
        &local_verts,
        &indices,
        [0.3, -0.2, 0.9],
        rotated_axis,
        entity_origin,
        raised_plane,
    );
    for (idx, vert) in rotated_pass.geometry.xyz.iter().enumerate() {
        let world_z = entity_origin[2]
            + vert[0] * rotated_axis[0][2]
            + vert[1] * rotated_axis[1][2]
            + vert[2] * rotated_axis[2][2];
        assert!(
            approx_eq(world_z, raised_plane, 1e-4),
            "rotated vertex {idx} world Z was {world_z}, expected shadow_plane {raised_plane}"
        );
    }

    // Shallow tilted light (d = 0.1 < 0.5) clamps to d = 0.5 and still lands on plane.
    let shallow_pass = ProjectionShadowPass::build(
        &[[0.0, 0.0, 10.0], [2.0, 0.0, 10.0], [0.0, 2.0, 10.0]],
        &indices,
        [0.8, 0.0, 0.1],
        IDENTITY_AXIS,
        [0.0, 0.0, 0.0],
        2.0,
    );
    for (idx, vert) in shallow_pass.geometry.xyz.iter().enumerate() {
        assert!(
            approx_eq(vert[2], 2.0, 1e-4),
            "shallow-light vertex {idx} z was {}, expected 2.0",
            vert[2]
        );
    }
    assert!(
        approx_eq(shallow_pass.geometry.xyz[0][0], -12.8, 1e-4),
        "clamped shallow light x projection mismatch: got {}",
        shallow_pass.geometry.xyz[0][0]
    );
}

#[test]
fn projection_shadow_from_tess_executes_darkening_pass_on_mock_gl() {
    let mut tess = ShaderCommands::new();
    tess.xyz
        .extend_from_slice(&[[0.0, 0.0, 10.0], [4.0, 0.0, 10.0], [2.0, 6.0, 26.0]]);
    tess.indices.extend_from_slice(&[0_u32, 1, 2]);
    let custom_color = [96_u8, 96, 96, 255];

    let pass = ProjectionShadowPass::from_tess(
        &tess,
        [0.4, 0.2, 0.8],
        IDENTITY_AXIS,
        [0.0, 0.0, 0.0],
        -12.0,
    )
    .with_color(custom_color);

    let mut tracker = GlStateTracker::new(MockGl::new());
    let white_tex = 11_u32;
    assert!(
        pass.execute(&mut tracker, white_tex),
        "ProjectionShadowPass::execute should draw non-empty geometry"
    );
    let calls = tracker.gl().calls();
    assert_eq!(
        calls.first(),
        Some(&GlCall::Enable(GL_POLYGON_OFFSET_FILL)),
        "projection shadow must enable polygon offset before draw"
    );
    assert_eq!(
        calls.last(),
        Some(&GlCall::Disable(GL_POLYGON_OFFSET_FILL)),
        "projection shadow must disable polygon offset after draw"
    );
    if let PolygonOffsetMode::Enabled { factor, units } = PROJECTION_SHADOW_POLYGON_OFFSET {
        assert!(
            calls.contains(&GlCall::PolygonOffset { factor, units }),
            "projection shadow must configure polygon offset (-1, -2)"
        );
    }
    assert!(
        calls.contains(&GlCall::Enable(GL_BLEND)),
        "projection shadow must enable GL_BLEND"
    );
    assert!(
        calls.contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ZERO,
        }),
        "projection shadow must darken via GL_DST_COLOR / GL_ZERO"
    );
    assert!(
        calls.contains(&GlCall::DepthMask(DepthWrite::Disabled)),
        "projection shadow must disable depth writes"
    );
    assert!(
        calls.contains(&GlCall::BindTexture2d(white_tex)),
        "projection shadow must bind white texture"
    );
    assert!(
        calls.iter().any(|call| matches!(
            call,
            GlCall::DrawArraysStage { colors, indices, .. }
                if colors.as_slice() == [custom_color; 3] && indices.as_slice() == [0, 1, 2]
        )),
        "projection shadow must submit darkened vertex colors and indices"
    );
}

#[test]
fn video_map_texture_uploads_replaces_and_gates_ticks_on_mock_gl() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let mut video = VideoMapTexture::new("video/idlogo.roq");

    assert_eq!(video.name(), "video/idlogo.roq", "videoMap name mismatch");
    assert_eq!(video.dimensions(), (0, 0), "initial dimensions must be 0x0");
    assert_eq!(video.tex_id(), 0, "initial tex_id must be 0");
    assert!(!video.is_uploaded(), "initial slot must not be uploaded");
    assert!(
        !video.bind(&mut tracker, 0),
        "binding an un-uploaded VideoMapTexture must return false"
    );
    assert_eq!(video.tick_for_time_ms(33), 0, "33ms at 30fps -> tick 0");
    assert_eq!(video.tick_for_time_ms(34), 1, "34ms at 30fps -> tick 1");
    assert_eq!(
        video.tick_for_time_ms(1000),
        30,
        "1000ms at 30fps -> tick 30"
    );

    // Frame 0 upload (4x2 solid red).
    let frame0 = solid_rgba(4, 2, [255, 0, 0, 255]);
    assert_eq!(
        video.update_for_tick(&mut tracker, 0, &frame0),
        VideoMapUpdate::Uploaded(1),
        "first frame upload should allocate tex_id 1"
    );
    assert_eq!(video.dimensions(), (4, 2), "dimensions after frame 0");
    assert_eq!(video.tex_id(), 1, "tex_id after frame 0");
    assert_eq!(video.uploaded_frames(), 1, "uploaded_frames after frame 0");

    let first_calls = tracker.gl_mut().take_calls();
    assert!(
        first_calls.contains(&GlCall::GenTexture(1)),
        "frame 0 must generate texture 1"
    );
    assert_eq!(
        first_calls
            .iter()
            .filter(|call| matches!(call, GlCall::TexImage2dRgba { .. }))
            .count(),
        1,
        "NoMipmap upload must issue exactly one TexImage2dRgba level"
    );
    let linear = i32::try_from(GL_LINEAR).expect("GL_LINEAR fits i32");
    let clamp = i32::try_from(GL_CLAMP_TO_EDGE).expect("GL_CLAMP_TO_EDGE fits i32");
    assert!(
        first_calls.contains(&GlCall::TexParameterI {
            pname: GL_TEXTURE_MIN_FILTER,
            param: linear,
        }) && first_calls.contains(&GlCall::TexParameterI {
            pname: GL_TEXTURE_MAG_FILTER,
            param: linear,
        }),
        "videoMap filter must be GL_LINEAR"
    );
    assert!(
        first_calls.contains(&GlCall::TexParameterI {
            pname: GL_TEXTURE_WRAP_S,
            param: clamp,
        }) && first_calls.contains(&GlCall::TexParameterI {
            pname: GL_TEXTURE_WRAP_T,
            param: clamp,
        }),
        "videoMap wrap mode must be GL_CLAMP_TO_EDGE"
    );

    // Same tick (0) must reuse cached texture without touching GL.
    let frame1 = solid_rgba(8, 4, [0, 255, 0, 255]);
    assert_eq!(
        video.update_for_tick(&mut tracker, 0, &frame1),
        VideoMapUpdate::Cached(1),
        "non-advancing tick must reuse cached texture"
    );
    assert!(
        tracker.gl().calls().is_empty(),
        "cached tick update must emit zero GL calls"
    );

    // Advancing to tick 1 replaces frame and deletes superseded tex 1.
    let update = video.update_rgba_for_tick(&mut tracker, 1, 8, 4, &frame1.rgba);
    assert_eq!(
        update,
        VideoMapUpdate::Uploaded(2),
        "tick 1 must upload replacement texture 2"
    );
    assert_eq!(update.tex_id(), Some(2), "update.tex_id() mismatch");
    assert_eq!(video.dimensions(), (8, 4), "dimensions updated to 8x4");
    assert_eq!(video.uploaded_frames(), 2, "uploaded_frames updated to 2");

    let replace_calls = tracker.gl_mut().take_calls();
    assert!(
        replace_calls.contains(&GlCall::TexImage2dRgba {
            level: 0,
            width: 8,
            height: 4,
            rgba: frame1.rgba,
        }),
        "frame replacement must upload exact 8x4 green RGBA payload"
    );
    assert!(
        replace_calls.contains(&GlCall::DeleteTexture(1)),
        "frame replacement must delete superseded texture 1"
    );
}

#[test]
fn video_map_invalid_frame_release_and_bank_capacity() {
    let mut tracker = GlStateTracker::new(MockGl::new());
    let mut video = VideoMapTexture::with_fps("video/intro.roq", 0);
    assert_eq!(video.fps(), 30, "zero fps must fall back to 30 fps");

    let frame = solid_rgba(4, 4, [12, 34, 56, 255]);
    assert_eq!(
        video.update_for_tick(&mut tracker, 1, &frame),
        VideoMapUpdate::Uploaded(1),
        "initial upload should succeed"
    );
    tracker.gl_mut().clear_calls();

    // Invalid frame must leave the existing texture intact.
    assert_eq!(
        video.update_rgba_for_tick(&mut tracker, 2, 4, 4, &[0_u8; 10]),
        VideoMapUpdate::InvalidFrame,
        "truncated RGBA slice must return InvalidFrame"
    );
    assert_eq!(video.tex_id(), 1, "invalid frame must preserve tex_id");
    assert_eq!(
        video.dimensions(),
        (4, 4),
        "invalid frame must preserve dimensions"
    );
    assert!(
        tracker.gl().calls().is_empty(),
        "invalid frame must not touch GL"
    );

    // Bind and release.
    assert!(video.bind(&mut tracker, 0), "uploaded videoMap must bind");
    assert_eq!(
        tracker.bound_textures()[0],
        1,
        "unit 0 should have texture 1 bound"
    );
    tracker.gl_mut().clear_calls();
    video.release(&mut tracker);
    assert_eq!(
        tracker.gl().calls(),
        &[GlCall::DeleteTexture(1)],
        "release must delete texture 1"
    );
    assert_eq!(video.tex_id(), 0, "release resets tex_id");
    assert_eq!(video.last_tick(), None, "release resets last_tick");

    // VideoMapBank registration, case-insensitive deduplication, 32-slot cap, and release_all.
    let mut bank = VideoMapBank::new();
    let s0 = bank
        .register("video/RoQ_Intro.roq", 30)
        .expect("slot 0 available");
    let s0_dup = bank
        .register("VIDEO/roq_intro.ROQ", 60)
        .expect("case-insensitive lookup reuses slot 0");
    assert_eq!(s0, s0_dup, "bank must deduplicate names case-insensitively");
    for slot in 1..MAX_VIDEO_MAP_SLOTS {
        assert_eq!(
            bank.register(format!("video/clip_{slot}.roq"), 30),
            Some(slot),
            "slot {slot} should register cleanly"
        );
    }
    assert_eq!(
        bank.register("video/overflow.roq", 30),
        None,
        "bank must enforce MAX_VIDEO_MAP_SLOTS (32) limit"
    );
    let slot0_tex = bank
        .get_mut(0)
        .expect("slot 0 exists")
        .upload_frame(&mut tracker, &frame)
        .expect("slot 0 upload succeeds");
    tracker.gl_mut().clear_calls();
    bank.release_all(&mut tracker);
    assert!(
        tracker
            .gl()
            .calls()
            .contains(&GlCall::DeleteTexture(slot0_tex)),
        "release_all must free uploaded slot textures"
    );
}

#[test]
fn gamma_table_identity_monotonicity_and_overbright_shifts() {
    let identity = GammaTable::new(1.0, 0);
    assert!(
        identity.is_identity(),
        "gamma=1.0, overbright=0 must be exact identity LUT"
    );
    assert!(
        identity.is_monotonic(),
        "identity GammaTable must be monotonic"
    );
    assert!(
        approx_eq(identity.identity_light, 1.0, 1e-6),
        "overbright 0 identity_light must be 1.0"
    );
    assert_eq!(
        identity.identity_light_byte, 255,
        "overbright 0 identity_light_byte must be 255"
    );
    let (r16, g16, b16) = identity.ramp_u16();
    for val in 0..=u8::MAX {
        let idx = usize::from(val);
        assert_eq!(identity.red[idx], val, "identity red[{idx}] mismatch");
        assert_eq!(identity.green[idx], val, "identity green[{idx}] mismatch");
        assert_eq!(identity.blue[idx], val, "identity blue[{idx}] mismatch");
        let expected_u16 = (u16::from(val) << 8) | u16::from(val);
        assert_eq!(r16[idx], expected_u16, "u16 red ramp[{idx}] mismatch");
        assert_eq!(g16[idx], expected_u16, "u16 green ramp[{idx}] mismatch");
        assert_eq!(b16[idx], expected_u16, "u16 blue ramp[{idx}] mismatch");
    }

    for gamma in [0.1_f32, 0.5, 0.75, 1.0, 1.4, 2.2, 3.0, 9.0, f32::NAN] {
        for overbright in [0_u8, 1, 2, 5] {
            let table = GammaTable::new(gamma, overbright);
            assert!(
                table.is_monotonic(),
                "GammaTable(gamma={gamma}, overbright={overbright}) must be monotonic"
            );
            assert_eq!(
                table.red[0], 0,
                "black (0) must map to 0 (gamma={gamma}, overbright={overbright})"
            );
            assert_eq!(
                table.red[255], 255,
                "white (255) must map to 255 (gamma={gamma}, overbright={overbright})"
            );
            assert!(
                (MIN_GAMMA..=MAX_GAMMA).contains(&table.gamma),
                "effective gamma {} must be clamped to [0.5, 3.0]",
                table.gamma
            );
            assert!(
                table.overbright_bits <= 2,
                "effective overbright_bits {} must be <= 2",
                table.overbright_bits
            );
        }
    }

    assert!(
        GammaTable::new(2.0, 0).red[128] > 128,
        "gamma 2.0 must brighten midtone 128"
    );
    assert!(
        GammaTable::new(0.5, 0).red[128] < 128,
        "gamma 0.5 must darken midtone 128"
    );

    let ob1 = GammaTable::new(1.0, 1);
    assert_eq!(ob1.red[64], 128, "overbright=1 shifts 64 -> 128");
    assert_eq!(ob1.red[128], 255, "overbright=1 clamps 128 << 1 -> 255");
    assert!(
        approx_eq(ob1.identity_light, 0.5, 1e-6),
        "overbright=1 identity_light must be 0.5"
    );
    assert_eq!(
        ob1.identity_light_byte, 127,
        "overbright=1 identity_light_byte must be 127"
    );

    let ob2 = GammaTable::new(1.0, 2);
    assert_eq!(ob2.red[32], 128, "overbright=2 shifts 32 -> 128");
    assert_eq!(ob2.red[64], 255, "overbright=2 clamps 64 << 2 -> 255");
    assert!(
        approx_eq(ob2.identity_light, 0.25, 1e-6),
        "overbright=2 identity_light must be 0.25"
    );
    assert_eq!(
        ob2.identity_light_byte, 63,
        "overbright=2 identity_light_byte must be 63"
    );
}

#[test]
fn gamma_table_gl_config_policy_and_tga_screenshot_capture() {
    let windowed = GlConfig {
        is_fullscreen: false,
        color_bits: 32,
        ..GlConfig::default()
    };
    assert_eq!(
        GammaTable::from_gl_config(&windowed, 1.0, 2, 1.0, HardwareGammaSupport::Supported)
            .overbright_bits,
        0,
        "windowed mode must force overbright_bits = 0"
    );
    let fullscreen_16 = GlConfig {
        is_fullscreen: true,
        color_bits: 16,
        ..GlConfig::default()
    };
    assert_eq!(
        GammaTable::from_gl_config(&fullscreen_16, 1.0, 2, 1.0, HardwareGammaSupport::Supported)
            .overbright_bits,
        1,
        "16-bit fullscreen must cap overbright_bits at 1"
    );
    let fullscreen_32 = GlConfig {
        is_fullscreen: true,
        color_bits: 32,
        ..GlConfig::default()
    };
    assert_eq!(
        GammaTable::from_gl_config(&fullscreen_32, 1.0, 4, 1.0, HardwareGammaSupport::Supported)
            .overbright_bits,
        2,
        "32-bit fullscreen must cap overbright_bits at 2"
    );
    assert_eq!(
        GammaTable::from_gl_config(
            &fullscreen_32,
            1.0,
            2,
            1.0,
            HardwareGammaSupport::Unsupported,
        )
        .overbright_bits,
        0,
        "unsupported hardware gamma must force overbright_bits = 0"
    );

    let ob1 = GammaTable::new(1.0, 1);
    let mut img = RgbaImageData::new(2, 1, vec![32, 64, 128, 77, 10, 20, 30, 123])
        .expect("valid 2x1 RGBA buffer");
    ob1.apply_image(&mut img);
    assert_eq!(
        img.rgba,
        vec![64, 128, 255, 77, 20, 40, 60, 123],
        "apply_image must shift RGB while preserving alpha"
    );

    let mut mock = MockGl::new();
    mock.set_read_pixels_response(vec![32, 64, 96, 255, 10, 20, 30, 128]);
    let mut tracker = GlStateTracker::new(mock);
    let tga = capture_screenshot_tga(&mut tracker, 0, 0, 2, 1, Some(&ob1))
        .expect("2x1 TGA capture succeeds");
    assert_eq!(
        tga.len(),
        TGA_HEADER_LEN + 2 * 3,
        "TGA output length must equal 18-byte header + 24-bit BGR pixels"
    );
    assert_eq!(tga[2], 2, "TGA image type byte must be 2");
    assert_eq!(
        u16::from_le_bytes([tga[12], tga[13]]),
        2,
        "TGA width mismatch"
    );
    assert_eq!(
        u16::from_le_bytes([tga[14], tga[15]]),
        1,
        "TGA height mismatch"
    );
    assert_eq!(tga[16], 24, "TGA bpp must be 24");
    assert_eq!(
        &tga[TGA_HEADER_LEN..],
        &[192, 128, 64, 60, 40, 20],
        "TGA pixel payload must be gamma-corrected BGR"
    );
    assert!(
        encode_tga_rgb24(&RgbaImageData {
            width: 0,
            height: 4,
            rgba: Vec::new(),
        })
        .is_none(),
        "zero-width image must fail TGA encoding cleanly"
    );
}

#[test]
fn screen_fade_effect_interpolates_blends_and_draws_on_mock_gl() {
    let fade = ScreenFadeEffect::fade_out([0.0, 0.0, 0.0], 1000, 500);
    assert!(
        approx_eq(fade.alpha_at(900), 0.0, 1e-6),
        "before start_time_ms alpha must stay at start_alpha"
    );
    assert!(
        !fade.is_active(1000),
        "fade_out at start_time_ms should be inactive"
    );
    assert!(
        approx_eq(fade.alpha_at(1250), 0.5, 1e-5),
        "midpoint alpha must be 0.5"
    );
    assert!(fade.is_active(1250), "midpoint fade_out must be active");
    assert!(!fade.is_finished(1250), "midpoint must not be finished");
    assert!(
        approx_eq(fade.alpha_at(1500), 1.0, 1e-6),
        "end_time alpha must reach 1.0"
    );
    assert!(fade.is_finished(1500), "end_time must be finished");

    let fade_in = ScreenFadeEffect::fade_in([1.0, 0.0, 0.0], 200, 400);
    assert!(
        approx_eq(fade_in.alpha_at(400), 0.5, 1e-5),
        "fade_in midpoint must be 0.5"
    );

    let mut tracker = GlStateTracker::new(MockGl::new());
    let white_tex = 3_u32;
    assert!(
        !fade.draw(&mut tracker, white_tex, 640, 480, 1000),
        "inactive fade must return false"
    );
    assert!(
        tracker.gl().calls().is_empty(),
        "inactive fade must not emit GL calls"
    );

    assert!(
        fade.draw(&mut tracker, white_tex, 640, 480, 1250),
        "active fade_out must draw fullscreen quad"
    );
    let alpha_calls = tracker.gl_mut().take_calls();
    assert!(
        alpha_calls.contains(&GlCall::BlendFunc {
            src: GL_SRC_ALPHA,
            dst: GL_ONE_MINUS_SRC_ALPHA,
        }),
        "Alpha fade must use SRC_ALPHA / ONE_MINUS_SRC_ALPHA"
    );
    assert!(
        alpha_calls.iter().any(|call| matches!(
            call,
            GlCall::DrawArraysStage { xyz, colors, indices, .. }
                if xyz.as_slice() == [
                    [0.0, 0.0, 0.0],
                    [640.0, 0.0, 0.0],
                    [640.0, 480.0, 0.0],
                    [0.0, 480.0, 0.0],
                ]
                    && colors[0] == [0, 0, 0, 127]
                    && indices.as_slice() == [3, 0, 2, 2, 0, 1]
        )),
        "Alpha fade must draw a 640x480 quad with half-opacity black"
    );

    let flash = ScreenFadeEffect::constant([1.0, 0.8, 0.2], 0.5, ScreenFadeBlend::Additive);
    assert!(
        flash.draw(&mut tracker, white_tex, 320, 240, 0),
        "additive flash must draw"
    );
    assert!(
        tracker.gl_mut().take_calls().contains(&GlCall::BlendFunc {
            src: GL_SRC_ALPHA,
            dst: GL_ONE,
        }),
        "Additive fade must use SRC_ALPHA / ONE"
    );

    let mult = ScreenFadeEffect::new([0.2, 0.4, 0.6], 0.0, 1.0, 0, 100, ScreenFadeBlend::Multiply);
    assert_eq!(
        mult.effective_rgba_at(0),
        [1.0, 1.0, 1.0, 1.0],
        "Multiply blend at alpha 0 must evaluate to white identity"
    );
    let mid_mult = mult.effective_rgba_at(50);
    assert!(
        approx_eq(mid_mult[0], 0.6, 1e-5)
            && approx_eq(mid_mult[1], 0.7, 1e-5)
            && approx_eq(mid_mult[2], 0.8, 1e-5)
            && approx_eq(mid_mult[3], 1.0, 1e-5),
        "Multiply blend at alpha 0.5 mismatch: {mid_mult:?}"
    );
    assert!(
        mult.draw(&mut tracker, white_tex, 320, 240, 50),
        "active Multiply fade must draw"
    );
    assert!(
        tracker.gl_mut().take_calls().contains(&GlCall::BlendFunc {
            src: GL_DST_COLOR,
            dst: GL_ZERO,
        }),
        "Multiply fade must use DST_COLOR / ZERO"
    );
}
