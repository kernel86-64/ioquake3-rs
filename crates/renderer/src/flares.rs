//! Lens flares and IQM skeletal model loader (`tr_flares.c`, `tr_model_iqm.c`).

use std::fmt;

use ioq3_qcommon::q_math::{dot_product, vector_normalize, vector_subtract};

use crate::frustum::{ViewParms, transform_model_to_clip};

/// Maximum number of simultaneously tracked lens flares (`MAX_FLARES`).
pub const MAX_FLARES: usize = 128;

/// Default flare distance-falloff coefficient (`FLARE_STDCOEFF` in `tr_local.h`).
pub const FLARE_STD_COEFF: f32 = 150.0;

/// Default lens flare size (`r_flareSize` default `40`).
pub const DEFAULT_FLARE_SIZE: f32 = 40.0;

/// Default lens flare fade rate in intensity-per-second (`r_flareFade` default `7`).
pub const DEFAULT_FLARE_FADE: f32 = 7.0;

/// Runtime lens-flare configuration mirroring `r_flares`, `r_flareSize`, `r_flareFade`,
/// and `r_flareCoeff` (`tr_flares.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlareConfig {
    pub enabled: bool,
    pub size: f32,
    pub fade: f32,
    pub coeff: f32,
}

impl Default for FlareConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            size: DEFAULT_FLARE_SIZE,
            fade: DEFAULT_FLARE_FADE,
            coeff: FLARE_STD_COEFF,
        }
    }
}

impl FlareConfig {
    /// Sanitize non-finite or out-of-range flare parameters to safe Quake III defaults.
    #[must_use]
    pub const fn sanitized(self) -> Self {
        let size = if self.size.is_finite() && self.size >= 0.0 {
            self.size
        } else {
            DEFAULT_FLARE_SIZE
        };
        let fade = if self.fade.is_finite() && self.fade >= 0.0 {
            self.fade
        } else {
            DEFAULT_FLARE_FADE
        };
        let coeff = if self.coeff.is_finite() && self.coeff > 0.0 {
            self.coeff
        } else {
            FLARE_STD_COEFF
        };
        Self {
            enabled: self.enabled,
            size,
            fade,
            coeff,
        }
    }
}

/// Depth tolerance in world units allowing a flare embedded on a light fixture to remain visible.
const FLARE_DEPTH_BIAS: f32 = 24.0;

/// Initial `fade_time` offset for newly added or reset flares so occluded flares start faded out.
const INITIAL_FADE_TIME: i32 = -2000;

/// Tracked lens flare state across frames (`flare_t` in `tr_flares.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Flare {
    pub origin: [f32; 3],
    pub color: [f32; 3],
    pub surface_id: usize,
    pub window_x: f32,
    pub window_y: f32,
    pub eye_z: f32,
    pub draw_intensity: f32,
    pub visible: bool,
    pub in_portal: bool,
    pub fade_time: i32,
    pub added_frame: i32,
}

/// Screen-space textured quad emitted for a visible lens flare (`RB_RenderFlare`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlareQuad {
    pub verts: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    pub color: [u8; 4],
}

/// Per-flare projection parameters captured at `add_flare` time for depth reconstruction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct FlareProjection {
    proj10: f32,
    proj11: f32,
    proj14: f32,
    window_z: f32,
}

/// Manages active lens flares, occlusion fading, and screen-space quad generation (`tr_flares.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlareManager {
    flares: Vec<Flare>,
    projections: Vec<FlareProjection>,
}

impl FlareManager {
    /// Creates an empty flare manager (`R_ClearFlares`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            flares: Vec::new(),
            projections: Vec::new(),
        }
    }

    /// Removes all tracked flares (`R_ClearFlares`).
    pub fn clear(&mut self) {
        self.flares.clear();
        self.projections.clear();
    }

    /// Returns the currently tracked flares.
    pub fn flares(&self) -> &[Flare] {
        &self.flares
    }

    /// Returns the number of currently tracked flares.
    pub fn len(&self) -> usize {
        self.flares.len()
    }

    /// Returns `true` if no flares are currently tracked.
    pub fn is_empty(&self) -> bool {
        self.flares.is_empty()
    }

    /// Projects and registers or updates a lens flare (`RB_AddFlare`).
    ///
    /// Culls flares whose surface normal faces away from the viewer, points behind the camera or
    /// outside the clip frustum / viewport, and ignores new additions once [`MAX_FLARES`] are active.
    pub fn add_flare(
        &mut self,
        surface_id: usize,
        origin: [f32; 3],
        color: [f32; 3],
        normal: Option<[f32; 3]>,
        view: &ViewParms,
        frame_count: i32,
    ) {
        let mut facing_scale = 1.0_f32;
        if let Some(n) = normal
            && (n[0] != 0.0 || n[1] != 0.0 || n[2] != 0.0)
        {
            let mut local = vector_subtract(&view.or.origin, &origin);
            let _ = vector_normalize(&mut local);
            facing_scale = dot_product(&local, &n);
            if facing_scale < 0.0 {
                return;
            }
        }

        if view.viewport_width <= 0 || view.viewport_height <= 0 {
            return;
        }

        let model_matrix = select_model_matrix(view);
        let (eye, clip) = transform_model_to_clip(origin, model_matrix, &view.projection_matrix);

        if !clip[3].is_finite() || clip[3] <= 0.0 {
            return;
        }
        for coord in &clip[0..3] {
            if !coord.is_finite() || *coord >= clip[3] || *coord <= -clip[3] {
                return;
            }
        }

        let vp_w = i32_to_f32(view.viewport_width);
        let vp_h = i32_to_f32(view.viewport_height);

        let norm_x = clip[0] / clip[3];
        let norm_y = clip[1] / clip[3];
        let window_z = (clip[2] + clip[3]) / (2.0 * clip[3]);

        // Matches R_TransformClipToWindow: `(int)(window + 0.5)` for non-negative values.
        let win_x = (f32::midpoint(1.0, norm_x) * vp_w + 0.5).floor();
        let win_y = (f32::midpoint(1.0, norm_y) * vp_h + 0.5).floor();

        if win_x < 0.0 || win_x >= vp_w || win_y < 0.0 || win_y >= vp_h {
            return;
        }

        let window_x = i32_to_f32(view.viewport_x) + win_x;
        let window_y = i32_to_f32(view.viewport_y) + win_y;
        let scaled_color = [
            color[0] * facing_scale,
            color[1] * facing_scale,
            color[2] * facing_scale,
        ];
        let proj = FlareProjection {
            proj10: view.projection_matrix[10],
            proj11: view.projection_matrix[11],
            proj14: view.projection_matrix[14],
            window_z,
        };

        if let Some(idx) = self
            .flares
            .iter()
            .position(|f| f.surface_id == surface_id && f.in_portal == view.is_portal)
        {
            let flare = &mut self.flares[idx];
            if flare.added_frame != frame_count.wrapping_sub(1) {
                flare.visible = false;
                flare.draw_intensity = 0.0;
                flare.fade_time = INITIAL_FADE_TIME;
            }
            flare.added_frame = frame_count;
            flare.origin = origin;
            flare.color = scaled_color;
            flare.window_x = window_x;
            flare.window_y = window_y;
            flare.eye_z = eye[2];
            self.projections[idx] = proj;
            return;
        }

        if self.flares.len() >= MAX_FLARES {
            return;
        }

        self.flares.push(Flare {
            origin,
            color: scaled_color,
            surface_id,
            window_x,
            window_y,
            eye_z: eye[2],
            draw_intensity: 0.0,
            visible: false,
            in_portal: view.is_portal,
            fade_time: INITIAL_FADE_TIME,
            added_frame: frame_count,
        });
        self.projections.push(proj);
    }

    /// Tests depth occlusion for flares matching `surface_id` and updates fade intensity
    /// (`RB_TestFlare`).
    ///
    /// `depth_sample` is the OpenGL depth-buffer sample in `[0.0, 1.0]`, `view_time` is the
    /// current scene time in milliseconds, and `fade_rate` corresponds to `r_flareFade`.
    pub fn update_flare_visibility(
        &mut self,
        surface_id: usize,
        depth_sample: f32,
        view_time: i32,
        fade_rate: f32,
    ) {
        let clamped_depth = depth_sample.clamp(0.0, 1.0);

        for (flare, proj) in self.flares.iter_mut().zip(self.projections.iter()) {
            if flare.surface_id != surface_id {
                continue;
            }

            let is_visible = if proj.proj11.abs() > f32::EPSILON {
                let denom = (2.0 * clamped_depth - 1.0) * proj.proj11 - proj.proj10;
                let screen_z = if denom.abs() > f32::EPSILON {
                    proj.proj14 / denom
                } else if proj.proj14 < 0.0 {
                    f32::NEG_INFINITY
                } else {
                    f32::INFINITY
                };
                (-flare.eye_z - -screen_z) < FLARE_DEPTH_BIAS
            } else {
                clamped_depth >= proj.window_z
            };

            let fade = if is_visible {
                if !flare.visible {
                    flare.visible = true;
                    flare.fade_time = view_time.saturating_sub(1);
                }
                let elapsed_ms = i32_to_f32(view_time.saturating_sub(flare.fade_time));
                (elapsed_ms / 1000.0) * fade_rate
            } else {
                if flare.visible {
                    flare.visible = false;
                    flare.fade_time = view_time.saturating_sub(1);
                }
                let elapsed_ms = i32_to_f32(view_time.saturating_sub(flare.fade_time));
                1.0 - (elapsed_ms / 1000.0) * fade_rate
            };

            flare.draw_intensity = fade.clamp(0.0, 1.0);
        }
    }

    /// Generates screen-space textured quads for all flares with positive `draw_intensity`
    /// (`RB_RenderFlare`).
    ///
    /// `flare_size` corresponds to `r_flareSize` (default 40), `flare_fade` is the distance
    /// falloff coefficient (`r_flareCoeff`, falling back to [`FLARE_STD_COEFF`] when `<= 0.0`),
    /// and `view_height` scales the flare quad proportionally to the viewport height.
    pub fn build_flare_quads(
        &self,
        flare_size: f32,
        flare_fade: f32,
        view_height: f32,
    ) -> Vec<FlareQuad> {
        if view_height <= 0.0 {
            return Vec::new();
        }

        let coeff = if flare_fade > 0.0 {
            flare_fade
        } else {
            FLARE_STD_COEFF
        };
        let sqrt_coeff = coeff.sqrt();
        // Matches `viewportWidth * (r_flareSize / 640 + 8 / distance)` at standard 4:3 aspect.
        let effective_width = view_height * (4.0 / 3.0);

        let mut quads = Vec::new();
        for flare in &self.flares {
            if flare.draw_intensity <= 0.0 {
                continue;
            }

            let distance = if flare.eye_z > -1.0 {
                1.0
            } else {
                -flare.eye_z
            };

            let size = effective_width * (flare_size / 640.0 + 8.0 / distance);
            let factor = distance + size * sqrt_coeff;
            let intensity = if factor > 0.0 {
                coeff * size * size / (factor * factor)
            } else {
                0.0
            };

            let scale = flare.draw_intensity * intensity;
            let color = [
                f32_to_u8_clamped(flare.color[0] * scale * 255.0),
                f32_to_u8_clamped(flare.color[1] * scale * 255.0),
                f32_to_u8_clamped(flare.color[2] * scale * 255.0),
                255,
            ];

            let verts = [
                [flare.window_x - size, flare.window_y - size, 0.0],
                [flare.window_x - size, flare.window_y + size, 0.0],
                [flare.window_x + size, flare.window_y + size, 0.0],
                [flare.window_x + size, flare.window_y - size, 0.0],
            ];
            let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];

            quads.push(FlareQuad { verts, uv, color });
        }

        quads
    }

    /// Removes flares that were not added in the current or previous frame (`RB_RenderFlares`).
    pub fn prune_stale(&mut self, frame_count: i32) {
        let min_frame = frame_count.saturating_sub(1);
        let mut keep_idx = 0;
        for idx in 0..self.flares.len() {
            if self.flares[idx].added_frame >= min_frame {
                if keep_idx != idx {
                    self.flares[keep_idx] = self.flares[idx];
                    self.projections[keep_idx] = self.projections[idx];
                }
                keep_idx += 1;
            }
        }
        self.flares.truncate(keep_idx);
        self.projections.truncate(keep_idx);
    }
}

fn select_model_matrix(view: &ViewParms) -> &[f32; 16] {
    if view.world.model_matrix.iter().any(|&v| v != 0.0) {
        &view.world.model_matrix
    } else {
        &view.or.model_matrix
    }
}

// ============================================================================
// IQM skeletal model parser (`iqm.h`, `tr_model_iqm.c`)
// ============================================================================

/// 16-byte magic header for IQM binary files (`IQM_MAGIC` + NUL terminator).
pub const IQM_MAGIC: &[u8; 16] = b"INTERQUAKEMODEL\0";

/// Supported IQM binary format version (`IQM_VERSION`).
pub const IQM_VERSION: u32 = 2;

/// Maximum joint count enforced by ioquake3 (`IQM_MAX_JOINTS`).
pub const IQM_MAX_JOINTS: usize = 128;

// IQM vertex array types (`iqm.h`)
pub const IQM_POSITION: u32 = 0;
pub const IQM_TEXCOORD: u32 = 1;
pub const IQM_NORMAL: u32 = 2;
pub const IQM_TANGENT: u32 = 3;
pub const IQM_BLENDINDEXES: u32 = 4;
pub const IQM_BLENDWEIGHTS: u32 = 5;
pub const IQM_COLOR: u32 = 6;
pub const IQM_CUSTOM: u32 = 0x10;

// IQM vertex array element formats (`iqm.h`)
pub const IQM_BYTE: u32 = 0;
pub const IQM_UBYTE: u32 = 1;
pub const IQM_SHORT: u32 = 2;
pub const IQM_USHORT: u32 = 3;
pub const IQM_INT: u32 = 4;
pub const IQM_UINT: u32 = 5;
pub const IQM_HALF: u32 = 6;
pub const IQM_FLOAT: u32 = 7;
pub const IQM_DOUBLE: u32 = 8;

const IQM_HEADER_SIZE: usize = 124;
const IQM_MESH_SIZE: usize = 24;
const IQM_VERTEXARRAY_SIZE: usize = 20;
const IQM_TRIANGLE_SIZE: usize = 12;
const IQM_JOINT_SIZE: usize = 48;
const IQM_POSE_SIZE: usize = 88;
const IQM_BOUNDS_SIZE: usize = 32;
const IQM_MAX_FILESIZE: usize = 16 << 20;

/// Errors returned when parsing an IQM binary buffer (`R_LoadIQM`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IqmError {
    /// Input buffer is too small to contain the expected header or section.
    UnexpectedEof { context: &'static str },
    /// Header magic does not match `INTERQUAKEMODEL\0`.
    InvalidMagic,
    /// Header version does not match [`IQM_VERSION`] (`2`).
    UnsupportedVersion { found: u32 },
    /// Declared file size is smaller than the header, exceeds `bytes.len()`, or exceeds 16 MiB.
    InvalidFileSize { declared: u32, available: usize },
    /// Joint count exceeds [`IQM_MAX_JOINTS`] (`128`).
    TooManyJoints { count: u32 },
    /// Pose count is neither zero nor equal to joint count.
    PoseJointMismatch { poses: u32, joints: u32 },
    /// A required vertex array (`IQM_POSITION`, `IQM_TEXCOORD`, or `IQM_NORMAL`) is missing.
    MissingVertexArray { kind: &'static str },
    /// A vertex array has an unsupported element format or invalid component size.
    InvalidVertexArray {
        array_type: u32,
        format: u32,
        size: u32,
    },
    /// A section offset/range or string offset is out of bounds or overflows.
    OutOfBounds { context: &'static str },
    /// A joint specifies an invalid parent index (must be `-1` or `< num_joints`).
    InvalidJointParent { joint: usize, parent: i32 },
    /// A triangle references a vertex index `>= num_vertices`.
    InvalidTriangleIndex {
        triangle: usize,
        vertex: u32,
        num_vertices: u32,
    },
}

impl fmt::Display for IqmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof { context } => write!(f, "unexpected EOF while reading {context}"),
            Self::InvalidMagic => write!(f, "invalid IQM magic header"),
            Self::UnsupportedVersion { found } => {
                write!(
                    f,
                    "unsupported IQM version {found} (expected {IQM_VERSION})"
                )
            }
            Self::InvalidFileSize {
                declared,
                available,
            } => write!(
                f,
                "invalid IQM filesize {declared} for {available}-byte buffer"
            ),
            Self::TooManyJoints { count } => {
                write!(f, "IQM joint count {count} exceeds limit {IQM_MAX_JOINTS}")
            }
            Self::PoseJointMismatch { poses, joints } => {
                write!(f, "IQM has {poses} poses for {joints} joints")
            }
            Self::MissingVertexArray { kind } => {
                write!(f, "IQM model is missing required {kind} vertex array")
            }
            Self::InvalidVertexArray {
                array_type,
                format,
                size,
            } => write!(
                f,
                "invalid IQM vertex array (type={array_type}, format={format}, size={size})"
            ),
            Self::OutOfBounds { context } => write!(f, "IQM {context} out of bounds"),
            Self::InvalidJointParent { joint, parent } => {
                write!(f, "IQM joint {joint} has invalid parent index {parent}")
            }
            Self::InvalidTriangleIndex {
                triangle,
                vertex,
                num_vertices,
            } => write!(
                f,
                "IQM triangle {triangle} references vertex {vertex} (num_vertices={num_vertices})"
            ),
        }
    }
}

impl std::error::Error for IqmError {}

/// Single skeletal joint in bind pose (`iqmJoint_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct IqmJoint {
    pub name: String,
    pub parent: i32,
    pub translate: [f32; 3],
    pub rotate: [f32; 4],
    pub scale: [f32; 3],
}

/// Sub-mesh surface descriptor (`iqmMesh_t`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IqmMesh {
    pub name: String,
    pub material: String,
    pub first_vertex: u32,
    pub num_vertices: u32,
    pub first_triangle: u32,
    pub num_triangles: u32,
}

/// Parsed IQM v2 skeletal model (`iqmHeader_t` and child sections).
#[derive(Clone, Debug, PartialEq)]
pub struct IqmModel {
    pub version: u32,
    pub meshes: Vec<IqmMesh>,
    pub joints: Vec<IqmJoint>,
    pub positions: Vec<[f32; 3]>,
    pub texcoords: Vec<[f32; 2]>,
    pub normals: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub num_frames: u32,
}

#[derive(Clone, Copy, Debug)]
struct IqmHeader {
    version: u32,
    filesize: usize,
    num_text: usize,
    ofs_text: usize,
    num_meshes: usize,
    ofs_meshes: usize,
    num_vertexarrays: usize,
    num_vertexes: u32,
    ofs_vertexarrays: usize,
    num_triangles: u32,
    ofs_triangles: usize,
    num_joints: usize,
    ofs_joints: usize,
    num_poses: usize,
    ofs_poses: usize,
    num_frames: u32,
    num_framechannels: usize,
    ofs_frames: usize,
    ofs_bounds: usize,
}

struct VertexArrays {
    positions: Vec<[f32; 3]>,
    texcoords: Vec<[f32; 2]>,
    normals: Vec<[f32; 3]>,
}

impl IqmModel {
    /// Parses and validates an IQM v2 binary buffer (`R_LoadIQM`).
    ///
    /// # Errors
    /// Returns [`IqmError`] if the magic header, version, declared file size, vertex arrays,
    /// triangles, meshes, joints, poses, or bounds fail validation or extend out of bounds.
    pub fn parse(bytes: &[u8]) -> Result<Self, IqmError> {
        let header = parse_header(bytes)?;
        let data = bytes
            .get(..header.filesize)
            .ok_or(IqmError::UnexpectedEof {
                context: "iqm payload",
            })?;

        let text = if header.num_text > 0 {
            let text_end =
                check_range(header.filesize, header.ofs_text, header.num_text, 1, "text")?;
            data.get(header.ofs_text..text_end)
                .ok_or(IqmError::OutOfBounds { context: "text" })?
        } else {
            &[]
        };

        let (meshes, positions, texcoords, normals, triangles) = if header.num_meshes > 0 {
            let arrays = parse_vertex_arrays(data, &header)?;
            let tris = parse_triangles(data, &header)?;
            let parsed_meshes = parse_meshes(data, &header, text)?;
            (
                parsed_meshes,
                arrays.positions,
                arrays.texcoords,
                arrays.normals,
                tris,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        };

        if header.num_poses != header.num_joints && header.num_poses != 0 {
            return Err(IqmError::PoseJointMismatch {
                poses: u32::try_from(header.num_poses).unwrap_or(u32::MAX),
                joints: u32::try_from(header.num_joints).unwrap_or(u32::MAX),
            });
        }

        let joints = if header.num_joints > 0 {
            parse_joints(data, &header, text)?
        } else {
            Vec::new()
        };

        validate_poses_and_bounds(&header)?;

        Ok(Self {
            version: header.version,
            meshes,
            joints,
            positions,
            texcoords,
            normals,
            triangles,
            num_frames: header.num_frames,
        })
    }
}

/// Computes a row-major 3x4 affine matrix from translation, quaternion rotation, and scale
/// (`JointToMatrix` in `tr_model_iqm.c`).
///
/// `rotate` is stored as `[x, y, z, w]` (scalar-last, matching the IQM specification).
#[must_use]
pub fn joint_matrix(translate: [f32; 3], rotate: [f32; 4], scale: [f32; 3]) -> [f32; 12] {
    let xx = 2.0 * rotate[0] * rotate[0];
    let yy = 2.0 * rotate[1] * rotate[1];
    let zz = 2.0 * rotate[2] * rotate[2];
    let xy = 2.0 * rotate[0] * rotate[1];
    let xz = 2.0 * rotate[0] * rotate[2];
    let yz = 2.0 * rotate[1] * rotate[2];
    let wx = 2.0 * rotate[3] * rotate[0];
    let wy = 2.0 * rotate[3] * rotate[1];
    let wz = 2.0 * rotate[3] * rotate[2];

    [
        scale[0] * (1.0 - (yy + zz)),
        scale[0] * (xy - wz),
        scale[0] * (xz + wy),
        translate[0],
        scale[1] * (xy + wz),
        scale[1] * (1.0 - (xx + zz)),
        scale[1] * (yz - wx),
        translate[1],
        scale[2] * (xz - wy),
        scale[2] * (yz + wx),
        scale[2] * (1.0 - (xx + yy)),
        translate[2],
    ]
}

fn parse_header(bytes: &[u8]) -> Result<IqmHeader, IqmError> {
    if bytes.len() < IQM_HEADER_SIZE {
        return Err(IqmError::UnexpectedEof {
            context: "iqm header",
        });
    }

    let magic = bytes.get(0..16).ok_or(IqmError::UnexpectedEof {
        context: "iqm magic",
    })?;
    if magic != IQM_MAGIC {
        return Err(IqmError::InvalidMagic);
    }

    let version = read_u32(bytes, 16)?;
    if version != IQM_VERSION {
        return Err(IqmError::UnsupportedVersion { found: version });
    }

    let raw_filesize = read_u32(bytes, 20)?;
    let filesize = usize::try_from(raw_filesize)
        .ok()
        .ok_or(IqmError::InvalidFileSize {
            declared: raw_filesize,
            available: bytes.len(),
        })?;
    if filesize < IQM_HEADER_SIZE || filesize > bytes.len() || filesize > IQM_MAX_FILESIZE {
        return Err(IqmError::InvalidFileSize {
            declared: raw_filesize,
            available: bytes.len(),
        });
    }

    let num_text = u32_to_usize(read_u32(bytes, 28)?, "num_text")?;
    let ofs_text = u32_to_usize(read_u32(bytes, 32)?, "ofs_text")?;
    let num_meshes = u32_to_usize(read_u32(bytes, 36)?, "num_meshes")?;
    let ofs_meshes = u32_to_usize(read_u32(bytes, 40)?, "ofs_meshes")?;
    let num_vertexarrays = u32_to_usize(read_u32(bytes, 44)?, "num_vertexarrays")?;
    let num_vertexes = read_u32(bytes, 48)?;
    let ofs_vertexarrays = u32_to_usize(read_u32(bytes, 52)?, "ofs_vertexarrays")?;
    let num_triangles = read_u32(bytes, 56)?;
    let ofs_triangles = u32_to_usize(read_u32(bytes, 60)?, "ofs_triangles")?;
    // bytes[64..68] is ofs_adjacency (unused by R_LoadIQM)
    let raw_num_joints = read_u32(bytes, 68)?;
    let num_joints = u32_to_usize(raw_num_joints, "num_joints")?;
    if num_joints > IQM_MAX_JOINTS {
        return Err(IqmError::TooManyJoints {
            count: raw_num_joints,
        });
    }
    let ofs_joints = u32_to_usize(read_u32(bytes, 72)?, "ofs_joints")?;
    let num_poses = u32_to_usize(read_u32(bytes, 76)?, "num_poses")?;
    let ofs_poses = u32_to_usize(read_u32(bytes, 80)?, "ofs_poses")?;
    // bytes[84..92] are num_anims, ofs_anims
    let num_frames = read_u32(bytes, 92)?;
    let num_framechannels = u32_to_usize(read_u32(bytes, 96)?, "num_framechannels")?;
    let ofs_frames = u32_to_usize(read_u32(bytes, 100)?, "ofs_frames")?;
    let ofs_bounds = u32_to_usize(read_u32(bytes, 104)?, "ofs_bounds")?;

    Ok(IqmHeader {
        version,
        filesize,
        num_text,
        ofs_text,
        num_meshes,
        ofs_meshes,
        num_vertexarrays,
        num_vertexes,
        ofs_vertexarrays,
        num_triangles,
        ofs_triangles,
        num_joints,
        ofs_joints,
        num_poses,
        ofs_poses,
        num_frames,
        num_framechannels,
        ofs_frames,
        ofs_bounds,
    })
}

fn validate_vertex_array_descriptor(
    header: &IqmHeader,
    num_verts: usize,
    array_type: u32,
    format: u32,
    size: u32,
    offset: usize,
) -> Result<(), IqmError> {
    let invalid = || IqmError::InvalidVertexArray {
        array_type,
        format,
        size,
    };

    if size == 0 || size > 4 {
        return Err(invalid());
    }

    let elem_bytes = match format {
        IQM_BYTE | IQM_UBYTE => 1_usize,
        IQM_INT | IQM_UINT | IQM_FLOAT => 4_usize,
        _ => return Err(invalid()),
    };

    let size_usize = u32_to_usize(size, "vertexarray size")?;
    let total_elems = num_verts
        .checked_mul(size_usize)
        .ok_or(IqmError::OutOfBounds {
            context: "vertexarray element count",
        })?;
    let _ = check_range(
        header.filesize,
        offset,
        total_elems,
        elem_bytes,
        "vertexarray data",
    )?;

    let type_valid = match array_type {
        IQM_POSITION | IQM_NORMAL => format == IQM_FLOAT && size == 3,
        IQM_TEXCOORD => format == IQM_FLOAT && size == 2,
        IQM_TANGENT => format == IQM_FLOAT && size == 4,
        IQM_BLENDINDEXES => (format == IQM_INT || format == IQM_UBYTE) && size == 4,
        IQM_BLENDWEIGHTS => (format == IQM_FLOAT || format == IQM_UBYTE) && size == 4,
        IQM_COLOR => format == IQM_UBYTE && size == 4,
        _ => true,
    };
    if !type_valid {
        return Err(invalid());
    }
    Ok(())
}

fn parse_vertex_arrays(data: &[u8], header: &IqmHeader) -> Result<VertexArrays, IqmError> {
    let _ = check_range(
        header.filesize,
        header.ofs_vertexarrays,
        header.num_vertexarrays,
        IQM_VERTEXARRAY_SIZE,
        "vertexarrays",
    )?;

    let num_verts = u32_to_usize(header.num_vertexes, "num_vertexes")?;
    let mut pos_offset: Option<usize> = None;
    let mut uv_offset: Option<usize> = None;
    let mut nrm_offset: Option<usize> = None;

    for i in 0..header.num_vertexarrays {
        let base = header.ofs_vertexarrays + i * IQM_VERTEXARRAY_SIZE;
        let array_type = read_u32(data, base)?;
        // base + 4 is flags
        let format = read_u32(data, base + 8)?;
        let size = read_u32(data, base + 12)?;
        let offset = u32_to_usize(read_u32(data, base + 16)?, "vertexarray offset")?;

        validate_vertex_array_descriptor(header, num_verts, array_type, format, size, offset)?;

        match array_type {
            IQM_POSITION => pos_offset = Some(offset),
            IQM_TEXCOORD => uv_offset = Some(offset),
            IQM_NORMAL => nrm_offset = Some(offset),
            _ => {}
        }
    }

    let Some(pos_ofs) = pos_offset else {
        return Err(IqmError::MissingVertexArray {
            kind: "IQM_POSITION",
        });
    };
    let Some(uv_ofs) = uv_offset else {
        return Err(IqmError::MissingVertexArray {
            kind: "IQM_TEXCOORD",
        });
    };
    let Some(nrm_ofs) = nrm_offset else {
        return Err(IqmError::MissingVertexArray { kind: "IQM_NORMAL" });
    };

    let mut positions = Vec::with_capacity(num_verts);
    let mut texcoords = Vec::with_capacity(num_verts);
    let mut normals = Vec::with_capacity(num_verts);
    for i in 0..num_verts {
        positions.push(read_vec3(data, pos_ofs + i * 12)?);
        texcoords.push(read_vec2(data, uv_ofs + i * 8)?);
        normals.push(read_vec3(data, nrm_ofs + i * 12)?);
    }

    Ok(VertexArrays {
        positions,
        texcoords,
        normals,
    })
}

fn parse_triangles(data: &[u8], header: &IqmHeader) -> Result<Vec<[u32; 3]>, IqmError> {
    let num_tris = u32_to_usize(header.num_triangles, "num_triangles")?;
    let _ = check_range(
        header.filesize,
        header.ofs_triangles,
        num_tris,
        IQM_TRIANGLE_SIZE,
        "triangles",
    )?;

    let mut triangles = Vec::with_capacity(num_tris);
    for i in 0..num_tris {
        let base = header.ofs_triangles + i * IQM_TRIANGLE_SIZE;
        let v0 = read_u32(data, base)?;
        let v1 = read_u32(data, base + 4)?;
        let v2 = read_u32(data, base + 8)?;

        for vertex in [v0, v1, v2] {
            if vertex >= header.num_vertexes {
                return Err(IqmError::InvalidTriangleIndex {
                    triangle: i,
                    vertex,
                    num_vertices: header.num_vertexes,
                });
            }
        }
        triangles.push([v0, v1, v2]);
    }

    Ok(triangles)
}

fn parse_meshes(data: &[u8], header: &IqmHeader, text: &[u8]) -> Result<Vec<IqmMesh>, IqmError> {
    let _ = check_range(
        header.filesize,
        header.ofs_meshes,
        header.num_meshes,
        IQM_MESH_SIZE,
        "meshes",
    )?;

    let mut meshes = Vec::with_capacity(header.num_meshes);
    for i in 0..header.num_meshes {
        let base = header.ofs_meshes + i * IQM_MESH_SIZE;
        let name_ofs = read_u32(data, base)?;
        let material_ofs = read_u32(data, base + 4)?;
        let first_vertex = read_u32(data, base + 8)?;
        let num_vertices = read_u32(data, base + 12)?;
        let first_triangle = read_u32(data, base + 16)?;
        let num_triangles = read_u32(data, base + 20)?;

        let vert_end = first_vertex
            .checked_add(num_vertices)
            .ok_or(IqmError::OutOfBounds {
                context: "mesh vertex range",
            })?;
        let tri_end = first_triangle
            .checked_add(num_triangles)
            .ok_or(IqmError::OutOfBounds {
                context: "mesh triangle range",
            })?;

        if first_vertex >= header.num_vertexes
            || vert_end > header.num_vertexes
            || first_triangle >= header.num_triangles
            || tri_end > header.num_triangles
        {
            return Err(IqmError::OutOfBounds {
                context: "mesh geometry range",
            });
        }

        let name = read_text_string(text, name_ofs, "mesh name")?;
        let material = read_text_string(text, material_ofs, "mesh material")?;

        meshes.push(IqmMesh {
            name,
            material,
            first_vertex,
            num_vertices,
            first_triangle,
            num_triangles,
        });
    }

    Ok(meshes)
}

fn parse_joints(data: &[u8], header: &IqmHeader, text: &[u8]) -> Result<Vec<IqmJoint>, IqmError> {
    let _ = check_range(
        header.filesize,
        header.ofs_joints,
        header.num_joints,
        IQM_JOINT_SIZE,
        "joints",
    )?;

    let num_joints_i32 = i32::try_from(header.num_joints)
        .ok()
        .ok_or(IqmError::OutOfBounds {
            context: "joint count",
        })?;

    let mut joints = Vec::with_capacity(header.num_joints);
    for i in 0..header.num_joints {
        let base = header.ofs_joints + i * IQM_JOINT_SIZE;
        let name_ofs = read_u32(data, base)?;
        let parent = read_i32(data, base + 4)?;
        let translate = read_vec3(data, base + 8)?;
        let rotate = read_vec4(data, base + 20)?;
        let scale = read_vec3(data, base + 36)?;

        if parent < -1 || parent >= num_joints_i32 {
            return Err(IqmError::InvalidJointParent { joint: i, parent });
        }

        let name = read_text_string(text, name_ofs, "joint name")?;
        joints.push(IqmJoint {
            name,
            parent,
            translate,
            rotate,
            scale,
        });
    }

    Ok(joints)
}

fn validate_poses_and_bounds(header: &IqmHeader) -> Result<(), IqmError> {
    if header.num_poses > 0 {
        let _ = check_range(
            header.filesize,
            header.ofs_poses,
            header.num_poses,
            IQM_POSE_SIZE,
            "poses",
        )?;

        if header.num_frames > 0 && header.num_framechannels > 0 {
            let frames = u32_to_usize(header.num_frames, "num_frames")?;
            let total_channels =
                frames
                    .checked_mul(header.num_framechannels)
                    .ok_or(IqmError::OutOfBounds {
                        context: "frame data count",
                    })?;
            let _ = check_range(
                header.filesize,
                header.ofs_frames,
                total_channels,
                2,
                "frames",
            )?;
        }
    }

    if header.ofs_bounds > 0 {
        let frames = u32_to_usize(header.num_frames, "num_frames")?;
        let _ = check_range(
            header.filesize,
            header.ofs_bounds,
            frames,
            IQM_BOUNDS_SIZE,
            "bounds",
        )?;
    }

    Ok(())
}

fn check_range(
    filesize: usize,
    offset: usize,
    count: usize,
    elem_size: usize,
    context: &'static str,
) -> Result<usize, IqmError> {
    if count == 0 || offset == 0 || offset > filesize {
        return Err(IqmError::OutOfBounds { context });
    }
    let byte_len = count
        .checked_mul(elem_size)
        .ok_or(IqmError::OutOfBounds { context })?;
    let end = offset
        .checked_add(byte_len)
        .ok_or(IqmError::OutOfBounds { context })?;
    if end > filesize {
        return Err(IqmError::OutOfBounds { context });
    }
    Ok(end)
}

fn u32_to_usize(value: u32, context: &'static str) -> Result<usize, IqmError> {
    usize::try_from(value)
        .ok()
        .ok_or(IqmError::OutOfBounds { context })
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, IqmError> {
    let end = offset
        .checked_add(4)
        .ok_or(IqmError::OutOfBounds { context: "u32" })?;
    let slice: [u8; 4] = bytes
        .get(offset..end)
        .and_then(|s| s.try_into().ok())
        .ok_or(IqmError::UnexpectedEof { context: "u32" })?;
    Ok(u32::from_le_bytes(slice))
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32, IqmError> {
    let end = offset
        .checked_add(4)
        .ok_or(IqmError::OutOfBounds { context: "i32" })?;
    let slice: [u8; 4] = bytes
        .get(offset..end)
        .and_then(|s| s.try_into().ok())
        .ok_or(IqmError::UnexpectedEof { context: "i32" })?;
    Ok(i32::from_le_bytes(slice))
}

fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, IqmError> {
    let end = offset
        .checked_add(4)
        .ok_or(IqmError::OutOfBounds { context: "f32" })?;
    let slice: [u8; 4] = bytes
        .get(offset..end)
        .and_then(|s| s.try_into().ok())
        .ok_or(IqmError::UnexpectedEof { context: "f32" })?;
    Ok(f32::from_le_bytes(slice))
}

fn read_vec2(bytes: &[u8], offset: usize) -> Result<[f32; 2], IqmError> {
    Ok([read_f32(bytes, offset)?, read_f32(bytes, offset + 4)?])
}

fn read_vec3(bytes: &[u8], offset: usize) -> Result<[f32; 3], IqmError> {
    Ok([
        read_f32(bytes, offset)?,
        read_f32(bytes, offset + 4)?,
        read_f32(bytes, offset + 8)?,
    ])
}

fn read_vec4(bytes: &[u8], offset: usize) -> Result<[f32; 4], IqmError> {
    Ok([
        read_f32(bytes, offset)?,
        read_f32(bytes, offset + 4)?,
        read_f32(bytes, offset + 8)?,
        read_f32(bytes, offset + 12)?,
    ])
}

fn read_text_string(text: &[u8], offset: u32, context: &'static str) -> Result<String, IqmError> {
    let start = u32_to_usize(offset, context)?;
    let tail = text.get(start..).ok_or(IqmError::OutOfBounds { context })?;
    let len = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    Ok(String::from_utf8_lossy(&tail[..len]).into_owned())
}

/// Converts any `i32` to `f32` with exact IEEE-754 rounding without using an `as` cast.
fn i32_to_f32(value: i32) -> f32 {
    let bytes = value.to_le_bytes();
    let lo = u16::from_le_bytes([bytes[0], bytes[1]]);
    let hi = i16::from_le_bytes([bytes[2], bytes[3]]);
    f32::from(hi) * 65536.0 + f32::from(lo)
}

/// Truncates a float clamped to `[0.0, 255.0]` into a `u8` without using an `as` cast.
fn f32_to_u8_clamped(value: f32) -> u8 {
    if value.is_nan() || value < 1.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    let bits = value.to_bits();
    let exp = ((bits >> 23) & 0xff).saturating_sub(127);
    let mantissa = (bits & 0x007f_ffff) | 0x0080_0000;
    let shift = 23_u32.saturating_sub(exp);
    u8::try_from(mantissa >> shift).unwrap_or(255)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i32_to_f32_matches_exact_boundaries() {
        let cases: &[(i32, f32)] = &[
            (0, 0.0),
            (1, 1.0),
            (-1, -1.0),
            (640, 640.0),
            (-2000, -2000.0),
            (65_535, 65_535.0),
            (65_536, 65_536.0),
            (-65_536, -65_536.0),
            (16_777_216, 16_777_216.0),
            (i32::MAX, 2_147_483_648.0),
            (i32::MIN, -2_147_483_648.0),
        ];
        for &(input, expected) in cases {
            assert_eq!(
                i32_to_f32(input).to_bits(),
                expected.to_bits(),
                "i32_to_f32({input}) bit pattern mismatch"
            );
        }
    }

    #[test]
    fn f32_to_u8_clamped_handles_range_and_non_finite() {
        let cases: &[(f32, u8)] = &[
            (f32::NAN, 0),
            (f32::NEG_INFINITY, 0),
            (-10.0, 0),
            (0.0, 0),
            (0.9999, 0),
            (1.0, 1),
            (1.9999, 1),
            (127.5, 127),
            (128.0, 128),
            (254.999, 254),
            (255.0, 255),
            (300.0, 255),
            (f32::INFINITY, 255),
        ];
        for &(input, expected) in cases {
            assert_eq!(
                f32_to_u8_clamped(input),
                expected,
                "f32_to_u8_clamped({input}) mismatch"
            );
        }
    }

    #[test]
    fn check_range_rejects_zero_and_overflow() {
        assert_eq!(
            check_range(256, 128, 0, 4, "zero"),
            Err(IqmError::OutOfBounds { context: "zero" }),
            "zero count must be rejected"
        );
        assert_eq!(
            check_range(256, 0, 1, 4, "zero_ofs"),
            Err(IqmError::OutOfBounds {
                context: "zero_ofs"
            }),
            "zero offset must be rejected"
        );
        assert_eq!(
            check_range(256, 128, usize::MAX, 4, "mul_ovf"),
            Err(IqmError::OutOfBounds { context: "mul_ovf" }),
            "multiplication overflow must be rejected"
        );
        assert_eq!(
            check_range(256, 252, 2, 4, "past_end"),
            Err(IqmError::OutOfBounds {
                context: "past_end"
            }),
            "range past filesize must be rejected"
        );
        assert_eq!(
            check_range(256, 128, 32, 4, "exact_fit"),
            Ok(256),
            "exact fit at end of file should succeed"
        );
    }
}
