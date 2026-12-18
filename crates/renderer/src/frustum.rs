//! Frustum culling, projection/view/entity transforms, and portal views (`tr_main.c`).

use std::f32::consts::PI;

use ioq3_qcommon::q_math::{cross_product, dot_product, vector_length, vector_ma, vector_subtract};

/// Result of culling a bounding box or sphere against the view frustum.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CullResult {
    /// Completely inside the frustum.
    In,
    /// Partially intersecting one or more frustum planes.
    Clip,
    /// Completely outside at least one frustum plane.
    Out,
}

/// A single view-frustum clipping plane (`cplane_t` subset).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrustumPlane {
    pub normal: [f32; 3],
    pub dist: f32,
    pub signbits: u8,
}

/// Camera or entity orientation and model-view matrix (`orientationr_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Orientationr {
    pub origin: [f32; 3],
    pub axis: [[f32; 3]; 3],
    pub view_origin: [f32; 3],
    pub model_matrix: [f32; 16],
}

/// Parameters describing a rendered view (`viewParms_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewParms {
    pub or: Orientationr,
    pub world: Orientationr,
    pub pvs_origin: [f32; 3],
    pub is_portal: bool,
    pub is_mirror: bool,
    pub viewport_x: i32,
    pub viewport_y: i32,
    pub viewport_width: i32,
    pub viewport_height: i32,
    pub fov_x: f32,
    pub fov_y: f32,
    pub projection_matrix: [f32; 16],
    pub frustum: [FrustumPlane; 4],
    pub z_far: f32,
}

/// Converts from Quake's coordinate system (looking down +X) to OpenGL's (looking down -Z).
const FLIP_MATRIX: [f32; 16] = [
    0.0, 0.0, -1.0, 0.0, //
    -1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

fn compute_signbits(normal: &[f32; 3]) -> u8 {
    let mut bits = 0_u8;
    if normal[0] < 0.0 {
        bits |= 1;
    }
    if normal[1] < 0.0 {
        bits |= 2;
    }
    if normal[2] < 0.0 {
        bits |= 4;
    }
    bits
}

fn gl_mult_matrix(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for i in 0..4 {
        for j in 0..4 {
            out[i * 4 + j] = a[i * 4] * b[j]
                + a[i * 4 + 1] * b[4 + j]
                + a[i * 4 + 2] * b[8 + j]
                + a[i * 4 + 3] * b[12 + j];
        }
    }
    out
}

fn local_point_to_world(local: [f32; 3], or: &Orientationr) -> [f32; 3] {
    [
        local[0] * or.axis[0][0]
            + local[1] * or.axis[1][0]
            + local[2] * or.axis[2][0]
            + or.origin[0],
        local[0] * or.axis[0][1]
            + local[1] * or.axis[1][1]
            + local[2] * or.axis[2][1]
            + or.origin[1],
        local[0] * or.axis[0][2]
            + local[1] * or.axis[1][2]
            + local[2] * or.axis[2][2]
            + or.origin[2],
    ]
}

/// Sets up the four side culling frustum planes for `view` (`R_SetupFrustum`).
pub fn setup_frustum(view: &mut ViewParms) {
    let z_proj = 1.0_f32;
    let xmax = z_proj * (view.fov_x * PI / 360.0).tan();
    let ymax = z_proj * (view.fov_y * PI / 360.0).tan();

    let len_x = (xmax * xmax + z_proj * z_proj).sqrt();
    let opp_x = xmax / len_x;
    let adj_x = z_proj / len_x;

    view.frustum[0].normal = [
        view.or.axis[0][0] * opp_x + view.or.axis[1][0] * adj_x,
        view.or.axis[0][1] * opp_x + view.or.axis[1][1] * adj_x,
        view.or.axis[0][2] * opp_x + view.or.axis[1][2] * adj_x,
    ];
    view.frustum[1].normal = [
        view.or.axis[0][0] * opp_x - view.or.axis[1][0] * adj_x,
        view.or.axis[0][1] * opp_x - view.or.axis[1][1] * adj_x,
        view.or.axis[0][2] * opp_x - view.or.axis[1][2] * adj_x,
    ];

    let len_y = (ymax * ymax + z_proj * z_proj).sqrt();
    let opp_y = ymax / len_y;
    let adj_y = z_proj / len_y;

    view.frustum[2].normal = [
        view.or.axis[0][0] * opp_y + view.or.axis[2][0] * adj_y,
        view.or.axis[0][1] * opp_y + view.or.axis[2][1] * adj_y,
        view.or.axis[0][2] * opp_y + view.or.axis[2][2] * adj_y,
    ];
    view.frustum[3].normal = [
        view.or.axis[0][0] * opp_y - view.or.axis[2][0] * adj_y,
        view.or.axis[0][1] * opp_y - view.or.axis[2][1] * adj_y,
        view.or.axis[0][2] * opp_y - view.or.axis[2][2] * adj_y,
    ];

    for plane in &mut view.frustum {
        plane.dist = dot_product(&view.or.origin, &plane.normal);
        plane.signbits = compute_signbits(&plane.normal);
    }
}

/// Culls a local-space axis-aligned bounding box against the view frustum (`R_CullLocalBox`).
pub fn cull_local_box(view: &ViewParms, bounds: [[f32; 3]; 2]) -> CullResult {
    let mut transformed = [[0.0_f32; 3]; 8];
    for (i, corner) in transformed.iter_mut().enumerate() {
        let local = [
            bounds[i & 1][0],
            bounds[(i >> 1) & 1][1],
            bounds[(i >> 2) & 1][2],
        ];
        *corner = local_point_to_world(local, &view.or);
    }

    let mut any_back = false;
    for plane in &view.frustum {
        let mut front = false;
        let mut back = false;
        for corner in &transformed {
            let dist = dot_product(corner, &plane.normal);
            if dist > plane.dist {
                front = true;
                if back {
                    break;
                }
            } else {
                back = true;
            }
        }
        if !front {
            return CullResult::Out;
        }
        any_back |= back;
    }

    if any_back {
        CullResult::Clip
    } else {
        CullResult::In
    }
}

/// Culls a local-space sphere against the view frustum (`R_CullLocalPointAndRadius`).
pub fn cull_local_point_and_radius(view: &ViewParms, pt: [f32; 3], radius: f32) -> CullResult {
    let transformed = local_point_to_world(pt, &view.or);
    let mut might_be_clipped = false;

    for plane in &view.frustum {
        let dist = dot_product(&transformed, &plane.normal) - plane.dist;
        if dist < -radius {
            return CullResult::Out;
        }
        if dist <= radius {
            might_be_clipped = true;
        }
    }

    if might_be_clipped {
        CullResult::Clip
    } else {
        CullResult::In
    }
}

/// Computes the 4x4 column-major projection matrix and updates the frustum planes
/// (`R_SetupProjection` + `R_SetupProjectionZ`).
pub fn setup_projection(view: &mut ViewParms, z_near: f32) {
    let ymax = z_near * (view.fov_y * PI / 360.0).tan();
    let ymin = -ymax;
    let xmax = z_near * (view.fov_x * PI / 360.0).tan();
    let xmin = -xmax;

    let width = xmax - xmin;
    let height = ymax - ymin;

    view.projection_matrix[0] = 2.0 * z_near / width;
    view.projection_matrix[4] = 0.0;
    view.projection_matrix[8] = (xmax + xmin) / width;
    view.projection_matrix[12] = 0.0;

    view.projection_matrix[1] = 0.0;
    view.projection_matrix[5] = 2.0 * z_near / height;
    view.projection_matrix[9] = (ymax + ymin) / height;
    view.projection_matrix[13] = 0.0;

    view.projection_matrix[3] = 0.0;
    view.projection_matrix[7] = 0.0;
    view.projection_matrix[11] = -1.0;
    view.projection_matrix[15] = 0.0;

    let z_far = view.z_far;
    let depth = z_far - z_near;
    view.projection_matrix[2] = 0.0;
    view.projection_matrix[6] = 0.0;
    if depth.abs() > f32::EPSILON {
        view.projection_matrix[10] = -(z_far + z_near) / depth;
        view.projection_matrix[14] = -2.0 * z_far * z_near / depth;
    } else {
        view.projection_matrix[10] = -1.0;
        view.projection_matrix[14] = -2.0 * z_near;
    }

    setup_frustum(view);
}

/// Builds the world modelview matrix from `view.or` and stores it in `view.world`
/// (`R_RotateForViewer`).
pub fn rotate_for_viewer(view: &mut ViewParms) {
    let origin = view.or.origin;
    let axis = view.or.axis;

    let mut viewer_matrix = [0.0_f32; 16];
    viewer_matrix[0] = axis[0][0];
    viewer_matrix[4] = axis[0][1];
    viewer_matrix[8] = axis[0][2];
    viewer_matrix[12] =
        -origin[0] * viewer_matrix[0] - origin[1] * viewer_matrix[4] - origin[2] * viewer_matrix[8];

    viewer_matrix[1] = axis[1][0];
    viewer_matrix[5] = axis[1][1];
    viewer_matrix[9] = axis[1][2];
    viewer_matrix[13] =
        -origin[0] * viewer_matrix[1] - origin[1] * viewer_matrix[5] - origin[2] * viewer_matrix[9];

    viewer_matrix[2] = axis[2][0];
    viewer_matrix[6] = axis[2][1];
    viewer_matrix[10] = axis[2][2];
    viewer_matrix[14] = -origin[0] * viewer_matrix[2]
        - origin[1] * viewer_matrix[6]
        - origin[2] * viewer_matrix[10];

    viewer_matrix[15] = 1.0;

    let model_matrix = gl_mult_matrix(&viewer_matrix, &FLIP_MATRIX);

    view.world = Orientationr {
        origin: [0.0, 0.0, 0.0],
        axis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        view_origin: origin,
        model_matrix,
    };
    view.or.view_origin = origin;
    view.or.model_matrix = model_matrix;
}

/// Computes an entity's `Orientationr` relative to `view` (`R_RotateForEntity`).
pub fn rotate_for_entity(origin: [f32; 3], axis: [[f32; 3]; 3], view: &ViewParms) -> Orientationr {
    let gl_matrix = [
        axis[0][0], axis[0][1], axis[0][2], 0.0, axis[1][0], axis[1][1], axis[1][2], 0.0,
        axis[2][0], axis[2][1], axis[2][2], 0.0, origin[0], origin[1], origin[2], 1.0,
    ];

    let model_matrix = gl_mult_matrix(&gl_matrix, &view.world.model_matrix);
    let delta = vector_subtract(&view.or.origin, &origin);

    let axis_len = vector_length(&axis[0]);
    let inv_len = if axis_len > 0.0 { 1.0 / axis_len } else { 0.0 };

    let view_origin = [
        dot_product(&delta, &axis[0]) * inv_len,
        dot_product(&delta, &axis[1]) * inv_len,
        dot_product(&delta, &axis[2]) * inv_len,
    ];

    Orientationr {
        origin,
        axis,
        view_origin,
        model_matrix,
    }
}

/// Transforms a 3D model-space point into eye space and clip space (`R_TransformModelToClip`).
pub fn transform_model_to_clip(
    src: [f32; 3],
    model_matrix: &[f32; 16],
    projection_matrix: &[f32; 16],
) -> ([f32; 4], [f32; 4]) {
    let mut eye = [0.0_f32; 4];
    for (i, eye_val) in eye.iter_mut().enumerate() {
        *eye_val = src[0] * model_matrix[i]
            + src[1] * model_matrix[i + 4]
            + src[2] * model_matrix[i + 8]
            + model_matrix[i + 12];
    }

    let mut clip = [0.0_f32; 4];
    for (i, clip_val) in clip.iter_mut().enumerate() {
        *clip_val = eye[0] * projection_matrix[i]
            + eye[1] * projection_matrix[i + 4]
            + eye[2] * projection_matrix[i + 8]
            + eye[3] * projection_matrix[i + 12];
    }

    (eye, clip)
}

/// Mirrors a 3D point across a portal/mirror pair (`R_MirrorPoint`).
pub fn mirror_point(point: [f32; 3], surface: &Orientationr, camera: &Orientationr) -> [f32; 3] {
    let local = vector_subtract(&point, &surface.origin);
    let mut transformed = camera.origin;
    for i in 0..3 {
        let d = dot_product(&local, &surface.axis[i]);
        transformed = vector_ma(&transformed, d, &camera.axis[i]);
    }
    transformed
}

/// Mirrors a 3D direction vector across a portal/mirror pair (`R_MirrorVector`).
pub fn mirror_vector(vec: [f32; 3], surface: &Orientationr, camera: &Orientationr) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    for i in 0..3 {
        let d = dot_product(&vec, &surface.axis[i]);
        out = vector_ma(&out, d, &camera.axis[i]);
    }
    out
}

/// Creates a mirrored/portal `ViewParms` from `old_parms` (`R_MirrorViewBySurface`).
///
/// Returns `None` if `old_parms.is_portal` is already set (preventing recursive portals).
pub fn mirror_view_by_surface(
    old_parms: &ViewParms,
    surface: &Orientationr,
    camera: &Orientationr,
) -> Option<ViewParms> {
    if old_parms.is_portal {
        return None;
    }

    let mut new_parms = *old_parms;
    new_parms.is_portal = true;
    new_parms.pvs_origin = camera.origin;

    // A mirror flips handedness relative to the surface orientation, whereas a
    // portal preserves handedness.
    let det_surface = dot_product(
        &cross_product(&surface.axis[0], &surface.axis[1]),
        &surface.axis[2],
    );
    let det_camera = dot_product(
        &cross_product(&camera.axis[0], &camera.axis[1]),
        &camera.axis[2],
    );
    new_parms.is_mirror = (det_surface * det_camera) < 0.0;

    new_parms.or.origin = mirror_point(old_parms.or.origin, surface, camera);
    new_parms.or.axis[0] = mirror_vector(old_parms.or.axis[0], surface, camera);
    new_parms.or.axis[1] = mirror_vector(old_parms.or.axis[1], surface, camera);
    new_parms.or.axis[2] = mirror_vector(old_parms.or.axis[2], surface, camera);

    Some(new_parms)
}
