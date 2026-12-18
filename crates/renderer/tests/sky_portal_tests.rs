//! Integration tests for mirror/portal reflection math, projection matrices,
//! entity coordinate transforms, and local bounding cullers (`crates/renderer/src/sky_portal.rs`).

use std::f32::consts::{FRAC_1_SQRT_2, PI};

use ioq3_qcommon::q_math::{AXIS_DEFAULT, cross_product, dot_product, vector_length};
use ioq3_renderer::frustum::{CullResult, Orientationr};
use ioq3_renderer::gl_state::WindingMode;
use ioq3_renderer::sky_portal::{
    IDENTITY_MATRIX, OrientationR, PortalParity, PortalPlane, PortalSurfaceKind, S_FLIP_MATRIX,
    build_mirror_orientations, build_remote_portal_orientations, classify_portal_surface,
    compute_portal_view, cull_local_box, cull_local_point_and_radius, local_normal_to_world,
    local_point_to_world, mirror_point, mirror_vector, my_gl_mult_matrix, plane_from_triangle,
    rotate_for_entity, rotate_for_viewer, setup_frustum_planes, setup_projection_matrix,
    transform_model_to_clip, world_point_to_local, world_to_local,
};
use ioq3_renderer::types::Orientation;

fn assert_approx_eq(actual: f32, expected: f32, eps: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= eps,
        "{label}: got {actual}, expected {expected} (diff {}, eps {eps})",
        (actual - expected).abs()
    );
}

fn assert_vec3_eq(actual: [f32; 3], expected: [f32; 3], eps: f32, label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "{label}[{i}]: got {}, expected {} (actual={actual:?}, expected={expected:?})",
            actual[i],
            expected[i]
        );
    }
}

fn assert_vec4_eq(actual: [f32; 4], expected: [f32; 4], eps: f32, label: &str) {
    for i in 0..4 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "{label}[{i}]: got {}, expected {} (actual={actual:?}, expected={expected:?})",
            actual[i],
            expected[i]
        );
    }
}

fn axis_from_yaw_pitch_deg(yaw_deg: f32, pitch_deg: f32) -> [[f32; 3]; 3] {
    let yaw = yaw_deg * PI / 180.0;
    let pitch = pitch_deg * PI / 180.0;
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();

    let forward = [cp * cy, cp * sy, -sp];
    let left = [-sy, cy, 0.0];
    let up = cross_product(&forward, &left);
    [forward, left, up]
}

#[test]
fn mirror_point_and_vector_involution_across_yz_xy_and_oblique_planes() {
    let planes = [
        PortalPlane::new([-1.0, 0.0, 0.0], -100.0),
        PortalPlane::new([0.0, 0.0, 1.0], 50.0),
        PortalPlane::new([FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0], 25.0),
    ];
    let sample_points = [
        [37.5, -18.25, 91.0],
        [-12.0, 44.0, -5.5],
        [100.0, 0.0, 50.0],
    ];
    let sample_vectors = [[1.0, 0.0, 0.0], [0.3, -0.7, 0.65], [-2.5, 4.0, 1.25]];

    for plane in &planes {
        let (surface, camera) = build_mirror_orientations(plane);

        // Point on the mirror plane is a fixed point of mirror_point.
        let on_plane = [
            plane.normal[0] * plane.dist,
            plane.normal[1] * plane.dist,
            plane.normal[2] * plane.dist,
        ];
        let mirrored_on_plane = mirror_point(on_plane, &surface, &camera);
        assert_vec3_eq(
            mirrored_on_plane,
            on_plane,
            1e-4,
            "mirror_point fixed point on plane",
        );

        // Plane normal is negated; tangent vectors are preserved.
        let mirrored_normal = mirror_vector(plane.normal, &surface, &camera);
        assert_vec3_eq(
            mirrored_normal,
            [-plane.normal[0], -plane.normal[1], -plane.normal[2]],
            1e-5,
            "mirror_vector negates plane normal",
        );
        let mirrored_tangent = mirror_vector(surface.axis[1], &surface, &camera);
        assert_vec3_eq(
            mirrored_tangent,
            surface.axis[1],
            1e-5,
            "mirror_vector preserves plane tangent",
        );

        // Involution: mirroring twice recovers original point and vector.
        for &pt in &sample_points {
            let once = mirror_point(pt, &surface, &camera);
            let twice = mirror_point(once, &surface, &camera);
            assert_vec3_eq(twice, pt, 1e-4, "mirror_point involution");
        }
        for &vec in &sample_vectors {
            let once = mirror_vector(vec, &surface, &camera);
            let twice = mirror_vector(once, &surface, &camera);
            assert_vec3_eq(twice, vec, 1e-5, "mirror_vector involution");
        }
    }
}

#[test]
fn mirror_point_and_vector_remote_portal_inverse_round_trip() {
    let surface_plane = PortalPlane::new([-1.0, 0.0, 0.0], -100.0);
    let cam_axis = axis_from_yaw_pitch_deg(125.0, -15.0);
    let (surface, camera) = build_remote_portal_orientations(
        &surface_plane,
        [100.0, 20.0, 10.0],
        [450.0, -300.0, 75.0],
        cam_axis,
        35.0,
    );

    let pt = [40.0, -15.0, 62.0];
    let mapped = mirror_point(pt, &surface, &camera);
    let back = mirror_point(mapped, &camera, &surface);
    assert_vec3_eq(back, pt, 1e-3, "remote portal point round-trip");

    let dir = [0.6, -0.8, 0.2];
    let mapped_dir = mirror_vector(dir, &surface, &camera);
    let back_dir = mirror_vector(mapped_dir, &camera, &surface);
    assert_vec3_eq(back_dir, dir, 1e-4, "remote portal vector round-trip");
}

#[test]
fn plane_from_triangle_matches_q3_clockwise_winding_and_rejects_degenerate() {
    // YZ plane at x = 100 facing -X in Q3 clockwise order: (v2 - v0) x (v1 - v0) = (-1, 0, 0).
    let Some(yz_plane) =
        plane_from_triangle([100.0, 0.0, 0.0], [100.0, 10.0, 0.0], [100.0, 0.0, 10.0])
    else {
        panic!("valid YZ triangle should yield a plane");
    };
    assert_vec3_eq(yz_plane.normal, [-1.0, 0.0, 0.0], 1e-6, "YZ plane normal");
    assert_approx_eq(yz_plane.dist, -100.0, 1e-5, "YZ plane dist");

    // XY floor plane at z = 50 facing +Z.
    let Some(xy_plane) =
        plane_from_triangle([0.0, 0.0, 50.0], [0.0, 10.0, 50.0], [10.0, 0.0, 50.0])
    else {
        panic!("valid XY triangle should yield a plane");
    };
    assert_vec3_eq(xy_plane.normal, [0.0, 0.0, 1.0], 1e-6, "XY plane normal");
    assert_approx_eq(xy_plane.dist, 50.0, 1e-5, "XY plane dist");

    // Degenerate collinear and coincident triangles must return None.
    assert!(
        plane_from_triangle([0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]).is_none(),
        "collinear vertices must return None"
    );
    assert!(
        plane_from_triangle([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], [4.0, 5.0, 6.0]).is_none(),
        "coincident vertices must return None"
    );
    assert!(
        plane_from_triangle([f32::NAN, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]).is_none(),
        "NaN vertex must return None"
    );

    assert_eq!(
        classify_portal_surface([100.0, 0.0, 0.0], [100.0, 0.0, 0.0]),
        PortalSurfaceKind::Mirror,
        "coincident portal and camera origin classifies as Mirror"
    );
    assert_eq!(
        classify_portal_surface([100.0, 0.0, 0.0], [500.0, 0.0, 0.0]),
        PortalSurfaceKind::RemotePortal,
        "distinct portal and camera origin classifies as RemotePortal"
    );
}

#[test]
fn compute_portal_view_mirror_across_yz_plane() {
    let surface_plane = PortalPlane::new([-1.0, 0.0, 0.0], -100.0);
    let (surface, camera) = build_mirror_orientations(&surface_plane);

    let viewer = Orientation {
        origin: [60.0, 10.0, 20.0],
        axis: AXIS_DEFAULT,
    };

    let Some(result) = compute_portal_view(&viewer, &surface, &camera, &surface_plane) else {
        panic!("front-facing YZ mirror should succeed");
    };

    assert_eq!(
        result.parity,
        PortalParity::Mirrored,
        "YZ mirror must flip parity"
    );
    assert_eq!(
        WindingMode::from(result.parity),
        WindingMode::Mirrored,
        "mirrored parity converts to WindingMode::Mirrored"
    );
    assert_eq!(
        result.surface_kind,
        PortalSurfaceKind::Mirror,
        "YZ mirror classifies as Mirror"
    );
    assert_vec3_eq(
        result.viewer.origin,
        [140.0, 10.0, 20.0],
        1e-5,
        "YZ reflected viewer origin",
    );
    assert_vec3_eq(
        result.viewer.axis[0],
        [-1.0, 0.0, 0.0],
        1e-5,
        "YZ reflected forward axis",
    );
    assert_vec3_eq(
        result.viewer.axis[1],
        [0.0, 1.0, 0.0],
        1e-5,
        "YZ reflected left axis",
    );
    assert_vec3_eq(
        result.viewer.axis[2],
        [0.0, 0.0, 1.0],
        1e-5,
        "YZ reflected up axis",
    );

    // Clip plane keeps real room (x < 100) and clips behind mirror (x > 100).
    assert_vec3_eq(
        result.clip_plane.normal,
        [-1.0, 0.0, 0.0],
        1e-5,
        "YZ mirror clip plane normal",
    );
    assert_approx_eq(
        result.clip_plane.dist,
        -100.0,
        1e-5,
        "YZ mirror clip plane dist",
    );
    assert!(
        result.clip_plane.signed_distance([60.0, 0.0, 0.0]) > 0.0,
        "point in front of mirror must lie on positive side of clip plane"
    );
    assert!(
        result.clip_plane.signed_distance([140.0, 0.0, 0.0]) < 0.0,
        "reflected camera behind mirror must lie on negative side of clip plane"
    );

    // Verify RB_BeginDrawingView camera-local clip plane equation.
    let eq = result.clip_plane.clip_equation_in_view(&result.viewer);
    // For reflected viewer at x=140 facing -X, the mirror plane is 40 units ahead (+40 along axis[0]).
    // Plane equation in camera-local Quake coords: 1*x_cam + 0*y_cam + 0*z_cam - 40 >= 0 => x_cam >= 40.
    assert!(
        (eq[0] - 1.0).abs() <= 1e-6
            && eq[1].abs() <= 1e-6
            && eq[2].abs() <= 1e-6
            && (eq[3] + 40.0).abs() <= 1e-5,
        "camera-local clip equation mismatch: {eq:?}"
    );
}

#[test]
fn compute_portal_view_mirror_across_xy_plane() {
    let surface_plane = PortalPlane::new([0.0, 0.0, 1.0], 50.0);
    let (surface, camera) = build_mirror_orientations(&surface_plane);

    let viewer = Orientation {
        origin: [15.0, -25.0, 80.0],
        axis: axis_from_yaw_pitch_deg(0.0, 30.0),
    };

    let Some(result) = compute_portal_view(&viewer, &surface, &camera, &surface_plane) else {
        panic!("front-facing XY floor mirror should succeed");
    };

    assert_eq!(
        result.parity,
        PortalParity::Mirrored,
        "XY floor mirror must flip parity"
    );
    assert_eq!(
        result.surface_kind,
        PortalSurfaceKind::Mirror,
        "XY floor mirror classifies as Mirror"
    );
    // 30 units above z=50 reflects to 30 units below z=50 (z=20).
    assert_vec3_eq(
        result.viewer.origin,
        [15.0, -25.0, 20.0],
        1e-4,
        "XY reflected viewer origin",
    );
    // Forward vector keeps X/Y and negates Z.
    assert_vec3_eq(
        result.viewer.axis[0],
        [viewer.axis[0][0], viewer.axis[0][1], -viewer.axis[0][2]],
        1e-5,
        "XY reflected forward axis",
    );
    assert_vec3_eq(
        result.clip_plane.normal,
        [0.0, 0.0, 1.0],
        1e-5,
        "XY mirror clip plane normal",
    );
    assert_approx_eq(
        result.clip_plane.dist,
        50.0,
        1e-5,
        "XY mirror clip plane dist",
    );
}

#[test]
fn compute_portal_view_remote_portal_yawed_camera() {
    let surface_plane = PortalPlane::new([-1.0, 0.0, 0.0], -100.0);
    let portal_origin = [100.0, 0.0, 0.0];
    let camera_origin = [500.0, 200.0, 50.0];
    // Remote camera looking down +Y (yaw = 90 deg): forward=[0,1,0], left=[-1,0,0], up=[0,0,1].
    let cam_axis = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];

    let (surface, camera) = build_remote_portal_orientations(
        &surface_plane,
        portal_origin,
        camera_origin,
        cam_axis,
        0.0,
    );
    let viewer = Orientation {
        origin: [80.0, 0.0, 0.0],
        axis: AXIS_DEFAULT,
    };

    let Some(result) = compute_portal_view(&viewer, &surface, &camera, &surface_plane) else {
        panic!("front-facing remote portal should succeed");
    };

    assert_eq!(
        result.parity,
        PortalParity::NonMirrored,
        "remote portal must preserve handedness parity"
    );
    assert_eq!(
        WindingMode::from(result.parity),
        WindingMode::Normal,
        "non-mirrored parity converts to WindingMode::Normal"
    );
    assert_eq!(
        result.surface_kind,
        PortalSurfaceKind::RemotePortal,
        "remote portal classifies as RemotePortal"
    );
    assert_vec3_eq(
        result.pvs_origin,
        camera_origin,
        1e-5,
        "remote portal PVS origin",
    );
    // Viewer 20 units in front of portal maps 20 units behind remote camera along -cam_forward (-Y).
    assert_vec3_eq(
        result.viewer.origin,
        [500.0, 180.0, 50.0],
        1e-4,
        "remote portal viewer origin",
    );
    // Viewer looking straight into portal (+X) looks along remote camera forward (+Y).
    assert_vec3_eq(
        result.viewer.axis[0],
        [0.0, 1.0, 0.0],
        1e-5,
        "remote portal viewer forward",
    );
    // Clip plane sits at camera_origin with normal along +Y (remote camera forward).
    assert_vec3_eq(
        result.clip_plane.normal,
        [0.0, 1.0, 0.0],
        1e-5,
        "remote portal clip normal",
    );
    assert_approx_eq(
        result.clip_plane.dist,
        200.0,
        1e-4,
        "remote portal clip dist",
    );
}

#[test]
fn compute_portal_view_remote_portal_rolled_camera() {
    let surface_plane = PortalPlane::new([-1.0, 0.0, 0.0], -100.0);
    let portal_origin = [100.0, 0.0, 0.0];
    let camera_origin = [500.0, 200.0, 50.0];
    let cam_axis = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let viewer = Orientation {
        origin: [80.0, 0.0, 0.0],
        axis: AXIS_DEFAULT,
    };

    let (unrolled_surface, unrolled_camera) = build_remote_portal_orientations(
        &surface_plane,
        portal_origin,
        camera_origin,
        cam_axis,
        0.0,
    );
    let Some(unrolled) =
        compute_portal_view(&viewer, &unrolled_surface, &unrolled_camera, &surface_plane)
    else {
        panic!("unrolled remote portal should succeed");
    };

    let (rolled_surface, rolled_camera) = build_remote_portal_orientations(
        &surface_plane,
        portal_origin,
        camera_origin,
        cam_axis,
        90.0,
    );
    let Some(rolled) =
        compute_portal_view(&viewer, &rolled_surface, &rolled_camera, &surface_plane)
    else {
        panic!("rolled remote portal should succeed");
    };

    assert_eq!(
        rolled.parity,
        PortalParity::NonMirrored,
        "rolled remote portal remains NonMirrored"
    );
    assert_vec3_eq(
        rolled.viewer.origin,
        [500.0, 180.0, 50.0],
        1e-4,
        "rolled remote portal viewer origin",
    );
    assert_vec3_eq(
        rolled.viewer.axis[0],
        [0.0, 1.0, 0.0],
        1e-5,
        "rolled remote portal viewer forward",
    );
    assert_approx_eq(
        dot_product(&rolled.viewer.axis[1], &unrolled.viewer.axis[1]),
        0.0,
        1e-4,
        "90-deg roll makes left axis perpendicular to unrolled left",
    );
    assert_approx_eq(
        vector_length(&rolled.viewer.axis[1]),
        1.0,
        1e-5,
        "rolled left axis stays unit length",
    );
    assert_approx_eq(
        vector_length(&rolled.viewer.axis[2]),
        1.0,
        1e-5,
        "rolled up axis stays unit length",
    );
    let det = dot_product(
        &cross_product(&rolled.viewer.axis[0], &rolled.viewer.axis[1]),
        &rolled.viewer.axis[2],
    );
    assert_approx_eq(det, 1.0, 1e-4, "rolled remote portal preserves det = +1");
}

#[test]
fn compute_portal_view_rejects_backfacing_on_plane_and_degenerate_inputs() {
    let surface_plane = PortalPlane::new([-1.0, 0.0, 0.0], -100.0);
    let (surface, camera) = build_mirror_orientations(&surface_plane);

    // Viewer behind the mirror (x = 120, signed_distance = -20).
    let behind_viewer = Orientation {
        origin: [120.0, 0.0, 0.0],
        axis: AXIS_DEFAULT,
    };
    assert!(
        compute_portal_view(&behind_viewer, &surface, &camera, &surface_plane).is_none(),
        "viewer behind portal plane must be rejected"
    );

    // Viewer directly on the mirror plane (x = 100, signed_distance = 0).
    let on_plane_viewer = Orientation {
        origin: [100.0, 5.0, -3.0],
        axis: AXIS_DEFAULT,
    };
    assert!(
        compute_portal_view(&on_plane_viewer, &surface, &camera, &surface_plane).is_none(),
        "viewer directly on portal plane must be rejected"
    );

    // Degenerate zero-normal plane must be rejected.
    let front_viewer = Orientation {
        origin: [50.0, 0.0, 0.0],
        axis: AXIS_DEFAULT,
    };
    let zero_plane = PortalPlane::new([0.0, 0.0, 0.0], -10.0);
    assert!(
        compute_portal_view(&front_viewer, &surface, &camera, &zero_plane).is_none(),
        "zero-normal portal plane must be rejected"
    );

    // Singular (zero-determinant) camera basis must be rejected.
    let singular_camera = Orientation {
        origin: camera.origin,
        axis: [[1.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    };
    assert!(
        compute_portal_view(&front_viewer, &surface, &singular_camera, &surface_plane).is_none(),
        "singular camera basis must be rejected"
    );
}

#[test]
fn rotate_for_viewer_projection_and_ndc_signs() {
    let world_or = rotate_for_viewer([0.0, 0.0, 0.0], AXIS_DEFAULT);
    assert_vec3_eq(
        world_or.origin,
        [0.0, 0.0, 0.0],
        1e-6,
        "world OrientationR origin",
    );
    assert_vec3_eq(
        world_or.view_origin,
        [0.0, 0.0, 0.0],
        1e-6,
        "world OrientationR view_origin",
    );
    for (i, (&got, &expected)) in world_or
        .model_matrix
        .iter()
        .zip(S_FLIP_MATRIX.iter())
        .enumerate()
    {
        assert_approx_eq(got, expected, 1e-6, &format!("origin model_matrix[{i}]"));
    }

    let z_near = 4.0_f32;
    let z_far = 1000.0_f32;
    let proj = setup_projection_matrix(90.0, 90.0, z_near, z_far, 0.0);

    // 1. Point directly ahead at +100 X projects to NDC (0, 0) with w > 0.
    let (eye_ahead, clip_ahead) =
        transform_model_to_clip([100.0, 0.0, 0.0], &world_or.model_matrix, &proj);
    assert_vec4_eq(
        eye_ahead,
        [0.0, 0.0, -100.0, 1.0],
        1e-5,
        "eye coords for +100 X",
    );
    assert!(
        clip_ahead[3] > 0.0,
        "point ahead must have w > 0, got {}",
        clip_ahead[3]
    );
    assert_approx_eq(clip_ahead[3], 100.0, 1e-5, "clip.w for +100 X");
    assert_approx_eq(clip_ahead[0] / clip_ahead[3], 0.0, 1e-6, "NDC x for +100 X");
    assert_approx_eq(clip_ahead[1] / clip_ahead[3], 0.0, 1e-6, "NDC y for +100 X");

    // 2. Near and far planes map to NDC z = -1 and +1 respectively.
    let (_, clip_near) = transform_model_to_clip([z_near, 0.0, 0.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_near[2] / clip_near[3], -1.0, 1e-5, "near plane NDC z");

    let (_, clip_far) = transform_model_to_clip([z_far, 0.0, 0.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_far[2] / clip_far[3], 1.0, 1e-5, "far plane NDC z");

    // 3. Left (+Y in Q3A) -> NDC x < 0; Right (-Y in Q3A) -> NDC x > 0.
    let (_, clip_left) = transform_model_to_clip([100.0, 50.0, 0.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_left[0] / clip_left[3], -0.5, 1e-5, "left (+Y) NDC x");
    assert_approx_eq(clip_left[1] / clip_left[3], 0.0, 1e-6, "left (+Y) NDC y");

    let (_, clip_right) =
        transform_model_to_clip([100.0, -50.0, 0.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_right[0] / clip_right[3], 0.5, 1e-5, "right (-Y) NDC x");
    assert_approx_eq(clip_right[1] / clip_right[3], 0.0, 1e-6, "right (-Y) NDC y");

    // 4. Up (+Z in Q3A) -> NDC y > 0; Down (-Z in Q3A) -> NDC y < 0.
    let (_, clip_up) = transform_model_to_clip([100.0, 0.0, 50.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_up[0] / clip_up[3], 0.0, 1e-6, "up (+Z) NDC x");
    assert_approx_eq(clip_up[1] / clip_up[3], 0.5, 1e-5, "up (+Z) NDC y");

    let (_, clip_down) =
        transform_model_to_clip([100.0, 0.0, -50.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_down[0] / clip_down[3], 0.0, 1e-6, "down (-Z) NDC x");
    assert_approx_eq(clip_down[1] / clip_down[3], -0.5, 1e-5, "down (-Z) NDC y");

    // 5. Point behind viewer has w < 0.
    let (eye_behind, clip_behind) =
        transform_model_to_clip([-100.0, 0.0, 0.0], &world_or.model_matrix, &proj);
    assert!(
        eye_behind[2] > 0.0 && clip_behind[3] < 0.0,
        "point behind viewer must have eye.z > 0 and clip.w < 0"
    );
}

#[test]
fn rotate_for_viewer_translated_rotated_and_stereo_projection() {
    // Viewer at [50, -30, 20] looking along +Y (yaw = 90 deg):
    // forward = [0, 1, 0], left = [-1, 0, 0], up = [0, 0, 1].
    let cam_origin = [50.0, -30.0, 20.0];
    let cam_axis = [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let world_or = rotate_for_viewer(cam_origin, cam_axis);
    let proj = setup_projection_matrix(90.0, 90.0, 4.0, 1000.0, 0.0);

    // 100 units ahead along +Y => [50, 70, 20] projects to NDC (0, 0).
    let (_, clip_center) =
        transform_model_to_clip([50.0, 70.0, 20.0], &world_or.model_matrix, &proj);
    assert_approx_eq(clip_center[3], 100.0, 1e-4, "rotated viewer center w");
    assert_approx_eq(
        clip_center[0] / clip_center[3],
        0.0,
        1e-5,
        "rotated viewer center NDC x",
    );
    assert_approx_eq(
        clip_center[1] / clip_center[3],
        0.0,
        1e-5,
        "rotated viewer center NDC y",
    );

    // 25 units to the viewer's left (-X direction => x = 25) projects to NDC x = -0.25.
    let (_, clip_left) = transform_model_to_clip([25.0, 70.0, 20.0], &world_or.model_matrix, &proj);
    assert_approx_eq(
        clip_left[0] / clip_left[3],
        -0.25,
        1e-5,
        "rotated viewer left NDC x",
    );

    // Stereo projection: zero disparity at convergence plane z = z_near, symmetric shift beyond.
    let stereo_left = setup_projection_matrix(90.0, 90.0, 4.0, 1000.0, 0.5);
    let stereo_right = setup_projection_matrix(90.0, 90.0, 4.0, 1000.0, -0.5);

    let (_, clip_conv_l) =
        transform_model_to_clip([50.0, -26.0, 20.0], &world_or.model_matrix, &stereo_left);
    let (_, clip_conv_r) =
        transform_model_to_clip([50.0, -26.0, 20.0], &world_or.model_matrix, &stereo_right);
    assert_approx_eq(
        clip_conv_l[0] / clip_conv_l[3],
        0.0,
        1e-5,
        "stereo left zero disparity at z_near",
    );
    assert_approx_eq(
        clip_conv_r[0] / clip_conv_r[3],
        0.0,
        1e-5,
        "stereo right zero disparity at z_near",
    );

    let (_, clip_far_l) =
        transform_model_to_clip([50.0, 70.0, 20.0], &world_or.model_matrix, &stereo_left);
    let (_, clip_far_r) =
        transform_model_to_clip([50.0, 70.0, 20.0], &world_or.model_matrix, &stereo_right);
    let ndc_l = clip_far_l[0] / clip_far_l[3];
    let ndc_r = clip_far_r[0] / clip_far_r[3];
    assert!(
        ndc_l.abs() > 0.05,
        "stereo offset must shift distant points horizontally, got {ndc_l}"
    );
    assert_approx_eq(
        ndc_l,
        -ndc_r,
        1e-5,
        "left and right stereo NDC shifts must be symmetric",
    );
}

#[test]
fn my_gl_mult_matrix_identity_and_rotate_for_entity_consistency() {
    let viewer = rotate_for_viewer([10.0, -20.0, 5.0], axis_from_yaw_pitch_deg(30.0, 10.0));
    let id_left = my_gl_mult_matrix(&IDENTITY_MATRIX, &viewer.model_matrix);
    let id_right = my_gl_mult_matrix(&viewer.model_matrix, &IDENTITY_MATRIX);
    for i in 0..16 {
        assert_approx_eq(
            id_left[i],
            viewer.model_matrix[i],
            1e-6,
            &format!("I * M [{i}]"),
        );
        assert_approx_eq(
            id_right[i],
            viewer.model_matrix[i],
            1e-6,
            &format!("M * I [{i}]"),
        );
    }

    let ent_origin = [120.0, 35.0, -10.0];
    let ent_axis = axis_from_yaw_pitch_deg(-60.0, 20.0);
    let ent_or = rotate_for_entity(ent_origin, ent_axis, &viewer);
    let proj = setup_projection_matrix(90.0, 75.0, 4.0, 2048.0, 0.0);

    // Transforming a local point via entity model_matrix must match transforming its world
    // position via viewer.model_matrix.
    let local_pt = [12.0, -7.5, 4.25];
    let world_pt = local_point_to_world(local_pt, &ent_or);
    let (eye_ent, clip_ent) = transform_model_to_clip(local_pt, &ent_or.model_matrix, &proj);
    let (eye_world, clip_world) = transform_model_to_clip(world_pt, &viewer.model_matrix, &proj);
    assert_vec4_eq(eye_ent, eye_world, 1e-4, "entity vs world eye coords");
    assert_vec4_eq(clip_ent, clip_world, 1e-3, "entity vs world clip coords");

    // ent_or.view_origin converted back to world space must recover viewer.view_origin.
    let recovered_cam = local_point_to_world(ent_or.view_origin, &ent_or);
    assert_vec3_eq(
        recovered_cam,
        viewer.view_origin,
        1e-4,
        "entity view_origin maps back to viewer world origin",
    );

    // Non-normalized uniformly scaled (2x) entity axes match tr_main.c compensation.
    let scaled_or = rotate_for_entity(
        [50.0, 10.0, 0.0],
        [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]],
        &rotate_for_viewer([100.0, 20.0, 0.0], AXIS_DEFAULT),
    );
    assert_vec3_eq(
        scaled_or.view_origin,
        [50.0, 10.0, 0.0],
        1e-5,
        "scaled entity view_origin matches R_RotateForEntity",
    );
}

#[test]
fn world_to_local_and_local_to_world_round_trips() {
    let rot_axis = axis_from_yaw_pitch_deg(47.0, -23.0);

    // 1. Pure rotation (origin = [0, 0, 0]): world_to_local <-> local_point_to_world exact round-trip.
    let pure_rot = OrientationR {
        origin: [0.0, 0.0, 0.0],
        axis: rot_axis,
        ..Default::default()
    };
    let local_pt = [13.5, -24.25, 8.75];
    let world_pt = local_point_to_world(local_pt, &pure_rot);
    let back_local = world_to_local(world_pt, &pure_rot);
    assert_vec3_eq(
        back_local,
        local_pt,
        1e-4,
        "world_to_local(local_point_to_world(p)) round-trip at origin",
    );
    let back_world = local_point_to_world(world_to_local(world_pt, &pure_rot), &pure_rot);
    assert_vec3_eq(
        back_world,
        world_pt,
        1e-4,
        "local_point_to_world(world_to_local(w)) round-trip at origin",
    );

    // 2. Rotated + translated entity:
    //    - world_to_local <-> local_normal_to_world round-trips (matching tr_main.c R_WorldToLocal).
    //    - world_point_to_local <-> local_point_to_world round-trips for arbitrary translation.
    let translated_or = OrientationR {
        origin: [250.0, -140.0, 65.0],
        axis: rot_axis,
        ..Default::default()
    };
    let local_normal = [0.267_261_24, -0.534_522_5, 0.801_783_7];
    let world_normal = local_normal_to_world(local_normal, &translated_or);
    assert_approx_eq(
        vector_length(&world_normal),
        1.0,
        1e-5,
        "local_normal_to_world preserves unit length",
    );
    let back_normal = world_to_local(world_normal, &translated_or);
    assert_vec3_eq(
        back_normal,
        local_normal,
        1e-5,
        "world_to_local <-> local_normal_to_world round-trip",
    );

    let translated_world_pt = local_point_to_world(local_pt, &translated_or);
    let back_translated_local = world_point_to_local(translated_world_pt, &translated_or);
    assert_vec3_eq(
        back_translated_local,
        local_pt,
        1e-4,
        "world_point_to_local <-> local_point_to_world round-trip",
    );

    // OrientationR <-> frustum::Orientationr conversion preserves all fields.
    let frustum_or: Orientationr = translated_or.into();
    let round_tripped_or: OrientationR = frustum_or.into();
    assert_eq!(
        round_tripped_or, translated_or,
        "OrientationR <-> Orientationr conversion must be lossless"
    );
    assert_eq!(
        translated_or.orientation(),
        Orientation {
            origin: translated_or.origin,
            axis: translated_or.axis,
        },
        "OrientationR::orientation extracts origin and axis"
    );
}

#[test]
fn cull_local_box_inside_straddling_and_outside_world_and_rotated_entity() {
    let cam = Orientation {
        origin: [0.0, 0.0, 0.0],
        axis: AXIS_DEFAULT,
    };
    let frustum = setup_frustum_planes(&cam, 90.0, 90.0, 1.0, 0.0);
    let world_or = rotate_for_viewer(cam.origin, cam.axis);

    // Inside: x in [50, 60], |y|,|z| <= 5 (well inside 45-deg half-angle frustum).
    assert_eq!(
        cull_local_box([[50.0, -5.0, -5.0], [60.0, 5.0, 5.0]], &world_or, &frustum),
        CullResult::In,
        "box well inside frustum must be CullResult::In"
    );

    // Straddling left/right frustum planes: x in [20, 30], y in [-40, 40].
    assert_eq!(
        cull_local_box(
            [[20.0, -40.0, -5.0], [30.0, 40.0, 5.0]],
            &world_or,
            &frustum
        ),
        CullResult::Clip,
        "box straddling side planes must be CullResult::Clip"
    );

    // Straddling top frustum plane: x = [20, 30], z = [0, 40].
    assert_eq!(
        cull_local_box([[20.0, -2.0, 0.0], [30.0, 2.0, 40.0]], &world_or, &frustum),
        CullResult::Clip,
        "box straddling top plane must be CullResult::Clip"
    );

    // Completely outside behind camera, to the left, and above.
    assert_eq!(
        cull_local_box(
            [[-30.0, -5.0, -5.0], [-10.0, 5.0, 5.0]],
            &world_or,
            &frustum
        ),
        CullResult::Out,
        "box behind camera must be CullResult::Out"
    );
    assert_eq!(
        cull_local_box([[10.0, 40.0, -2.0], [20.0, 50.0, 2.0]], &world_or, &frustum),
        CullResult::Out,
        "box far to the left must be CullResult::Out"
    );
    assert_eq!(
        cull_local_box([[10.0, -2.0, 40.0], [20.0, 2.0, 50.0]], &world_or, &frustum),
        CullResult::Out,
        "box far above frustum must be CullResult::Out"
    );

    // Rotated & translated entity: placed at [60, 0, 0], rotated 45 deg around Z.
    let ent_or = rotate_for_entity(
        [60.0, 0.0, 0.0],
        axis_from_yaw_pitch_deg(45.0, 0.0),
        &world_or,
    );
    assert_eq!(
        cull_local_box([[-5.0, -5.0, -5.0], [5.0, 5.0, 5.0]], &ent_or, &frustum),
        CullResult::In,
        "small rotated entity box at [60, 0, 0] must be CullResult::In"
    );
    assert_eq!(
        cull_local_box([[-5.0, -100.0, -5.0], [5.0, 100.0, 5.0]], &ent_or, &frustum),
        CullResult::Clip,
        "wide rotated entity box straddling frustum must be CullResult::Clip"
    );
    let far_ent = rotate_for_entity(
        [20.0, 80.0, 0.0],
        axis_from_yaw_pitch_deg(45.0, 0.0),
        &world_or,
    );
    assert_eq!(
        cull_local_box([[-5.0, -5.0, -5.0], [5.0, 5.0, 5.0]], &far_ent, &frustum),
        CullResult::Out,
        "rotated entity outside frustum must be CullResult::Out"
    );
}

#[test]
fn cull_local_point_and_radius_inside_straddling_and_outside() {
    let cam = Orientation {
        origin: [100.0, 0.0, 0.0],
        axis: AXIS_DEFAULT,
    };
    let frustum = setup_frustum_planes(&cam, 90.0, 90.0, 1.0, 0.0);
    let world_or = rotate_for_viewer(cam.origin, cam.axis);

    // Entity placed at [150, 0, 0] (50 units ahead of camera; distance to 45-deg side planes is
    // 50 * sqrt(2)/2 ~= 35.355).
    let ent_or = rotate_for_entity(
        [150.0, 0.0, 0.0],
        axis_from_yaw_pitch_deg(90.0, 0.0),
        &world_or,
    );

    assert_eq!(
        cull_local_point_and_radius([0.0, 0.0, 0.0], 10.0, &ent_or, &frustum),
        CullResult::In,
        "sphere with radius 10 < 35.355 must be CullResult::In"
    );
    assert_eq!(
        cull_local_point_and_radius([0.0, 0.0, 0.0], 40.0, &ent_or, &frustum),
        CullResult::Clip,
        "sphere with radius 40 > 35.355 straddling side planes must be CullResult::Clip"
    );
    // Entity rotated +90 deg around Z: local +X maps to world +Y.
    // Local point [100, 0, 0] -> world [150, 100, 0]: dist to right/left plane is (50 - 100)/sqrt(2) = -35.355.
    assert_eq!(
        cull_local_point_and_radius([100.0, 0.0, 0.0], 10.0, &ent_or, &frustum),
        CullResult::Out,
        "rotated local sphere outside left plane must be CullResult::Out"
    );
    assert_eq!(
        cull_local_point_and_radius([100.0, 0.0, 0.0], 40.0, &ent_or, &frustum),
        CullResult::Clip,
        "larger rotated local sphere reaching back across left plane must be CullResult::Clip"
    );

    // Stereo frustum planes test: verify non-zero stereo_offset still produces valid culling.
    let stereo_frustum = setup_frustum_planes(&cam, 90.0, 90.0, 4.0, 0.5);
    assert_eq!(
        cull_local_point_and_radius([0.0, 0.0, 0.0], 10.0, &ent_or, &stereo_frustum),
        CullResult::In,
        "sphere ahead of stereo frustum must be CullResult::In"
    );
    assert_eq!(
        cull_local_point_and_radius([0.0, 200.0, 0.0], 5.0, &ent_or, &stereo_frustum),
        CullResult::Out,
        "sphere behind stereo frustum (local +Y = world -X -> x=-50) must be CullResult::Out"
    );
}
