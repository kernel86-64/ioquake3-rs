//! Mirror/portal reflection transforms, projection matrices, entity coordinate transforms,
//! and local bounding cullers (`code/renderergl1/tr_main.c`).

use std::f32::consts::PI;

use ioq3_qcommon::q_math::{
    AXIS_DEFAULT, cross_product, dot_product, perpendicular_vector, plane_from_points,
    rotate_point_around_vector, vector_length, vector_length_squared, vector_ma, vector_scale,
    vector_subtract,
};

use crate::frustum::{CullResult, FrustumPlane, Orientationr};
use crate::gl_state::WindingMode;
use crate::types::Orientation;

/// Converts from Quake III Arena's coordinate system (looking down `+X`, left `+Y`, up `+Z`)
/// to OpenGL's eye coordinate system (looking down `-Z`, right `+X`, up `+Y`) (`s_flipMatrix`).
pub const S_FLIP_MATRIX: [f32; 16] = [
    0.0, 0.0, -1.0, 0.0, //
    -1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Column-major 4x4 identity matrix.
pub const IDENTITY_MATRIX: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Renderer orientation and model-view matrix for the world or an entity (`orientationr_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrientationR {
    /// World-space origin of the entity (`[0.0; 3]` for the world view).
    pub origin: [f32; 3],
    /// World-space basis vectors `[forward, left, up]` (`axis[0..3]`).
    pub axis: [[f32; 3]; 3],
    /// Viewer position expressed in this orientation's local coordinate system.
    pub view_origin: [f32; 3],
    /// Column-major 4x4 OpenGL model-view matrix transforming local coordinates to eye space.
    pub model_matrix: [f32; 16],
}

impl Default for OrientationR {
    fn default() -> Self {
        Self {
            origin: [0.0; 3],
            axis: AXIS_DEFAULT,
            view_origin: [0.0; 3],
            model_matrix: IDENTITY_MATRIX,
        }
    }
}

impl OrientationR {
    /// Extracts the rigid-body [`Orientation`] (`origin` and `axis`) from this `OrientationR`.
    pub const fn orientation(&self) -> Orientation {
        Orientation {
            origin: self.origin,
            axis: self.axis,
        }
    }
}

impl From<Orientationr> for OrientationR {
    fn from(value: Orientationr) -> Self {
        Self {
            origin: value.origin,
            axis: value.axis,
            view_origin: value.view_origin,
            model_matrix: value.model_matrix,
        }
    }
}

impl From<OrientationR> for Orientationr {
    fn from(value: OrientationR) -> Self {
        Self {
            origin: value.origin,
            axis: value.axis,
            view_origin: value.view_origin,
            model_matrix: value.model_matrix,
        }
    }
}

/// A 3D plane defined by `dot(point, normal) = dist` (`cplane_t` geometric subset).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PortalPlane {
    /// Outward-facing unit normal of the plane.
    pub normal: [f32; 3],
    /// Signed distance from the world origin along `normal`.
    pub dist: f32,
}

impl PortalPlane {
    /// Creates a new [`PortalPlane`] from a normal vector and plane distance.
    pub const fn new(normal: [f32; 3], dist: f32) -> Self {
        Self { normal, dist }
    }

    /// Computes the signed distance `dot(point, self.normal) - self.dist` from this plane.
    ///
    /// Positive values lie on the front (normal-facing) side of the plane.
    pub fn signed_distance(&self, point: [f32; 3]) -> f32 {
        dot_product(&point, &self.normal) - self.dist
    }

    /// Converts this world-space clip plane into the camera-local plane equation
    /// expected by `glClipPlane(GL_CLIP_PLANE0, eq)` after loading [`S_FLIP_MATRIX`]
    /// (`RB_BeginDrawingView` in `tr_backend.c`).
    pub fn clip_equation_in_view(&self, viewer: &Orientation) -> [f64; 4] {
        [
            f64::from(dot_product(&viewer.axis[0], &self.normal)),
            f64::from(dot_product(&viewer.axis[1], &self.normal)),
            f64::from(dot_product(&viewer.axis[2], &self.normal)),
            f64::from(dot_product(&self.normal, &viewer.origin) - self.dist),
        ]
    }
}

/// Classification of a portal surface (`R_GetPortalOrientations` / `IsMirror`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PortalSurfaceKind {
    /// Planar mirror reflecting the viewer across the surface (`origin == oldorigin`).
    Mirror,
    /// Remote portal camera viewing another location in the map (`origin != oldorigin`).
    RemotePortal,
}

/// Handedness parity of a portal view, controlling OpenGL face-culling inversion (`viewParms.isMirror`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PortalParity {
    /// Handedness was inverted by reflection; front/back face culling must be flipped.
    Mirrored,
    /// Handedness was preserved; standard face culling applies.
    NonMirrored,
}

impl PortalParity {
    /// Maps this parity to the OpenGL [`WindingMode`] expected by the renderer backend.
    pub const fn winding_mode(self) -> WindingMode {
        match self {
            Self::Mirrored => WindingMode::Mirrored,
            Self::NonMirrored => WindingMode::Normal,
        }
    }
}

impl From<PortalParity> for WindingMode {
    fn from(value: PortalParity) -> Self {
        value.winding_mode()
    }
}

/// Output of transforming a viewer through a mirror or remote portal (`R_MirrorViewBySurface`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalViewResult {
    /// Reflected or remapped camera orientation for rendering the portal pass (`newParms.or`).
    pub viewer: Orientation,
    /// World-space PVS visibility origin for the portal pass (`newParms.pvsOrigin`).
    pub pvs_origin: [f32; 3],
    /// Clipping plane discarding geometry behind the mirror or remote camera (`newParms.portalPlane`).
    pub clip_plane: PortalPlane,
    /// Handedness parity controlling face-winding inversion (`newParms.isMirror`).
    pub parity: PortalParity,
    /// Surface classification (`Mirror` or `RemotePortal`).
    pub surface_kind: PortalSurfaceKind,
}

fn negate_vec3(v: [f32; 3]) -> [f32; 3] {
    [-v[0], -v[1], -v[2]]
}

fn basis_determinant(axis: &[[f32; 3]; 3]) -> f32 {
    dot_product(&cross_product(&axis[0], &axis[1]), &axis[2])
}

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

/// Transforms a 3D world-space point across a portal/mirror frame pair (`R_MirrorPoint`).
///
/// Expresses `in_pt` in `surface` coordinates and reconstructs it in `camera` coordinates.
pub fn mirror_point(in_pt: [f32; 3], surface: &Orientation, camera: &Orientation) -> [f32; 3] {
    let local = vector_subtract(&in_pt, &surface.origin);
    let mut transformed = [0.0_f32; 3];
    for (surf_axis, cam_axis) in surface.axis.iter().zip(camera.axis.iter()) {
        let proj = dot_product(&local, surf_axis);
        transformed = vector_ma(&transformed, proj, cam_axis);
    }
    [
        transformed[0] + camera.origin[0],
        transformed[1] + camera.origin[1],
        transformed[2] + camera.origin[2],
    ]
}

/// Transforms a 3D direction vector across a portal/mirror frame pair (`R_MirrorVector`).
///
/// Projects `in_vec` onto `surface.axis` and reconstructs it in `camera.axis`.
pub fn mirror_vector(in_vec: [f32; 3], surface: &Orientation, camera: &Orientation) -> [f32; 3] {
    let mut out = [0.0_f32; 3];
    for (surf_axis, cam_axis) in surface.axis.iter().zip(camera.axis.iter()) {
        let proj = dot_product(&in_vec, surf_axis);
        out = vector_ma(&out, proj, cam_axis);
    }
    out
}

/// Computes the surface plane for a triangle `(v0, v1, v2)` (`R_PlaneForSurface` / `PlaneFromPoints`).
///
/// Following Quake III Arena's clockwise winding convention, the normal is the normalized
/// cross product `(v2 - v0) x (v1 - v0)` and `dist = dot(v0, normal)`.
/// Returns `None` if the triangle is degenerate or contains non-finite coordinates.
pub fn plane_from_triangle(v0: [f32; 3], v1: [f32; 3], v2: [f32; 3]) -> Option<PortalPlane> {
    let plane = plane_from_points(&v0, &v1, &v2)?;
    if !plane.iter().all(|c| c.is_finite()) {
        return None;
    }
    Some(PortalPlane {
        normal: [plane[0], plane[1], plane[2]],
        dist: plane[3],
    })
}

/// Classifies a portal entity as a mirror or remote portal (`R_GetPortalOrientations` / `IsMirror`).
///
/// When `portal_origin` and `camera_origin` (`oldorigin`) coincide, the entity represents a mirror;
/// otherwise it represents a remote portal camera.
pub fn classify_portal_surface(
    portal_origin: [f32; 3],
    camera_origin: [f32; 3],
) -> PortalSurfaceKind {
    let delta = vector_subtract(&camera_origin, &portal_origin);
    if vector_length_squared(&delta) == 0.0 {
        PortalSurfaceKind::Mirror
    } else {
        PortalSurfaceKind::RemotePortal
    }
}

/// Builds the `(surface, camera)` [`Orientation`] pair for a planar mirror on `surface_plane`
/// (`R_GetPortalOrientations` mirror branch in `tr_main.c`).
///
/// The surface basis has `axis[0] = surface_plane.normal`, and the mirror camera negates
/// `axis[0]` to reflect points and vectors across the plane while inverting handedness.
pub fn build_mirror_orientations(surface_plane: &PortalPlane) -> (Orientation, Orientation) {
    let axis0 = surface_plane.normal;
    let axis1 = perpendicular_vector(&axis0);
    let axis2 = cross_product(&axis0, &axis1);
    let origin = vector_scale(&surface_plane.normal, surface_plane.dist);

    let surface = Orientation {
        origin,
        axis: [axis0, axis1, axis2],
    };
    let camera = Orientation {
        origin,
        axis: [negate_vec3(axis0), axis1, axis2],
    };
    (surface, camera)
}

/// Builds the `(surface, camera)` [`Orientation`] pair for a remote portal camera
/// (`R_GetPortalOrientations` remote-portal branch in `tr_main.c`).
///
/// Projects `portal_origin` onto `surface_plane`, negates `camera_axis[0]` and `camera_axis[1]`
/// (preserving right-handedness), and optionally rolls the camera around its view axis by
/// `roll_deg` degrees.
pub fn build_remote_portal_orientations(
    surface_plane: &PortalPlane,
    portal_origin: [f32; 3],
    camera_origin: [f32; 3],
    camera_axis: [[f32; 3]; 3],
    roll_deg: f32,
) -> (Orientation, Orientation) {
    let surf_axis0 = surface_plane.normal;
    let surf_axis1 = perpendicular_vector(&surf_axis0);
    let surf_axis2 = cross_product(&surf_axis0, &surf_axis1);

    let dist = surface_plane.signed_distance(portal_origin);
    let surf_origin = vector_ma(&portal_origin, -dist, &surf_axis0);

    let cam_axis0 = negate_vec3(camera_axis[0]);
    let mut cam_axis1 = negate_vec3(camera_axis[1]);
    let mut cam_axis2 = camera_axis[2];

    if roll_deg != 0.0 {
        cam_axis1 = rotate_point_around_vector(&cam_axis0, &cam_axis1, roll_deg);
        cam_axis2 = cross_product(&cam_axis0, &cam_axis1);
    }

    let surface = Orientation {
        origin: surf_origin,
        axis: [surf_axis0, surf_axis1, surf_axis2],
    };
    let camera = Orientation {
        origin: camera_origin,
        axis: [cam_axis0, cam_axis1, cam_axis2],
    };
    (surface, camera)
}

/// Computes the reflected or remapped portal view for `viewer` (`R_MirrorViewBySurface`).
///
/// Rejects back-facing portals (returning `None` whenever `viewer.origin` lies on or behind
/// `surface_plane`, or when the plane normal or basis frames are degenerate). Otherwise returns
/// the transformed viewer [`Orientation`], the portal clip plane (`normal = -camera.axis[0]`,
/// `dist = dot(camera.origin, normal)`), PVS origin, surface kind, and [`PortalParity`].
pub fn compute_portal_view(
    viewer: &Orientation,
    surface: &Orientation,
    camera: &Orientation,
    surface_plane: &PortalPlane,
) -> Option<PortalViewResult> {
    if !surface_plane.dist.is_finite()
        || !surface_plane.normal.iter().all(|c| c.is_finite())
        || vector_length_squared(&surface_plane.normal) == 0.0
    {
        return None;
    }

    let viewer_dist = surface_plane.signed_distance(viewer.origin);
    if !viewer_dist.is_finite() || viewer_dist <= 0.0 {
        return None;
    }

    let det_surface = basis_determinant(&surface.axis);
    let det_camera = basis_determinant(&camera.axis);
    let parity_product = det_surface * det_camera;
    if !parity_product.is_finite() || parity_product == 0.0 {
        return None;
    }

    let parity = if parity_product < 0.0 {
        PortalParity::Mirrored
    } else {
        PortalParity::NonMirrored
    };
    let surface_kind = match parity {
        PortalParity::Mirrored => PortalSurfaceKind::Mirror,
        PortalParity::NonMirrored => PortalSurfaceKind::RemotePortal,
    };

    let transformed_viewer = Orientation {
        origin: mirror_point(viewer.origin, surface, camera),
        axis: [
            mirror_vector(viewer.axis[0], surface, camera),
            mirror_vector(viewer.axis[1], surface, camera),
            mirror_vector(viewer.axis[2], surface, camera),
        ],
    };

    let clip_normal = negate_vec3(camera.axis[0]);
    let clip_plane = PortalPlane {
        normal: clip_normal,
        dist: dot_product(&camera.origin, &clip_normal),
    };

    Some(PortalViewResult {
        viewer: transformed_viewer,
        pvs_origin: camera.origin,
        clip_plane,
        parity,
        surface_kind,
    })
}

/// Multiplies two 4x4 column-major OpenGL matrices using Quake III Arena's exact index order
/// (`myGlMultMatrix`).
///
/// In column-major transform composition, `my_gl_mult_matrix(&a, &b)` applies transform `a` first
/// and transform `b` second (`M_out = B_col * A_col`).
pub fn my_gl_mult_matrix(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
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

/// Builds the world [`OrientationR`] and OpenGL model-view matrix for a camera at `(origin, axis)`
/// (`R_RotateForViewer`).
///
/// Composes the inverse camera rigid transform with [`S_FLIP_MATRIX`] so Quake's `+X` forward,
/// `+Y` left, `+Z` up coordinate system maps to OpenGL's `-Z` forward, `-X` left, `+Y` up eye
/// space. The returned `OrientationR` has world `origin = [0.0; 3]`, identity `axis`, and
/// `view_origin = origin`.
pub fn rotate_for_viewer(origin: [f32; 3], axis: [[f32; 3]; 3]) -> OrientationR {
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

    let model_matrix = my_gl_mult_matrix(&viewer_matrix, &S_FLIP_MATRIX);

    OrientationR {
        origin: [0.0; 3],
        axis: AXIS_DEFAULT,
        view_origin: origin,
        model_matrix,
    }
}

/// Builds an entity's [`OrientationR`] relative to the world `viewer` orientation
/// (`R_RotateForEntity`).
///
/// Composes the entity's local-to-world transform with `viewer.model_matrix` and computes
/// `view_origin` as the camera position (`viewer.view_origin`) expressed in the entity's local
/// coordinates, compensating for non-normalized axes using `1.0 / length(entity_axis[0])`.
pub fn rotate_for_entity(
    entity_origin: [f32; 3],
    entity_axis: [[f32; 3]; 3],
    viewer: &OrientationR,
) -> OrientationR {
    let gl_matrix = [
        entity_axis[0][0],
        entity_axis[0][1],
        entity_axis[0][2],
        0.0,
        entity_axis[1][0],
        entity_axis[1][1],
        entity_axis[1][2],
        0.0,
        entity_axis[2][0],
        entity_axis[2][1],
        entity_axis[2][2],
        0.0,
        entity_origin[0],
        entity_origin[1],
        entity_origin[2],
        1.0,
    ];

    let model_matrix = my_gl_mult_matrix(&gl_matrix, &viewer.model_matrix);
    let delta = vector_subtract(&viewer.view_origin, &entity_origin);

    let axis_len = vector_length(&entity_axis[0]);
    let inv_axis_len = if axis_len > 0.0 { 1.0 / axis_len } else { 0.0 };

    let view_origin = [
        dot_product(&delta, &entity_axis[0]) * inv_axis_len,
        dot_product(&delta, &entity_axis[1]) * inv_axis_len,
        dot_product(&delta, &entity_axis[2]) * inv_axis_len,
    ];

    OrientationR {
        origin: entity_origin,
        axis: entity_axis,
        view_origin,
        model_matrix,
    }
}

/// Builds the 4x4 column-major OpenGL perspective projection matrix with optional stereo offset
/// (`R_SetupProjection` + `R_SetupProjectionZ`).
///
/// `fov_x_deg` and `fov_y_deg` are full horizontal and vertical fields of view in degrees,
/// `z_near` and `z_far` are positive clip-plane distances, and `stereo_offset` is the
/// horizontal projection-plane eye separation (`stereoSep` in `tr_main.c`, `0.0` for mono).
#[expect(
    clippy::similar_names,
    reason = "fov_x_deg and fov_y_deg match Q3A's fovX/fovY parameter names"
)]
pub fn setup_projection_matrix(
    fov_x_deg: f32,
    fov_y_deg: f32,
    z_near: f32,
    z_far: f32,
    stereo_offset: f32,
) -> [f32; 16] {
    let ymax = z_near * (fov_y_deg * PI / 360.0).tan();
    let ymin = -ymax;
    let xmax = z_near * (fov_x_deg * PI / 360.0).tan();
    let xmin = -xmax;

    let width = xmax - xmin;
    let height = ymax - ymin;

    let mut proj = [0.0_f32; 16];

    if width.abs() > f32::EPSILON {
        proj[0] = 2.0 * z_near / width;
        proj[8] = (xmax + xmin + 2.0 * stereo_offset) / width;
        proj[12] = 2.0 * z_near * stereo_offset / width;
    }

    if height.abs() > f32::EPSILON {
        proj[5] = 2.0 * z_near / height;
        proj[9] = (ymax + ymin) / height;
    }

    let depth = z_far - z_near;
    if depth.abs() > f32::EPSILON {
        proj[10] = -(z_far + z_near) / depth;
        proj[14] = -2.0 * z_far * z_near / depth;
    } else {
        proj[10] = -1.0;
        proj[14] = -2.0 * z_near;
    }

    proj[11] = -1.0;

    proj
}

/// Computes the four side frustum culling planes (`left`, `right`, `bottom`, `top`) for a viewer
/// (`R_SetupFrustum` in `tr_main.c`).
///
/// `z_proj` is the projection plane distance (typically `r_zproj`, e.g. `4.0` or `1.0`) and
/// `stereo_offset` is the horizontal stereo separation (`0.0` for mono rendering).
#[expect(
    clippy::similar_names,
    reason = "fov_x_deg and fov_y_deg match Q3A's fovX/fovY parameter names"
)]
pub fn setup_frustum_planes(
    viewer: &Orientation,
    fov_x_deg: f32,
    fov_y_deg: f32,
    z_proj: f32,
    stereo_offset: f32,
) -> [FrustumPlane; 4] {
    let xmax = z_proj * (fov_x_deg * PI / 360.0).tan();
    let xmin = -xmax;
    let ymax = z_proj * (fov_y_deg * PI / 360.0).tan();

    let (ofs_origin, left_normal, right_normal) = if stereo_offset == 0.0 {
        let len_x = xmax.hypot(z_proj);
        let (opp_x, adj_x) = if len_x > 0.0 {
            (xmax / len_x, z_proj / len_x)
        } else {
            (0.0, 0.0)
        };
        let left = vector_ma(
            &vector_scale(&viewer.axis[0], opp_x),
            adj_x,
            &viewer.axis[1],
        );
        let right = vector_ma(
            &vector_scale(&viewer.axis[0], opp_x),
            -adj_x,
            &viewer.axis[1],
        );
        (viewer.origin, left, right)
    } else {
        let ofs = vector_ma(&viewer.origin, stereo_offset, &viewer.axis[1]);

        let opp_pos = xmax + stereo_offset;
        let len_pos = opp_pos.hypot(z_proj);
        let left = if len_pos > 0.0 {
            vector_ma(
                &vector_scale(&viewer.axis[0], opp_pos / len_pos),
                z_proj / len_pos,
                &viewer.axis[1],
            )
        } else {
            [0.0; 3]
        };

        let opp_neg = xmin + stereo_offset;
        let len_neg = opp_neg.hypot(z_proj);
        let right = if len_neg > 0.0 {
            vector_ma(
                &vector_scale(&viewer.axis[0], -opp_neg / len_neg),
                -z_proj / len_neg,
                &viewer.axis[1],
            )
        } else {
            [0.0; 3]
        };
        (ofs, left, right)
    };

    let len_y = ymax.hypot(z_proj);
    let (opp_y, adj_y) = if len_y > 0.0 {
        (ymax / len_y, z_proj / len_y)
    } else {
        (0.0, 0.0)
    };
    let bottom_normal = vector_ma(
        &vector_scale(&viewer.axis[0], opp_y),
        adj_y,
        &viewer.axis[2],
    );
    let top_normal = vector_ma(
        &vector_scale(&viewer.axis[0], opp_y),
        -adj_y,
        &viewer.axis[2],
    );

    let plane_normals = [left_normal, right_normal, bottom_normal, top_normal];
    std::array::from_fn(|idx| {
        let normal = plane_normals[idx];
        FrustumPlane {
            normal,
            dist: dot_product(&ofs_origin, &normal),
            signbits: compute_signbits(&normal),
        }
    })
}

/// Rotates a world-space vector into `or`'s local basis (`R_WorldToLocal`).
///
/// Matches `tr_main.c`'s `R_WorldToLocal` literally: computes `DotProduct(world, or.axis[i])`
/// without subtracting `or.origin`, so it is the exact inverse of [`local_normal_to_world`] for
/// orthonormal axes (and of [`local_point_to_world`] when `or.origin == [0.0; 3]`). For full
/// rigid-body point inversion including translation, see [`world_point_to_local`].
pub fn world_to_local(world: [f32; 3], or: &OrientationR) -> [f32; 3] {
    [
        dot_product(&world, &or.axis[0]),
        dot_product(&world, &or.axis[1]),
        dot_product(&world, &or.axis[2]),
    ]
}

/// Transforms a world-space point into `or`'s local coordinate system by subtracting `or.origin`
/// before rotating into `or.axis`.
///
/// Inverse of [`local_point_to_world`] for any orthonormal `or.axis` regardless of translation.
pub fn world_point_to_local(world: [f32; 3], or: &OrientationR) -> [f32; 3] {
    let delta = vector_subtract(&world, &or.origin);
    world_to_local(delta, or)
}

/// Transforms a local-space point into world coordinates (`R_LocalPointToWorld`).
pub fn local_point_to_world(local: [f32; 3], or: &OrientationR) -> [f32; 3] {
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

/// Transforms a local-space direction or surface normal into world coordinates
/// (`R_LocalNormalToWorld`).
pub fn local_normal_to_world(local: [f32; 3], or: &OrientationR) -> [f32; 3] {
    [
        local[0] * or.axis[0][0] + local[1] * or.axis[1][0] + local[2] * or.axis[2][0],
        local[0] * or.axis[0][1] + local[1] * or.axis[1][1] + local[2] * or.axis[2][1],
        local[0] * or.axis[0][2] + local[1] * or.axis[1][2] + local[2] * or.axis[2][2],
    ]
}

/// Transforms a 3D model-space position through `model_matrix` and `proj_matrix`, returning
/// `(eye, clip)` coordinates (`R_TransformModelToClip`).
pub fn transform_model_to_clip(
    src: [f32; 3],
    model_matrix: &[f32; 16],
    proj_matrix: &[f32; 16],
) -> ([f32; 4], [f32; 4]) {
    let mut eye = [0.0_f32; 4];
    for (i, eye_slot) in eye.iter_mut().enumerate() {
        *eye_slot = src[0] * model_matrix[i]
            + src[1] * model_matrix[i + 4]
            + src[2] * model_matrix[i + 8]
            + model_matrix[i + 12];
    }

    let mut clip = [0.0_f32; 4];
    for (i, clip_slot) in clip.iter_mut().enumerate() {
        *clip_slot = eye[0] * proj_matrix[i]
            + eye[1] * proj_matrix[i + 4]
            + eye[2] * proj_matrix[i + 8]
            + eye[3] * proj_matrix[i + 12];
    }

    (eye, clip)
}

/// Culls a world-space bounding sphere against the four view frustum planes (`R_CullPointAndRadius`).
pub fn cull_point_and_radius(pt: [f32; 3], radius: f32, frustum: &[FrustumPlane; 4]) -> CullResult {
    let mut might_be_clipped = false;
    for plane in frustum {
        let dist = dot_product(&pt, &plane.normal) - plane.dist;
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

/// Culls a local-space bounding sphere in `or`'s coordinate frame against the four view frustum
/// planes (`R_CullLocalPointAndRadius`).
pub fn cull_local_point_and_radius(
    pt: [f32; 3],
    radius: f32,
    or: &OrientationR,
    frustum: &[FrustumPlane; 4],
) -> CullResult {
    let transformed = local_point_to_world(pt, or);
    cull_point_and_radius(transformed, radius, frustum)
}

/// Culls a local-space axis-aligned bounding box `[mins, maxs]` in `or`'s coordinate frame
/// against the four view frustum planes (`R_CullLocalBox`).
pub fn cull_local_box(
    bounds: [[f32; 3]; 2],
    or: &OrientationR,
    frustum: &[FrustumPlane; 4],
) -> CullResult {
    let transformed: [[f32; 3]; 8] = std::array::from_fn(|corner_idx| {
        let local = [
            bounds[corner_idx & 1][0],
            bounds[(corner_idx >> 1) & 1][1],
            bounds[(corner_idx >> 2) & 1][2],
        ];
        local_point_to_world(local, or)
    });

    let mut any_back = false;
    for plane in frustum {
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
