//! Integration tests for frustum culling, transforms, portals, shadows, and fonts.

use std::f32::consts::FRAC_1_SQRT_2;

use ioq3_renderer::font::{FontError, FontInfo, GLYPHS_PER_FONT};
use ioq3_renderer::frustum::{
    CullResult, Orientationr, ViewParms, cull_local_box, cull_local_point_and_radius, mirror_point,
    mirror_vector, mirror_view_by_surface, rotate_for_entity, rotate_for_viewer, setup_frustum,
    setup_projection, transform_model_to_clip,
};
use ioq3_renderer::shadows::{ShadowEdge, build_shadow_volume_edges, projection_shadow_deform};

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn default_view_at_origin() -> ViewParms {
    ViewParms {
        or: Orientationr {
            origin: [0.0, 0.0, 0.0],
            axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            view_origin: [0.0, 0.0, 0.0],
            model_matrix: [0.0; 16],
        },
        fov_x: 90.0,
        fov_y: 90.0,
        z_far: 1000.0,
        ..Default::default()
    }
}

#[test]
fn setup_frustum_90_deg_normals_and_signbits() {
    let mut view = default_view_at_origin();
    setup_frustum(&mut view);

    let expected = [
        [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
        [FRAC_1_SQRT_2, -FRAC_1_SQRT_2, 0.0],
        [FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2],
        [FRAC_1_SQRT_2, 0.0, -FRAC_1_SQRT_2],
    ];
    let expected_signbits = [0_u8, 2_u8, 0_u8, 4_u8];

    for (i, plane) in view.frustum.iter().enumerate() {
        for c in 0..3 {
            assert!(
                approx_eq(plane.normal[c], expected[i][c], 1e-5),
                "plane {i} component {c}: got {}, expected {}",
                plane.normal[c],
                expected[i][c]
            );
        }
        assert!(approx_eq(plane.dist, 0.0, 1e-6), "plane {i} dist");
        assert_eq!(plane.signbits, expected_signbits[i], "plane {i} signbits");
    }
}

#[test]
fn cull_local_box_in_clip_out() {
    let mut view = default_view_at_origin();
    setup_frustum(&mut view);

    // Well inside 90-deg frustum at x in [50, 60], y,z in [-5, 5].
    let inside = [[50.0, -5.0, -5.0], [60.0, 5.0, 5.0]];
    assert_eq!(cull_local_box(&view, inside), CullResult::In);

    // Straddling the right/left planes at x in [10, 20], y in [-20, 20].
    let clipped = [[10.0, -20.0, -2.0], [20.0, 20.0, 2.0]];
    assert_eq!(cull_local_box(&view, clipped), CullResult::Clip);

    // Completely behind the camera (x < 0).
    let behind = [[-20.0, -2.0, -2.0], [-10.0, 2.0, 2.0]];
    assert_eq!(cull_local_box(&view, behind), CullResult::Out);

    // Completely outside to the side (y > x).
    let side = [[10.0, 30.0, -2.0], [20.0, 40.0, 2.0]];
    assert_eq!(cull_local_box(&view, side), CullResult::Out);
}

#[test]
fn cull_local_point_and_radius_cases() {
    let mut view = default_view_at_origin();
    view.or.origin = [100.0, 0.0, 0.0];
    setup_frustum(&mut view);

    // Local point [50, 0, 0] -> world [150, 0, 0], 50 units in front of camera.
    // Distance to 45-deg plane is 50 * sqrt(2)/2 = 35.35.
    assert_eq!(
        cull_local_point_and_radius(&view, [50.0, 0.0, 0.0], 10.0),
        CullResult::In
    );
    assert_eq!(
        cull_local_point_and_radius(&view, [50.0, 0.0, 0.0], 40.0),
        CullResult::Clip
    );
    assert_eq!(
        cull_local_point_and_radius(&view, [-20.0, 0.0, 0.0], 5.0),
        CullResult::Out
    );
}

#[test]
fn setup_projection_and_transform_to_clip() {
    let mut view = default_view_at_origin();
    view.or.origin = [10.0, 0.0, 0.0];
    view.z_far = 100.0;
    rotate_for_viewer(&mut view);
    setup_projection(&mut view, 4.0);

    // For 90 deg FOV, 1 / tan(45 deg) == 1.0.
    assert!(approx_eq(view.projection_matrix[0], 1.0, 1e-5));
    assert!(approx_eq(view.projection_matrix[5], 1.0, 1e-5));
    assert!(approx_eq(view.projection_matrix[11], -1.0, 1e-6));
    assert!(approx_eq(view.projection_matrix[15], 0.0, 1e-6));

    // A point at x = 14 (4 units in front of camera at x=10) should be at z_eye = -4
    // and NDC z = -1.0.
    let (eye_near, clip_near) = transform_model_to_clip(
        [14.0, 0.0, 0.0],
        &view.world.model_matrix,
        &view.projection_matrix,
    );
    assert!(approx_eq(eye_near[2], -4.0, 1e-5));
    assert!(approx_eq(clip_near[2] / clip_near[3], -1.0, 1e-5));

    // A point at x = 110 (100 units = z_far in front of camera) should have NDC z = +1.0.
    let (eye_far, clip_far) = transform_model_to_clip(
        [110.0, 0.0, 0.0],
        &view.world.model_matrix,
        &view.projection_matrix,
    );
    assert!(approx_eq(eye_far[2], -100.0, 1e-4));
    assert!(approx_eq(clip_far[2] / clip_far[3], 1.0, 1e-5));
}

#[test]
fn rotate_for_entity_transforms_view_origin_and_matrix() {
    let mut view = default_view_at_origin();
    view.or.origin = [100.0, 20.0, 0.0];
    rotate_for_viewer(&mut view);

    // Entity at [50, 10, 0] with scaled axes (2x).
    let ent_or = rotate_for_entity(
        [50.0, 10.0, 0.0],
        [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]],
        &view,
    );

    // delta = [50, 10, 0]; dot with axis (2x) * inv_len (0.5) => [50, 10, 0].
    assert!(approx_eq(ent_or.view_origin[0], 50.0, 1e-5));
    assert!(approx_eq(ent_or.view_origin[1], 10.0, 1e-5));
    assert!(approx_eq(ent_or.view_origin[2], 0.0, 1e-5));
    assert!(approx_eq(ent_or.model_matrix[15], 1.0, 1e-6));
}

#[test]
fn mirror_point_vector_and_view_by_surface() {
    // Mirror plane at x = 100 facing -X (right-handed); camera flips X axis (left-handed).
    let surface = Orientationr {
        origin: [100.0, 0.0, 0.0],
        axis: [[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]],
        ..Default::default()
    };
    let mirror_cam = Orientationr {
        origin: [100.0, 0.0, 0.0],
        axis: [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]],
        ..Default::default()
    };

    // Viewer at x = 80 (20 units in front of mirror) -> mirrored at x = 120.
    let mirrored_pt = mirror_point([80.0, 5.0, 3.0], &surface, &mirror_cam);
    assert_eq!(mirrored_pt, [120.0, 5.0, 3.0]);

    let mirrored_dir = mirror_vector([1.0, 0.0, 0.0], &surface, &mirror_cam);
    assert_eq!(mirrored_dir, [-1.0, 0.0, 0.0]);

    let mut view = default_view_at_origin();
    view.or.origin = [80.0, 0.0, 0.0];

    let mirror_view =
        mirror_view_by_surface(&view, &surface, &mirror_cam).expect("first mirror succeeds");
    assert!(mirror_view.is_portal);
    assert!(mirror_view.is_mirror);
    assert_eq!(mirror_view.or.origin, [120.0, 0.0, 0.0]);
    assert_eq!(mirror_view.or.axis[0], [-1.0, 0.0, 0.0]);

    // Recursive portal/mirror must be rejected.
    assert!(mirror_view_by_surface(&mirror_view, &surface, &mirror_cam).is_none());

    // Right-handed portal camera sets is_mirror = false.
    let portal_cam = Orientationr {
        origin: [500.0, 0.0, 0.0],
        axis: [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]],
        ..Default::default()
    };
    let portal_view =
        mirror_view_by_surface(&view, &surface, &portal_cam).expect("portal succeeds");
    assert!(portal_view.is_portal);
    assert!(!portal_view.is_mirror);
    assert_eq!(portal_view.pvs_origin, [500.0, 0.0, 0.0]);
}

#[test]
fn projection_shadow_deform_flattens_and_clamps_shallow_light() {
    let mut verts = [[0.0_f32, 0.0, 10.0], [4.0, 2.0, 20.0]];
    let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    // Straight-down light: projects straight onto shadow_plane = 0.0.
    projection_shadow_deform(&mut verts, [0.0, 0.0, 1.0], axis, [0.0, 0.0, 0.0], 0.0);
    assert!(approx_eq(verts[0][2], 0.0, 1e-5));
    assert!(approx_eq(verts[1][2], 0.0, 1e-5));
    assert!(approx_eq(verts[1][0], 4.0, 1e-5));

    // Shallow light (d = 0.1 < 0.5) should be clamped to d = 0.5 so z still lands on plane.
    let mut shallow = [[0.0_f32, 0.0, 10.0]];
    projection_shadow_deform(&mut shallow, [1.0, 0.0, 0.1], axis, [0.0, 0.0, 2.0], 2.0);
    assert!(approx_eq(shallow[0][2], 0.0, 1e-5));
    // light_dir.z becomes 0.5, light.x = 1.0 / 0.5 = 2.0, h = 10.0 => x = -20.0.
    assert!(approx_eq(shallow[0][0], -20.0, 1e-5));
}

#[test]
fn build_shadow_volume_edges_quad_and_backfacing() {
    // Make sure ShadowEdge struct is usable and fields match.
    let edge = ShadowEdge {
        i0: 0,
        i1: 1,
        facing: [true, false],
    };
    assert_eq!(edge.i0, 0);

    // Quad in XY plane (CCW when viewed from +Z):
    // 3 -- 2
    // |  / |
    // 0 -- 1
    let verts = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let indices = [0, 1, 2, 0, 2, 3];

    // Light from +Z: both triangles face the light, shared edge (0,2)/(2,0) is cancelled.
    let sil = build_shadow_volume_edges(&verts, &indices, [0.0, 0.0, 1.0]);
    assert_eq!(sil.len(), 4);
    assert!(sil.contains(&(0, 1)));
    assert!(sil.contains(&(1, 2)));
    assert!(sil.contains(&(2, 3)));
    assert!(sil.contains(&(3, 0)));
    assert!(!sil.contains(&(0, 2)));
    assert!(!sil.contains(&(2, 0)));

    // Light from -Z: neither triangle faces the light -> 0 silhouette edges.
    let sil_back = build_shadow_volume_edges(&verts, &indices, [0.0, 0.0, -1.0]);
    assert_eq!(sil_back, Vec::<(usize, usize)>::new());
}

fn build_synthetic_font_dat() -> Vec<u8> {
    let mut buf = Vec::with_capacity(20548);
    for idx in 0..GLYPHS_PER_FONT {
        let x_skip = if idx == usize::from(b'A') {
            12_i32
        } else if idx == usize::from(b' ') {
            6_i32
        } else {
            8_i32
        };
        buf.extend_from_slice(&16_i32.to_le_bytes()); // height
        buf.extend_from_slice(&14_i32.to_le_bytes()); // top
        buf.extend_from_slice(&(-2_i32).to_le_bytes()); // bottom
        buf.extend_from_slice(&12_i32.to_le_bytes()); // pitch
        buf.extend_from_slice(&x_skip.to_le_bytes()); // xSkip
        buf.extend_from_slice(&12_i32.to_le_bytes()); // imageWidth
        buf.extend_from_slice(&16_i32.to_le_bytes()); // imageHeight
        buf.extend_from_slice(&0.25_f32.to_le_bytes()); // s
        buf.extend_from_slice(&0.5_f32.to_le_bytes()); // t
        buf.extend_from_slice(&0.75_f32.to_le_bytes()); // s2
        buf.extend_from_slice(&1.0_f32.to_le_bytes()); // t2
        buf.extend_from_slice(&0_i32.to_le_bytes()); // glyph handle

        let mut shader_name = [0_u8; 32];
        let s = b"fonts/fontImage_0_16.tga";
        shader_name[..s.len()].copy_from_slice(s);
        buf.extend_from_slice(&shader_name);
    }

    buf.extend_from_slice(&0.5_f32.to_le_bytes()); // glyphScale
    let mut font_name = [0_u8; 64];
    let n = b"fonts/fontImage_16.dat";
    font_name[..n.len()].copy_from_slice(n);
    buf.extend_from_slice(&font_name);
    buf
}

#[test]
fn font_from_dat_bytes_and_measure_width() {
    let bad = vec![0_u8; 100];
    assert_eq!(
        FontInfo::from_dat_bytes(&bad),
        Err(FontError::InvalidSize {
            expected: 20548,
            actual: 100
        })
    );

    let dat = build_synthetic_font_dat();
    let font = FontInfo::from_dat_bytes(&dat).expect("valid synthetic font .dat");
    assert_eq!(font.glyphs.len(), GLYPHS_PER_FONT);
    assert!(approx_eq(font.glyph_scale, 0.5, 1e-6));
    assert_eq!(font.name, "fonts/fontImage_16.dat");
    assert_eq!(font.glyphs[usize::from(b'A')].x_skip, 12);
    assert_eq!(
        font.glyphs[usize::from(b'A')].glyph_shader_name,
        "fonts/fontImage_0_16.tga"
    );

    // "A B" => x_skip = 12 + 6 + 8 = 26; scale=2.0 * glyph_scale=0.5 => 26.0.
    assert!(approx_eq(font.measure_text_width("A B", 2.0), 26.0, 1e-5));
    // Color escapes (^1, ^7) must be skipped.
    assert!(approx_eq(
        font.measure_text_width("^1A ^7B", 2.0),
        26.0,
        1e-5
    ));
    assert!(approx_eq(font.measure_text_width("", 1.0), 0.0, 1e-6));
}
