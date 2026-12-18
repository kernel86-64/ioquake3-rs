//! Skeletal MDR animation loader, bone skinning, and MD3/MDR mesh LOD
//! (`code/renderergl1/tr_animation.c`, `tr_mesh.c`, `tr_model.c`, `code/qcommon/qfiles.h`).

use std::fmt;

use ioq3_qcommon::q_math::{
    dot_product, vector_add, vector_length, vector_length_squared, vector_normalize,
    vector_subtract,
};

use crate::frustum::{CullResult, FrustumPlane, ViewParms};
use crate::types::Orientation;
use crate::world::WorldFog;

/// MDR binary file magic (`"RDM5"`, `('5' << 24) + ('M' << 16) + ('D' << 8) + 'R'`).
pub const MDR_IDENT: [u8; 4] = *b"RDM5";

/// Supported MDR binary format version (`MDR_VERSION`).
pub const MDR_VERSION: i32 = 2;

/// Maximum number of bones supported per MDR skeleton (`MDR_MAX_BONES`).
pub const MDR_MAX_BONES: usize = 128;

/// Maximum number of LOD levels supported per MDR model.
pub const MDR_MAX_LODS: usize = 4;

/// Bit width of compressed bone translation X (`MC_BITS_X` in `tr_local.h`).
pub const MC_BITS_X: u32 = 16;

/// Bit width of compressed bone translation Y (`MC_BITS_Y` in `tr_local.h`).
pub const MC_BITS_Y: u32 = 16;

/// Bit width of compressed bone translation Z (`MC_BITS_Z` in `tr_local.h`).
pub const MC_BITS_Z: u32 = 16;

/// Bit width of each compressed 3x3 bone basis component (`MC_BITS_VECT` in `tr_local.h`).
pub const MC_BITS_VECT: u32 = 16;

/// Byte length of a single compressed bone matrix (`mdrCompBone_t::Comp[24]`).
pub const MC_COMP_BYTES: usize = 24;

/// Fixed-point dequantization scale for compressed bone X translation (`MC_SCALE_X`).
pub const MC_SCALE_X: f32 = 1.0 / 64.0;

/// Fixed-point dequantization scale for compressed bone Y translation (`MC_SCALE_Y`).
pub const MC_SCALE_Y: f32 = 1.0 / 64.0;

/// Fixed-point dequantization scale for compressed bone Z translation (`MC_SCALE_Z`).
pub const MC_SCALE_Z: f32 = 1.0 / 64.0;

/// Fixed-point dequantization scale for compressed 3x3 basis entries (`MC_SCALE_VECT`).
///
/// Equals `1.0 / ((1 << (MC_BITS_VECT - 1)) - 2) = 1.0 / 32766.0` from `tr_animation.c`.
pub const MC_SCALE_VECT: f32 = 1.0 / 32_766.0;

const _: () = assert!(
    ((1_u32 << (MC_BITS_VECT - 1)) - 2) == 32_766,
    "MC_SCALE_VECT denominator must match (1 << (MC_BITS_VECT - 1)) - 2"
);

/// Maximum `MAX_QPATH` string length in MDR binary headers and surfaces.
const MAX_QPATH: usize = 64;

/// Maximum frame name length in uncompressed `mdrFrame_t`.
const MDR_FRAME_NAME_LEN: usize = 16;

/// Maximum tag name length in `mdrTag_t`.
const MDR_TAG_NAME_LEN: usize = 32;

/// Byte length of `mdrHeader_t`.
const MDR_HEADER_SIZE: usize = 104;

/// Byte length of fixed fields preceding `bones` in uncompressed `mdrFrame_t`.
const MDR_FRAME_BASE_SIZE: usize = 56;

/// Byte length of fixed fields preceding `bones` in compressed `mdrCompFrame_t`.
const MDR_COMP_FRAME_BASE_SIZE: usize = 40;

/// Byte length of an uncompressed `mdrBone_t` (`float matrix[3][4]`).
const MDR_BONE_SIZE: usize = 48;

/// Byte length of `mdrLOD_t`.
const MDR_LOD_HEADER_SIZE: usize = 12;

/// Byte length of `mdrSurface_t`.
const MDR_SURFACE_HEADER_SIZE: usize = 168;

/// Byte length of fixed fields preceding `weights` in `mdrVertex_t`.
const MDR_VERTEX_BASE_SIZE: usize = 24;

/// Byte length of `mdrWeight_t`.
const MDR_WEIGHT_SIZE: usize = 20;

/// Byte length of `mdrTriangle_t`.
const MDR_TRIANGLE_SIZE: usize = 12;

/// Byte length of `mdrTag_t`.
const MDR_TAG_SIZE: usize = 36;

/// Maximum vertices per surface enforced by `R_LoadMDR` (`SHADER_MAX_VERTEXES`).
const SHADER_MAX_VERTEXES: usize = 1000;

/// Maximum triangle indices per surface enforced by `R_LoadMDR` (`SHADER_MAX_INDEXES`).
const SHADER_MAX_INDEXES: usize = 6 * SHADER_MAX_VERTEXES;

/// Upper clamp applied to `r_lodscale` in `R_ComputeLOD` (`tr_mesh.c`).
const MAX_LOD_SCALE: f32 = 20.0;

/// Tolerance used to detect scaled (non-normalized) entity axes in `cull_model_bounds`.
const AXIS_NORMALIZED_TOLERANCE: f32 = 1e-3;

/// Errors returned when parsing a binary Raven MDR model (`R_LoadMDR`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MdrError {
    /// Header magic bytes do not match [`MDR_IDENT`] (`"RDM5"`).
    InvalidIdent,
    /// Header version does not match [`MDR_VERSION`] (`2`).
    InvalidVersion,
    /// Input buffer ended before the header or a declared section finished.
    Truncated,
    /// A frame, bone, LOD, surface, vertex, triangle, weight, or tag count is invalid.
    InvalidCounts,
    /// A file or section offset is out of range, negative, or overflows.
    InvalidOffset,
}

impl fmt::Display for MdrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdent => write!(f, "invalid MDR file magic (expected RDM5)"),
            Self::InvalidVersion => write!(f, "unsupported MDR version (expected {MDR_VERSION})"),
            Self::Truncated => write!(f, "unexpected end of MDR buffer"),
            Self::InvalidCounts => write!(f, "invalid or out-of-range MDR element count"),
            Self::InvalidOffset => write!(f, "invalid or out-of-bounds MDR section offset"),
        }
    }
}

impl std::error::Error for MdrError {}

/// Row-major 3x4 affine bone transform (`mdrBone_t`).
///
/// The upper-left 3x3 submatrix stores rotation/basis and column 3 (`matrix[row][3]`)
/// stores translation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MdrBoneMatrix {
    /// Row-major `3x4` matrix coefficients (`float matrix[3][4]`).
    pub matrix: [[f32; 4]; 3],
}

impl MdrBoneMatrix {
    /// Identity 3x4 affine transform leaving vertex offsets and normals unchanged.
    pub const IDENTITY: Self = Self {
        matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
    };
}

impl Default for MdrBoneMatrix {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Per-frame bounding volume and uncompressed skeleton pose (`mdrFrame_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct MdrFrame {
    /// Axis-aligned frame bounds `[mins, maxs]` covering all surfaces and LODs.
    pub bounds: [[f32; 3]; 2],
    /// Local bounding-sphere center (midpoint of `bounds`).
    pub local_origin: [f32; 3],
    /// Bounding-sphere radius from `local_origin` to a box corner.
    pub radius: f32,
    /// Optional frame label (up to 15 ASCII bytes in uncompressed MDR; empty when compressed).
    pub name: String,
    /// Uncompressed 3x4 bone matrices for this frame.
    pub bones: Vec<MdrBoneMatrix>,
}

/// Single bone influence on an MDR vertex (`mdrWeight_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MdrWeight {
    /// Index into the frame's bone matrix array.
    pub bone_index: u32,
    /// Scalar blending weight for this bone influence.
    pub bone_weight: f32,
    /// Vertex position offset expressed in the bone's local frame.
    pub offset: [f32; 3],
}

/// Variable-weight skeletal mesh vertex (`mdrVertex_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct MdrVertex {
    /// Base vertex normal transformed by bone rotations during skinning.
    pub normal: [f32; 3],
    /// Texture coordinates `[s, t]`.
    pub tex_coords: [f32; 2],
    /// Bone influences blended to compute the skinned position and normal.
    pub weights: Vec<MdrWeight>,
}

/// Single mesh surface inside an MDR level of detail (`mdrSurface_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct MdrSurface {
    /// Lowercased surface name (`Q_strlwr` in `R_LoadMDR`).
    pub name: String,
    /// Default shader path (`MAX_QPATH`).
    pub shader: String,
    /// Shader handle/table index (`shaderIndex`).
    pub shader_index: i32,
    /// Triangle index triples referencing `verts`.
    pub triangles: Vec<[u32; 3]>,
    /// Variable-weight skeletal vertices.
    pub verts: Vec<MdrVertex>,
    /// Bone indices referenced by vertex weights in this surface.
    pub bone_refs: Vec<u32>,
}

/// Level-of-detail container holding a set of surfaces (`mdrLOD_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct MdrLod {
    /// Surfaces rendered when this LOD level is selected.
    pub surfaces: Vec<MdrSurface>,
}

/// Attachment tag bound to a skeleton bone (`mdrTag_t`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MdrTag {
    /// Index into each frame's `bones` array.
    pub bone_index: u32,
    /// Tag name (e.g., `"tag_weapon"`, `"tag_torso"`).
    pub name: String,
}

/// Parsed Raven MDR skeletal model (`mdrHeader_t` and all child lumps).
#[derive(Clone, Debug, PartialEq)]
pub struct MdrModel {
    /// Model name stored in the header (`MAX_QPATH`).
    pub name: String,
    /// Number of animation frames (`frames.len()`).
    pub num_frames: usize,
    /// Number of bones per skeleton frame.
    pub num_bones: usize,
    /// Uncompressed animation frames (compressed files are expanded during parsing).
    pub frames: Vec<MdrFrame>,
    /// Levels of detail ordered from highest (`0`) to lowest detail.
    pub lods: Vec<MdrLod>,
    /// Named attachment tags bound to skeleton bones.
    pub tags: Vec<MdrTag>,
}

/// Skinned vertex produced by [`skin_mdr_surface`] (`RB_MDRSurfaceAnim`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SkinnedVertex {
    /// Skinned model-space vertex position.
    pub xyz: [f32; 3],
    /// Skinned and normalized model-space vertex normal.
    pub normal: [f32; 3],
    /// Texture coordinates `[s, t]`.
    pub st: [f32; 2],
}

/// Frustum culling classification returned by [`cull_model_bounds`] (`CULL_IN`/`CULL_CLIP`/`CULL_OUT`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CullOutcome {
    /// Completely inside all frustum planes.
    In,
    /// Intersects one or more frustum planes.
    Clip,
    /// Completely outside at least one frustum plane.
    Out,
}

impl From<CullResult> for CullOutcome {
    fn from(value: CullResult) -> Self {
        match value {
            CullResult::In => Self::In,
            CullResult::Clip => Self::Clip,
            CullResult::Out => Self::Out,
        }
    }
}

impl From<CullOutcome> for CullResult {
    fn from(value: CullOutcome) -> Self {
        match value {
            CullOutcome::In => Self::In,
            CullOutcome::Clip => Self::Clip,
            CullOutcome::Out => Self::Out,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FrameEncoding {
    Uncompressed,
    Compressed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AxisScaleKind {
    Normalized,
    NonNormalized,
}

/// Decompresses a 24-byte `mdrCompBone_t` payload into a 3x4 affine [`MdrBoneMatrix`]
/// (`MC_UnCompress` in `code/renderergl1/tr_animation.c`).
///
/// The ioq3 MDR bone compressor stores 12 little-endian 16-bit unsigned integers:
/// indices `0..3` encode translation `[x, y, z]` biased by `1 << (MC_BITS_* - 1)` with
/// scale `1/64`, and indices `3..12` encode the row-major 3x3 basis biased by
/// `1 << (MC_BITS_VECT - 1)` with scale `1 / 32766`.
pub fn uncompress_bone_matrix(comp: &[u8; MC_COMP_BYTES]) -> MdrBoneMatrix {
    let tx = decode_comp_component(comp, 0, MC_BITS_X) * MC_SCALE_X;
    let ty = decode_comp_component(comp, 1, MC_BITS_Y) * MC_SCALE_Y;
    let tz = decode_comp_component(comp, 2, MC_BITS_Z) * MC_SCALE_Z;

    let m00 = decode_comp_component(comp, 3, MC_BITS_VECT) * MC_SCALE_VECT;
    let m01 = decode_comp_component(comp, 4, MC_BITS_VECT) * MC_SCALE_VECT;
    let m02 = decode_comp_component(comp, 5, MC_BITS_VECT) * MC_SCALE_VECT;

    let m10 = decode_comp_component(comp, 6, MC_BITS_VECT) * MC_SCALE_VECT;
    let m11 = decode_comp_component(comp, 7, MC_BITS_VECT) * MC_SCALE_VECT;
    let m12 = decode_comp_component(comp, 8, MC_BITS_VECT) * MC_SCALE_VECT;

    let m20 = decode_comp_component(comp, 9, MC_BITS_VECT) * MC_SCALE_VECT;
    let m21 = decode_comp_component(comp, 10, MC_BITS_VECT) * MC_SCALE_VECT;
    let m22 = decode_comp_component(comp, 11, MC_BITS_VECT) * MC_SCALE_VECT;

    MdrBoneMatrix {
        matrix: [
            [m00, m01, m02, tx],
            [m10, m11, m12, ty],
            [m20, m21, m22, tz],
        ],
    }
}

/// Compresses a 3x4 affine [`MdrBoneMatrix`] into the 24-byte `mdrCompBone_t` representation
/// decoded by [`uncompress_bone_matrix`].
pub fn compress_bone_matrix(bone: &MdrBoneMatrix) -> [u8; MC_COMP_BYTES] {
    let mut out = [0_u8; MC_COMP_BYTES];
    write_comp_component(&mut out, 0, bone.matrix[0][3] / MC_SCALE_X, MC_BITS_X);
    write_comp_component(&mut out, 1, bone.matrix[1][3] / MC_SCALE_Y, MC_BITS_Y);
    write_comp_component(&mut out, 2, bone.matrix[2][3] / MC_SCALE_Z, MC_BITS_Z);

    write_comp_component(&mut out, 3, bone.matrix[0][0] / MC_SCALE_VECT, MC_BITS_VECT);
    write_comp_component(&mut out, 4, bone.matrix[0][1] / MC_SCALE_VECT, MC_BITS_VECT);
    write_comp_component(&mut out, 5, bone.matrix[0][2] / MC_SCALE_VECT, MC_BITS_VECT);

    write_comp_component(&mut out, 6, bone.matrix[1][0] / MC_SCALE_VECT, MC_BITS_VECT);
    write_comp_component(&mut out, 7, bone.matrix[1][1] / MC_SCALE_VECT, MC_BITS_VECT);
    write_comp_component(&mut out, 8, bone.matrix[1][2] / MC_SCALE_VECT, MC_BITS_VECT);

    write_comp_component(&mut out, 9, bone.matrix[2][0] / MC_SCALE_VECT, MC_BITS_VECT);
    write_comp_component(
        &mut out,
        10,
        bone.matrix[2][1] / MC_SCALE_VECT,
        MC_BITS_VECT,
    );
    write_comp_component(
        &mut out,
        11,
        bone.matrix[2][2] / MC_SCALE_VECT,
        MC_BITS_VECT,
    );

    out
}

impl MdrModel {
    /// Parses a binary Raven MDR model (`R_LoadMDR` in `code/renderergl1/tr_model.c`).
    ///
    /// Supports both uncompressed (`ofsFrames > 0`) and compressed (`ofsFrames < 0`,
    /// where `-ofsFrames` is the byte offset to `mdrCompFrame_t` records) MDR binaries.
    /// Compressed frames are expanded immediately via [`uncompress_bone_matrix`].
    ///
    /// # Errors
    /// Returns [`MdrError`] when the magic bytes or version do not match, counts are negative
    /// or exceed engine limits, offsets are out of bounds, or the buffer is truncated.
    pub fn parse(bytes: &[u8]) -> Result<Self, MdrError> {
        if bytes.len() < MDR_HEADER_SIZE {
            return Err(MdrError::Truncated);
        }

        if bytes[0..4] != MDR_IDENT {
            return Err(MdrError::InvalidIdent);
        }

        let version = read_i32(bytes, 4)?;
        if version != MDR_VERSION {
            return Err(MdrError::InvalidVersion);
        }

        let ofs_end_raw = read_i32(bytes, 100)?;
        let declared_end = try_nonneg_usize(ofs_end_raw, MdrError::InvalidOffset)?;
        if declared_end < MDR_HEADER_SIZE {
            return Err(MdrError::InvalidOffset);
        }
        if declared_end > bytes.len() {
            return Err(MdrError::Truncated);
        }
        let file = &bytes[..declared_end];

        let name = read_c_string(file, 8, MAX_QPATH)?;

        let num_frames_raw = read_i32(file, 72)?;
        if num_frames_raw < 1 {
            return Err(MdrError::InvalidCounts);
        }
        let num_frames = try_nonneg_usize(num_frames_raw, MdrError::InvalidCounts)?;

        let num_bones_raw = read_i32(file, 76)?;
        let num_bones = try_nonneg_usize(num_bones_raw, MdrError::InvalidCounts)?;
        if num_bones > MDR_MAX_BONES {
            return Err(MdrError::InvalidCounts);
        }

        let ofs_frames_raw = read_i32(file, 80)?;
        let (frame_encoding, ofs_frames) = decode_frame_offset(ofs_frames_raw, file.len())?;

        let num_lods_raw = read_i32(file, 84)?;
        let num_lods = try_nonneg_usize(num_lods_raw, MdrError::InvalidCounts)?;
        if num_lods > MDR_MAX_LODS {
            return Err(MdrError::InvalidCounts);
        }

        let ofs_lods_raw = read_i32(file, 88)?;
        let ofs_lods = if num_lods > 0 {
            validate_file_offset(ofs_lods_raw, MDR_HEADER_SIZE, file.len())?
        } else {
            0
        };

        let num_tags_raw = read_i32(file, 92)?;
        let num_tags = try_nonneg_usize(num_tags_raw, MdrError::InvalidCounts)?;

        let ofs_tags_raw = read_i32(file, 96)?;
        let ofs_tags = if num_tags > 0 {
            validate_file_offset(ofs_tags_raw, MDR_HEADER_SIZE, file.len())?
        } else {
            0
        };

        let frames = match frame_encoding {
            FrameEncoding::Uncompressed => {
                parse_uncompressed_frames(file, ofs_frames, num_frames, num_bones)?
            }
            FrameEncoding::Compressed => {
                parse_compressed_frames(file, ofs_frames, num_frames, num_bones)?
            }
        };

        let lods = parse_lods(file, ofs_lods, num_lods)?;
        let tags = parse_tags(file, ofs_tags, num_tags)?;

        Ok(Self {
            name,
            num_frames,
            num_bones,
            frames,
            lods,
            tags,
        })
    }

    /// Returns `(mins, maxs)` bounding box for `frame`, clamping out-of-range indices to the
    /// last frame (`R_ModelBounds` for `MOD_MDR`).
    pub fn model_bounds(&self, frame: usize) -> ([f32; 3], [f32; 3]) {
        let Some(last) = self.frames.len().checked_sub(1) else {
            return ([0.0; 3], [0.0; 3]);
        };
        let f = &self.frames[frame.min(last)];
        (f.bounds[0], f.bounds[1])
    }

    /// Selects the requested LOD, clamping to the coarsest available LOD when `lod_index`
    /// exceeds `self.lods.len()` (`R_MDRAddAnimSurfaces`).
    pub fn select_lod(&self, lod_index: usize) -> Option<&MdrLod> {
        let last = self.lods.len().checked_sub(1)?;
        self.lods.get(lod_index.min(last))
    }
}

/// Serializes an [`MdrModel`] into an uncompressed little-endian MDR binary buffer
/// (`ofsFrames > 0`, `mdrFrame_t` records) for round-trip verification and testing.
pub fn encode_mdr_uncompressed(model: &MdrModel) -> Vec<u8> {
    encode_mdr_with_encoding(model, FrameEncoding::Uncompressed)
}

/// Serializes an [`MdrModel`] into a compressed little-endian MDR binary buffer
/// (`ofsFrames < 0`, `mdrCompFrame_t` records with [`compress_bone_matrix`]).
pub fn encode_mdr_compressed(model: &MdrModel) -> Vec<u8> {
    encode_mdr_with_encoding(model, FrameEncoding::Compressed)
}

/// Linearly interpolates bone matrices between `frame_a` (current/new frame) and `frame_b`
/// (previous/old frame) using Quake III's `backlerp` blend weight (`RB_MDRSurfaceAnim`).
///
/// Mirrors `frontlerp * frame_a + backlerp * frame_b` where `frontlerp = 1.0 - backlerp`:
/// - `backlerp == 0.0` returns `frame_a`'s bones unchanged.
/// - `backlerp == 1.0` returns `frame_b`'s bones.
pub fn interpolate_bones(
    frame_a: &MdrFrame,
    frame_b: &MdrFrame,
    backlerp: f32,
) -> Vec<MdrBoneMatrix> {
    let bone_count = frame_a.bones.len().min(frame_b.bones.len());
    if backlerp == 0.0 {
        return frame_a.bones[..bone_count].to_vec();
    }

    let frontlerp = 1.0 - backlerp;
    let mut out = Vec::with_capacity(bone_count);

    for (a, b) in frame_a.bones.iter().zip(&frame_b.bones) {
        let mut matrix = [[0.0_f32; 4]; 3];
        for row in 0..3 {
            for col in 0..4 {
                matrix[row][col] = frontlerp * a.matrix[row][col] + backlerp * b.matrix[row][col];
            }
        }
        out.push(MdrBoneMatrix { matrix });
    }

    out
}

/// Performs multi-weight skeletal skinning on an [`MdrSurface`] (`RB_MDRSurfaceAnim`).
///
/// For each vertex, accumulates weighted bone-transformed offsets
/// (`xyz += bone_weight * (bone * offset)`) and bone-rotated normals
/// (`normal += bone_weight * (bone_rot * normal)`), then normalizes the resulting normal.
/// Weights referencing out-of-range bone indices are safely ignored.
pub fn skin_mdr_surface(surface: &MdrSurface, bones: &[MdrBoneMatrix]) -> Vec<SkinnedVertex> {
    let mut out = Vec::with_capacity(surface.verts.len());

    for vert in &surface.verts {
        let mut xyz = [0.0_f32; 3];
        let mut normal = [0.0_f32; 3];

        for weight in &vert.weights {
            let Ok(bone_idx) = usize::try_from(weight.bone_index) else {
                continue;
            };
            let Some(bone) = bones.get(bone_idx) else {
                continue;
            };

            let w = weight.bone_weight;
            for row in 0..3 {
                let row_vec = [
                    bone.matrix[row][0],
                    bone.matrix[row][1],
                    bone.matrix[row][2],
                ];
                xyz[row] += w * (dot_product(&row_vec, &weight.offset) + bone.matrix[row][3]);
                normal[row] += w * dot_product(&row_vec, &vert.normal);
            }
        }

        let _ = vector_normalize(&mut normal);

        out.push(SkinnedVertex {
            xyz,
            normal,
            st: vert.tex_coords,
        });
    }

    out
}

/// Extracts and linearly interpolates a named bone tag between `start_frame` and `end_frame`
/// (`R_GetAnimTag` + `R_LerpTag` in `code/renderergl1/tr_model.c`).
///
/// Out-of-range frame indices are clamped to the last frame, matching `R_GetAnimTag`.
/// At `frac == 0.0` the result equals `start_frame`; at `frac == 1.0` it equals `end_frame`.
/// Returns `None` if `model` has no frames, `tag_name` is not found, or the tag's bone index
/// is out of bounds.
pub fn mdr_lerp_tag(
    model: &MdrModel,
    tag_name: &str,
    start_frame: usize,
    end_frame: usize,
    frac: f32,
) -> Option<Orientation> {
    let last_frame = model.frames.len().checked_sub(1)?;
    let tag = model.tags.iter().find(|t| t.name == tag_name)?;
    let bone_idx = usize::try_from(tag.bone_index).ok()?;

    let start_bone = model.frames[start_frame.min(last_frame)]
        .bones
        .get(bone_idx)?;
    let end_bone = model.frames[end_frame.min(last_frame)]
        .bones
        .get(bone_idx)?;

    let start = bone_to_orientation(start_bone);
    let end = bone_to_orientation(end_bone);

    let front_lerp = frac;
    let back_lerp = 1.0 - frac;

    let mut origin = [0.0_f32; 3];
    let mut axis = [[0.0_f32; 3]; 3];

    for i in 0..3 {
        origin[i] = start.origin[i] * back_lerp + end.origin[i] * front_lerp;
        axis[0][i] = start.axis[0][i] * back_lerp + end.axis[0][i] * front_lerp;
        axis[1][i] = start.axis[1][i] * back_lerp + end.axis[1][i] * front_lerp;
        axis[2][i] = start.axis[2][i] * back_lerp + end.axis[2][i] * front_lerp;
    }

    let _ = vector_normalize(&mut axis[0]);
    let _ = vector_normalize(&mut axis[1]);
    let _ = vector_normalize(&mut axis[2]);

    Some(Orientation { origin, axis })
}

/// Projects a bounding-sphere radius into normalized screen height using the view's forward
/// axis and projection matrix (`ProjectRadius` in `code/renderergl1/tr_mesh.c`).
pub fn project_radius(radius: f32, location: [f32; 3], view: &ViewParms) -> f32 {
    let c = dot_product(&view.or.axis[0], &view.or.origin);
    let dist = dot_product(&view.or.axis[0], &location) - c;
    if dist <= 0.0 {
        return 0.0;
    }

    let p = [0.0_f32, radius.abs(), -dist];
    let proj = &view.projection_matrix;
    let projected_1 = p[0] * proj[1] + p[1] * proj[5] + p[2] * proj[9] + proj[13];
    let projected_3 = p[0] * proj[3] + p[1] * proj[7] + p[2] * proj[11] + proj[15];
    if projected_3 == 0.0 {
        return 0.0;
    }

    (projected_1 / projected_3).min(1.0)
}

/// Computes the mesh LOD index for an entity using the ioq3 projected-radius formula
/// (`R_ComputeLOD` in `code/renderergl1/tr_mesh.c`).
///
/// Uses Euclidean distance `|entity_origin - view_origin|` with unit vertical projection
/// scale (`projected_radius = (lod_radius.abs() / dist).min(1.0)`), clamps `lod_scale` at
/// `20.0`, applies `lod_bias`, and clamps the final index to `0..num_lods`.
pub fn compute_mesh_lod(
    entity_origin: [f32; 3],
    view_origin: [f32; 3],
    lod_radius: f32,
    lod_scale: f32,
    lod_bias: i32,
    num_lods: usize,
) -> usize {
    if num_lods <= 1 {
        return 0;
    }

    let delta = vector_subtract(&entity_origin, &view_origin);
    let dist = vector_length(&delta);
    let projected_radius = if dist <= 0.0 {
        0.0
    } else {
        (lod_radius.abs() / dist).min(1.0)
    };

    lod_from_projected_radius(projected_radius, lod_scale, lod_bias, num_lods)
}

/// Computes the mesh LOD index using full view orientation and projection matrix
/// (`ProjectRadius` + `R_ComputeLOD` in `code/renderergl1/tr_mesh.c`).
pub fn compute_mesh_lod_for_view(
    entity_origin: [f32; 3],
    lod_radius: f32,
    lod_scale: f32,
    lod_bias: i32,
    num_lods: usize,
    view: &ViewParms,
) -> usize {
    if num_lods <= 1 {
        return 0;
    }

    let projected_radius = project_radius(lod_radius, entity_origin, view);
    lod_from_projected_radius(projected_radius, lod_scale, lod_bias, num_lods)
}

/// Culls a model's local bounding sphere and oriented bounding box against frustum planes
/// (`R_CullModel` in `tr_mesh.c`, `R_MDRCullModel` in `tr_animation.c`).
///
/// When `entity_axis` rows are unit-length and `radius > 0.0`, tests the transformed
/// bounding sphere first (`R_CullLocalPointAndRadius`) for fast `In`/`Out` early exit.
/// If the sphere clips any plane (or axes are scaled), falls back to testing all 8
/// transformed OBB corners (`R_CullLocalBox`).
pub fn cull_model_bounds(
    bounds: [[f32; 3]; 2],
    local_origin: [f32; 3],
    radius: f32,
    entity_origin: [f32; 3],
    entity_axis: [[f32; 3]; 3],
    frustum: &[FrustumPlane],
) -> CullOutcome {
    if classify_entity_axes(&entity_axis) == AxisScaleKind::Normalized && radius > 0.0 {
        let world_center = local_point_to_world(local_origin, entity_origin, &entity_axis);
        match cull_world_sphere(world_center, radius, frustum) {
            CullOutcome::In => return CullOutcome::In,
            CullOutcome::Out => return CullOutcome::Out,
            CullOutcome::Clip => {}
        }
    }

    cull_local_obb(bounds, entity_origin, &entity_axis, frustum)
}

/// Culls a model across two animation keyframes, testing both frame spheres and falling
/// back to the merged 8-corner OBB (`R_CullModel` / `R_MDRCullModel`).
pub fn cull_model_frames(
    frame_a: &MdrFrame,
    frame_b: &MdrFrame,
    entity_origin: [f32; 3],
    entity_axis: [[f32; 3]; 3],
    frustum: &[FrustumPlane],
) -> CullOutcome {
    if classify_entity_axes(&entity_axis) == AxisScaleKind::Normalized
        && frame_a.radius > 0.0
        && frame_b.radius > 0.0
    {
        let center_a = local_point_to_world(frame_a.local_origin, entity_origin, &entity_axis);
        let cull_a = cull_world_sphere(center_a, frame_a.radius, frustum);

        let center_b = local_point_to_world(frame_b.local_origin, entity_origin, &entity_axis);
        let cull_b = cull_world_sphere(center_b, frame_b.radius, frustum);

        if cull_a == cull_b {
            match cull_a {
                CullOutcome::In => return CullOutcome::In,
                CullOutcome::Out => return CullOutcome::Out,
                CullOutcome::Clip => {}
            }
        }
    }

    let mut merged = [[0.0_f32; 3]; 2];
    for i in 0..3 {
        merged[0][i] = frame_a.bounds[0][i].min(frame_b.bounds[0][i]);
        merged[1][i] = frame_a.bounds[1][i].max(frame_b.bounds[1][i]);
    }

    cull_local_obb(merged, entity_origin, &entity_axis, frustum)
}

/// Determines which world fog volume contains a model's bounding sphere
/// (`R_ComputeFogNum` in `tr_mesh.c`, `R_MDRComputeFogNum` in `tr_animation.c`).
///
/// Mirrors ioq3's convention where `fogs[0]` is the sentinel unfogged entry and real fog
/// volumes start at index `1`. Returns `0` if the sphere intersects no fog volume.
pub fn compute_fog_num(
    entity_origin: [f32; 3],
    local_origin: [f32; 3],
    radius: f32,
    fogs: &[WorldFog],
) -> usize {
    let world_origin = vector_add(&entity_origin, &local_origin);
    for (index, fog) in fogs.iter().enumerate().skip(1) {
        let mut inside = true;
        for axis in 0..3 {
            if world_origin[axis] - radius >= fog.bounds[1][axis] {
                inside = false;
                break;
            }
            if world_origin[axis] + radius <= fog.bounds[0][axis] {
                inside = false;
                break;
            }
        }
        if inside {
            return index;
        }
    }
    0
}

fn decode_comp_component(comp: &[u8; MC_COMP_BYTES], index: usize, bit_width: u32) -> f32 {
    let byte_offset = index * 2;
    let raw = u16::from_le_bytes([comp[byte_offset], comp[byte_offset + 1]]);
    let center = 1_u16 << (bit_width - 1);
    let signed = raw.wrapping_sub(center).cast_signed();
    f32::from(signed)
}

fn write_comp_component(out: &mut [u8; MC_COMP_BYTES], index: usize, scaled: f32, bit_width: u32) {
    let clamped = scaled
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX));
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "clamped and rounded f32 lies strictly inside i16::MIN..=i16::MAX"
    )]
    let signed = clamped as i16;
    let center = 1_u16 << (bit_width - 1);
    let encoded = signed.cast_unsigned().wrapping_add(center);
    let bytes = encoded.to_le_bytes();
    let byte_offset = index * 2;
    out[byte_offset] = bytes[0];
    out[byte_offset + 1] = bytes[1];
}

fn decode_frame_offset(
    raw_offset: i32,
    file_len: usize,
) -> Result<(FrameEncoding, usize), MdrError> {
    if raw_offset == 0 {
        return Err(MdrError::InvalidOffset);
    }
    let (encoding, positive) = if raw_offset < 0 {
        let abs = raw_offset.checked_neg().ok_or(MdrError::InvalidOffset)?;
        (FrameEncoding::Compressed, abs)
    } else {
        (FrameEncoding::Uncompressed, raw_offset)
    };
    let offset = validate_file_offset(positive, MDR_HEADER_SIZE, file_len)?;
    Ok((encoding, offset))
}

fn try_nonneg_usize(raw: i32, err: MdrError) -> Result<usize, MdrError> {
    usize::try_from(raw).ok().ok_or(err)
}

fn try_nonneg_u32(raw: i32) -> Result<u32, MdrError> {
    u32::try_from(raw).ok().ok_or(MdrError::InvalidCounts)
}

fn validate_file_offset(raw: i32, min_offset: usize, file_len: usize) -> Result<usize, MdrError> {
    let offset = try_nonneg_usize(raw, MdrError::InvalidOffset)?;
    if offset < min_offset || offset > file_len {
        return Err(MdrError::InvalidOffset);
    }
    Ok(offset)
}

fn parse_uncompressed_frames(
    bytes: &[u8],
    ofs_frames: usize,
    num_frames: usize,
    num_bones: usize,
) -> Result<Vec<MdrFrame>, MdrError> {
    let bones_bytes = num_bones
        .checked_mul(MDR_BONE_SIZE)
        .ok_or(MdrError::InvalidCounts)?;
    let frame_size = MDR_FRAME_BASE_SIZE
        .checked_add(bones_bytes)
        .ok_or(MdrError::InvalidCounts)?;
    let total_size = num_frames
        .checked_mul(frame_size)
        .ok_or(MdrError::InvalidCounts)?;
    let end = ofs_frames
        .checked_add(total_size)
        .ok_or(MdrError::InvalidOffset)?;
    if end > bytes.len() {
        return Err(MdrError::Truncated);
    }

    let mut frames = Vec::with_capacity(num_frames);
    let mut cursor = ofs_frames;
    for _ in 0..num_frames {
        let bounds = [read_vec3(bytes, cursor)?, read_vec3(bytes, cursor + 12)?];
        let local_origin = read_vec3(bytes, cursor + 24)?;
        let radius = read_f32(bytes, cursor + 36)?;
        let name = read_c_string(bytes, cursor + 40, MDR_FRAME_NAME_LEN)?;

        let mut bones = Vec::with_capacity(num_bones);
        let mut bone_cursor = cursor + MDR_FRAME_BASE_SIZE;
        for _ in 0..num_bones {
            let mut matrix = [[0.0_f32; 4]; 3];
            for (row_idx, row) in matrix.iter_mut().enumerate() {
                for (col_idx, cell) in row.iter_mut().enumerate() {
                    let elem_ofs = bone_cursor + (row_idx * 4 + col_idx) * 4;
                    *cell = read_f32(bytes, elem_ofs)?;
                }
            }
            bones.push(MdrBoneMatrix { matrix });
            bone_cursor += MDR_BONE_SIZE;
        }

        frames.push(MdrFrame {
            bounds,
            local_origin,
            radius,
            name,
            bones,
        });
        cursor += frame_size;
    }

    Ok(frames)
}

fn parse_compressed_frames(
    bytes: &[u8],
    ofs_frames: usize,
    num_frames: usize,
    num_bones: usize,
) -> Result<Vec<MdrFrame>, MdrError> {
    let bones_bytes = num_bones
        .checked_mul(MC_COMP_BYTES)
        .ok_or(MdrError::InvalidCounts)?;
    let frame_size = MDR_COMP_FRAME_BASE_SIZE
        .checked_add(bones_bytes)
        .ok_or(MdrError::InvalidCounts)?;
    let total_size = num_frames
        .checked_mul(frame_size)
        .ok_or(MdrError::InvalidCounts)?;
    let end = ofs_frames
        .checked_add(total_size)
        .ok_or(MdrError::InvalidOffset)?;
    if end > bytes.len() {
        return Err(MdrError::Truncated);
    }

    let mut frames = Vec::with_capacity(num_frames);
    let mut cursor = ofs_frames;
    for _ in 0..num_frames {
        let bounds = [read_vec3(bytes, cursor)?, read_vec3(bytes, cursor + 12)?];
        let local_origin = read_vec3(bytes, cursor + 24)?;
        let radius = read_f32(bytes, cursor + 36)?;

        let mut bones = Vec::with_capacity(num_bones);
        let mut bone_cursor = cursor + MDR_COMP_FRAME_BASE_SIZE;
        for _ in 0..num_bones {
            let comp: [u8; MC_COMP_BYTES] = bytes
                .get(bone_cursor..bone_cursor + MC_COMP_BYTES)
                .and_then(|s| s.try_into().ok())
                .ok_or(MdrError::Truncated)?;
            bones.push(uncompress_bone_matrix(&comp));
            bone_cursor += MC_COMP_BYTES;
        }

        frames.push(MdrFrame {
            bounds,
            local_origin,
            radius,
            name: String::new(),
            bones,
        });
        cursor += frame_size;
    }

    Ok(frames)
}

fn parse_lods(bytes: &[u8], ofs_lods: usize, num_lods: usize) -> Result<Vec<MdrLod>, MdrError> {
    let mut lods = Vec::with_capacity(num_lods);
    let mut lod_offset = ofs_lods;

    for _ in 0..num_lods {
        let header_end = lod_offset
            .checked_add(MDR_LOD_HEADER_SIZE)
            .ok_or(MdrError::InvalidOffset)?;
        if header_end > bytes.len() {
            return Err(MdrError::Truncated);
        }

        let num_surfaces_raw = read_i32(bytes, lod_offset)?;
        let num_surfaces = try_nonneg_usize(num_surfaces_raw, MdrError::InvalidCounts)?;

        let ofs_surfaces_raw = read_i32(bytes, lod_offset + 4)?;
        let ofs_end_raw = read_i32(bytes, lod_offset + 8)?;

        let ofs_end = try_nonneg_usize(ofs_end_raw, MdrError::InvalidOffset)?;
        if ofs_end < MDR_LOD_HEADER_SIZE {
            return Err(MdrError::InvalidOffset);
        }
        let lod_end = lod_offset
            .checked_add(ofs_end)
            .ok_or(MdrError::InvalidOffset)?;
        if lod_end > bytes.len() {
            return Err(MdrError::Truncated);
        }

        let surfaces = if num_surfaces > 0 {
            let ofs_surfaces = try_nonneg_usize(ofs_surfaces_raw, MdrError::InvalidOffset)?;
            if ofs_surfaces < MDR_LOD_HEADER_SIZE {
                return Err(MdrError::InvalidOffset);
            }
            let first_surf = lod_offset
                .checked_add(ofs_surfaces)
                .ok_or(MdrError::InvalidOffset)?;
            if first_surf > bytes.len() {
                return Err(MdrError::InvalidOffset);
            }
            parse_surfaces(bytes, first_surf, num_surfaces)?
        } else {
            Vec::new()
        };

        lods.push(MdrLod { surfaces });
        lod_offset = lod_end;
    }

    Ok(lods)
}

fn parse_surfaces(
    bytes: &[u8],
    ofs_surfaces: usize,
    num_surfaces: usize,
) -> Result<Vec<MdrSurface>, MdrError> {
    let mut surfaces = Vec::with_capacity(num_surfaces);
    let mut surf_offset = ofs_surfaces;

    for _ in 0..num_surfaces {
        let header_end = surf_offset
            .checked_add(MDR_SURFACE_HEADER_SIZE)
            .ok_or(MdrError::InvalidOffset)?;
        if header_end > bytes.len() {
            return Err(MdrError::Truncated);
        }

        // bytes[surf_offset..surf_offset + 4] is `ident` (overwritten with SF_MDR in R_LoadMDR)
        let name = read_c_string(bytes, surf_offset + 4, MAX_QPATH)?.to_ascii_lowercase();
        let shader = read_c_string(bytes, surf_offset + 68, MAX_QPATH)?;
        let shader_index = read_i32(bytes, surf_offset + 132)?;
        // bytes[surf_offset + 136..surf_offset + 140] is `ofsHeader`

        let num_verts_raw = read_i32(bytes, surf_offset + 140)?;
        let num_verts = try_nonneg_usize(num_verts_raw, MdrError::InvalidCounts)?;
        if num_verts >= SHADER_MAX_VERTEXES {
            return Err(MdrError::InvalidCounts);
        }

        let ofs_verts_raw = read_i32(bytes, surf_offset + 144)?;

        let num_tris_raw = read_i32(bytes, surf_offset + 148)?;
        let num_tris = try_nonneg_usize(num_tris_raw, MdrError::InvalidCounts)?;
        if num_tris
            .checked_mul(3)
            .is_none_or(|idx_count| idx_count >= SHADER_MAX_INDEXES)
        {
            return Err(MdrError::InvalidCounts);
        }

        let ofs_tris_raw = read_i32(bytes, surf_offset + 152)?;

        let num_bone_refs_raw = read_i32(bytes, surf_offset + 156)?;
        let num_bone_refs = try_nonneg_usize(num_bone_refs_raw, MdrError::InvalidCounts)?;
        let ofs_bone_refs_raw = read_i32(bytes, surf_offset + 160)?;

        let ofs_end_raw = read_i32(bytes, surf_offset + 164)?;
        let ofs_end = try_nonneg_usize(ofs_end_raw, MdrError::InvalidOffset)?;
        if ofs_end < MDR_SURFACE_HEADER_SIZE {
            return Err(MdrError::InvalidOffset);
        }
        let surf_end = surf_offset
            .checked_add(ofs_end)
            .ok_or(MdrError::InvalidOffset)?;
        if surf_end > bytes.len() {
            return Err(MdrError::Truncated);
        }

        let verts = if num_verts > 0 {
            let verts_offset = resolve_relative_offset(
                surf_offset,
                ofs_verts_raw,
                MDR_SURFACE_HEADER_SIZE,
                bytes.len(),
            )?;
            parse_vertices(bytes, verts_offset, num_verts)?
        } else {
            Vec::new()
        };

        let triangles = if num_tris > 0 {
            let tris_offset = resolve_relative_offset(
                surf_offset,
                ofs_tris_raw,
                MDR_SURFACE_HEADER_SIZE,
                bytes.len(),
            )?;
            parse_triangles(bytes, tris_offset, num_tris)?
        } else {
            Vec::new()
        };

        let bone_refs = if num_bone_refs > 0 {
            let refs_offset = resolve_relative_offset(
                surf_offset,
                ofs_bone_refs_raw,
                MDR_SURFACE_HEADER_SIZE,
                bytes.len(),
            )?;
            parse_bone_refs(bytes, refs_offset, num_bone_refs)?
        } else {
            Vec::new()
        };

        surfaces.push(MdrSurface {
            name,
            shader,
            shader_index,
            triangles,
            verts,
            bone_refs,
        });

        surf_offset = surf_end;
    }

    Ok(surfaces)
}

fn resolve_relative_offset(
    base: usize,
    raw_rel: i32,
    min_rel: usize,
    file_len: usize,
) -> Result<usize, MdrError> {
    let rel = try_nonneg_usize(raw_rel, MdrError::InvalidOffset)?;
    if rel < min_rel {
        return Err(MdrError::InvalidOffset);
    }
    let abs = base.checked_add(rel).ok_or(MdrError::InvalidOffset)?;
    if abs > file_len {
        return Err(MdrError::InvalidOffset);
    }
    Ok(abs)
}

fn parse_vertices(
    bytes: &[u8],
    ofs_verts: usize,
    num_verts: usize,
) -> Result<Vec<MdrVertex>, MdrError> {
    let mut verts = Vec::with_capacity(num_verts);
    let mut cursor = ofs_verts;

    for _ in 0..num_verts {
        let base_end = cursor
            .checked_add(MDR_VERTEX_BASE_SIZE)
            .ok_or(MdrError::InvalidOffset)?;
        if base_end > bytes.len() {
            return Err(MdrError::Truncated);
        }

        let normal = read_vec3(bytes, cursor)?;
        let tex_coords = [read_f32(bytes, cursor + 12)?, read_f32(bytes, cursor + 16)?];
        let num_weights_raw = read_i32(bytes, cursor + 20)?;
        let num_weights = try_nonneg_usize(num_weights_raw, MdrError::InvalidCounts)?;

        let weights_bytes = num_weights
            .checked_mul(MDR_WEIGHT_SIZE)
            .ok_or(MdrError::InvalidCounts)?;
        let vert_end = base_end
            .checked_add(weights_bytes)
            .ok_or(MdrError::InvalidOffset)?;
        if vert_end > bytes.len() {
            return Err(MdrError::Truncated);
        }

        let mut weights = Vec::with_capacity(num_weights);
        let mut w_cursor = base_end;
        for _ in 0..num_weights {
            let bone_index = try_nonneg_u32(read_i32(bytes, w_cursor)?)?;
            let bone_weight = read_f32(bytes, w_cursor + 4)?;
            let offset = read_vec3(bytes, w_cursor + 8)?;
            weights.push(MdrWeight {
                bone_index,
                bone_weight,
                offset,
            });
            w_cursor += MDR_WEIGHT_SIZE;
        }

        verts.push(MdrVertex {
            normal,
            tex_coords,
            weights,
        });
        cursor = vert_end;
    }

    Ok(verts)
}

fn parse_triangles(
    bytes: &[u8],
    ofs_tris: usize,
    num_tris: usize,
) -> Result<Vec<[u32; 3]>, MdrError> {
    let total_bytes = num_tris
        .checked_mul(MDR_TRIANGLE_SIZE)
        .ok_or(MdrError::InvalidCounts)?;
    let end = ofs_tris
        .checked_add(total_bytes)
        .ok_or(MdrError::InvalidOffset)?;
    if end > bytes.len() {
        return Err(MdrError::Truncated);
    }

    let mut tris = Vec::with_capacity(num_tris);
    let mut cursor = ofs_tris;
    for _ in 0..num_tris {
        let i0 = try_nonneg_u32(read_i32(bytes, cursor)?)?;
        let i1 = try_nonneg_u32(read_i32(bytes, cursor + 4)?)?;
        let i2 = try_nonneg_u32(read_i32(bytes, cursor + 8)?)?;
        tris.push([i0, i1, i2]);
        cursor += MDR_TRIANGLE_SIZE;
    }

    Ok(tris)
}

fn parse_bone_refs(bytes: &[u8], ofs_refs: usize, num_refs: usize) -> Result<Vec<u32>, MdrError> {
    let total_bytes = num_refs.checked_mul(4).ok_or(MdrError::InvalidCounts)?;
    let end = ofs_refs
        .checked_add(total_bytes)
        .ok_or(MdrError::InvalidOffset)?;
    if end > bytes.len() {
        return Err(MdrError::Truncated);
    }

    let mut refs = Vec::with_capacity(num_refs);
    let mut cursor = ofs_refs;
    for _ in 0..num_refs {
        let bone_idx = try_nonneg_u32(read_i32(bytes, cursor)?)?;
        refs.push(bone_idx);
        cursor += 4;
    }

    Ok(refs)
}

fn parse_tags(bytes: &[u8], ofs_tags: usize, num_tags: usize) -> Result<Vec<MdrTag>, MdrError> {
    if num_tags == 0 {
        return Ok(Vec::new());
    }

    let total_bytes = num_tags
        .checked_mul(MDR_TAG_SIZE)
        .ok_or(MdrError::InvalidCounts)?;
    let end = ofs_tags
        .checked_add(total_bytes)
        .ok_or(MdrError::InvalidOffset)?;
    if end > bytes.len() {
        return Err(MdrError::Truncated);
    }

    let mut tags = Vec::with_capacity(num_tags);
    let mut cursor = ofs_tags;
    for _ in 0..num_tags {
        let bone_index = try_nonneg_u32(read_i32(bytes, cursor)?)?;
        let name = read_c_string(bytes, cursor + 4, MDR_TAG_NAME_LEN)?;
        tags.push(MdrTag { bone_index, name });
        cursor += MDR_TAG_SIZE;
    }

    Ok(tags)
}

fn encode_mdr_with_encoding(model: &MdrModel, encoding: FrameEncoding) -> Vec<u8> {
    let mut buf = Vec::new();
    let num_frames = i32::try_from(model.frames.len()).unwrap_or(i32::MAX);
    let num_bones = i32::try_from(model.num_bones).unwrap_or(i32::MAX);
    let header_size_i32 = i32::try_from(MDR_HEADER_SIZE).unwrap_or(104);
    let ofs_frames = match encoding {
        FrameEncoding::Uncompressed => header_size_i32,
        FrameEncoding::Compressed => -header_size_i32,
    };
    let num_lods = i32::try_from(model.lods.len()).unwrap_or(i32::MAX);
    let num_tags = i32::try_from(model.tags.len()).unwrap_or(i32::MAX);

    // Header (104 bytes)
    buf.extend_from_slice(&MDR_IDENT);
    push_i32(&mut buf, MDR_VERSION);
    push_c_string(&mut buf, &model.name, MAX_QPATH);
    push_i32(&mut buf, num_frames);
    push_i32(&mut buf, num_bones);
    push_i32(&mut buf, ofs_frames);
    push_i32(&mut buf, num_lods);
    let ofs_lods_patch = buf.len();
    push_i32(&mut buf, 0);
    push_i32(&mut buf, num_tags);
    let ofs_tags_patch = buf.len();
    push_i32(&mut buf, 0);
    let ofs_end_patch = buf.len();
    push_i32(&mut buf, 0);

    // Frames
    for frame in &model.frames {
        push_vec3(&mut buf, frame.bounds[0]);
        push_vec3(&mut buf, frame.bounds[1]);
        push_vec3(&mut buf, frame.local_origin);
        push_f32(&mut buf, frame.radius);

        match encoding {
            FrameEncoding::Uncompressed => {
                push_c_string(&mut buf, &frame.name, MDR_FRAME_NAME_LEN);
                for bone_idx in 0..model.num_bones {
                    let bone = frame
                        .bones
                        .get(bone_idx)
                        .copied()
                        .unwrap_or(MdrBoneMatrix::IDENTITY);
                    for row in bone.matrix {
                        for cell in row {
                            push_f32(&mut buf, cell);
                        }
                    }
                }
            }
            FrameEncoding::Compressed => {
                for bone_idx in 0..model.num_bones {
                    let bone = frame
                        .bones
                        .get(bone_idx)
                        .copied()
                        .unwrap_or(MdrBoneMatrix::IDENTITY);
                    let comp = compress_bone_matrix(&bone);
                    buf.extend_from_slice(&comp);
                }
            }
        }
    }

    // LODs
    let ofs_lods = i32::try_from(buf.len()).unwrap_or(i32::MAX);
    patch_i32(&mut buf, ofs_lods_patch, ofs_lods);

    for lod in &model.lods {
        let lod_start = buf.len();
        let num_surfaces = i32::try_from(lod.surfaces.len()).unwrap_or(i32::MAX);
        let lod_hdr_i32 = i32::try_from(MDR_LOD_HEADER_SIZE).unwrap_or(12);

        push_i32(&mut buf, num_surfaces);
        push_i32(&mut buf, lod_hdr_i32);
        let lod_ofs_end_patch = buf.len();
        push_i32(&mut buf, 0);

        for surf in &lod.surfaces {
            encode_surface(&mut buf, surf);
        }

        let lod_len = i32::try_from(buf.len() - lod_start).unwrap_or(i32::MAX);
        patch_i32(&mut buf, lod_ofs_end_patch, lod_len);
    }

    // Tags
    let ofs_tags = i32::try_from(buf.len()).unwrap_or(i32::MAX);
    patch_i32(&mut buf, ofs_tags_patch, ofs_tags);

    for tag in &model.tags {
        push_u32(&mut buf, tag.bone_index);
        push_c_string(&mut buf, &tag.name, MDR_TAG_NAME_LEN);
    }

    let ofs_end = i32::try_from(buf.len()).unwrap_or(i32::MAX);
    patch_i32(&mut buf, ofs_end_patch, ofs_end);

    buf
}

fn encode_surface(buf: &mut Vec<u8>, surf: &MdrSurface) {
    let surf_start = buf.len();
    let ofs_header = i32::try_from(surf_start)
        .ok()
        .and_then(i32::checked_neg)
        .unwrap_or(0);
    let num_verts = i32::try_from(surf.verts.len()).unwrap_or(i32::MAX);
    let num_tris = i32::try_from(surf.triangles.len()).unwrap_or(i32::MAX);
    let num_bone_refs = i32::try_from(surf.bone_refs.len()).unwrap_or(i32::MAX);

    // mdrSurface_t header (168 bytes)
    push_i32(buf, 0); // ident
    push_c_string(buf, &surf.name, MAX_QPATH);
    push_c_string(buf, &surf.shader, MAX_QPATH);
    push_i32(buf, surf.shader_index);
    push_i32(buf, ofs_header);
    push_i32(buf, num_verts);
    let ofs_verts_patch = buf.len();
    push_i32(buf, 0);
    push_i32(buf, num_tris);
    let ofs_tris_patch = buf.len();
    push_i32(buf, 0);
    push_i32(buf, num_bone_refs);
    let ofs_refs_patch = buf.len();
    push_i32(buf, 0);
    let ofs_end_patch = buf.len();
    push_i32(buf, 0);

    // Vertices
    let ofs_verts = i32::try_from(buf.len() - surf_start).unwrap_or(i32::MAX);
    patch_i32(buf, ofs_verts_patch, ofs_verts);
    for vert in &surf.verts {
        push_vec3(buf, vert.normal);
        push_f32(buf, vert.tex_coords[0]);
        push_f32(buf, vert.tex_coords[1]);
        let num_weights = i32::try_from(vert.weights.len()).unwrap_or(i32::MAX);
        push_i32(buf, num_weights);
        for weight in &vert.weights {
            push_u32(buf, weight.bone_index);
            push_f32(buf, weight.bone_weight);
            push_vec3(buf, weight.offset);
        }
    }

    // Triangles
    let ofs_tris = i32::try_from(buf.len() - surf_start).unwrap_or(i32::MAX);
    patch_i32(buf, ofs_tris_patch, ofs_tris);
    for tri in &surf.triangles {
        push_u32(buf, tri[0]);
        push_u32(buf, tri[1]);
        push_u32(buf, tri[2]);
    }

    // Bone references
    let ofs_refs = if surf.bone_refs.is_empty() {
        0
    } else {
        i32::try_from(buf.len() - surf_start).unwrap_or(i32::MAX)
    };
    patch_i32(buf, ofs_refs_patch, ofs_refs);
    for &bone_ref in &surf.bone_refs {
        push_u32(buf, bone_ref);
    }

    let surf_len = i32::try_from(buf.len() - surf_start).unwrap_or(i32::MAX);
    patch_i32(buf, ofs_end_patch, surf_len);
}

fn bone_to_orientation(bone: &MdrBoneMatrix) -> Orientation {
    let mut axis = [[0.0_f32; 3]; 3];
    for (j, axis_row) in axis.iter_mut().enumerate() {
        for (k, cell) in axis_row.iter_mut().enumerate() {
            *cell = bone.matrix[k][j];
        }
    }
    let origin = [bone.matrix[0][3], bone.matrix[1][3], bone.matrix[2][3]];
    Orientation { origin, axis }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "R_ComputeLOD scales fractional LOD by numLods and truncates via ri.ftol"
)]
fn lod_from_projected_radius(
    projected_radius: f32,
    lod_scale: f32,
    lod_bias: i32,
    num_lods: usize,
) -> usize {
    if num_lods <= 1 {
        return 0;
    }

    let num_lods_i32 = i32::try_from(num_lods).unwrap_or(i32::MAX);
    let flod = if projected_radius == 0.0 {
        0.0
    } else {
        let clamped_scale = lod_scale.min(MAX_LOD_SCALE);
        1.0 - projected_radius * clamped_scale
    };

    let scaled = flod * (num_lods_i32 as f32);
    let mut lod = if scaled.is_nan() {
        0
    } else {
        let max_f = num_lods_i32 as f32;
        scaled.clamp(-1.0, max_f).trunc() as i32
    };

    if lod < 0 {
        lod = 0;
    } else if lod >= num_lods_i32 {
        lod = num_lods_i32 - 1;
    }

    lod = lod.saturating_add(lod_bias);
    if lod >= num_lods_i32 {
        lod = num_lods_i32 - 1;
    }
    if lod < 0 {
        lod = 0;
    }

    usize::try_from(lod).unwrap_or(0)
}

fn classify_entity_axes(axis: &[[f32; 3]; 3]) -> AxisScaleKind {
    for row in axis {
        let len_sq = vector_length_squared(row);
        if (len_sq - 1.0).abs() > AXIS_NORMALIZED_TOLERANCE {
            return AxisScaleKind::NonNormalized;
        }
    }
    AxisScaleKind::Normalized
}

fn local_point_to_world(local: [f32; 3], origin: [f32; 3], axis: &[[f32; 3]; 3]) -> [f32; 3] {
    [
        local[0] * axis[0][0] + local[1] * axis[1][0] + local[2] * axis[2][0] + origin[0],
        local[0] * axis[0][1] + local[1] * axis[1][1] + local[2] * axis[2][1] + origin[1],
        local[0] * axis[0][2] + local[1] * axis[1][2] + local[2] * axis[2][2] + origin[2],
    ]
}

fn cull_world_sphere(center: [f32; 3], radius: f32, frustum: &[FrustumPlane]) -> CullOutcome {
    let mut might_be_clipped = false;
    for plane in frustum {
        let dist = dot_product(&center, &plane.normal) - plane.dist;
        if dist < -radius {
            return CullOutcome::Out;
        }
        if dist <= radius {
            might_be_clipped = true;
        }
    }
    if might_be_clipped {
        CullOutcome::Clip
    } else {
        CullOutcome::In
    }
}

fn cull_local_obb(
    bounds: [[f32; 3]; 2],
    entity_origin: [f32; 3],
    entity_axis: &[[f32; 3]; 3],
    frustum: &[FrustumPlane],
) -> CullOutcome {
    let mut transformed = [[0.0_f32; 3]; 8];
    for (i, corner) in transformed.iter_mut().enumerate() {
        let local = [
            bounds[i & 1][0],
            bounds[(i >> 1) & 1][1],
            bounds[(i >> 2) & 1][2],
        ];
        *corner = local_point_to_world(local, entity_origin, entity_axis);
    }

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
            return CullOutcome::Out;
        }
        any_back |= back;
    }

    if any_back {
        CullOutcome::Clip
    } else {
        CullOutcome::In
    }
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32, MdrError> {
    let end = offset.checked_add(4).ok_or(MdrError::InvalidOffset)?;
    let slice: [u8; 4] = bytes
        .get(offset..end)
        .and_then(|s| s.try_into().ok())
        .ok_or(MdrError::Truncated)?;
    Ok(i32::from_le_bytes(slice))
}

fn read_f32(bytes: &[u8], offset: usize) -> Result<f32, MdrError> {
    let end = offset.checked_add(4).ok_or(MdrError::InvalidOffset)?;
    let slice: [u8; 4] = bytes
        .get(offset..end)
        .and_then(|s| s.try_into().ok())
        .ok_or(MdrError::Truncated)?;
    Ok(f32::from_le_bytes(slice))
}

fn read_vec3(bytes: &[u8], offset: usize) -> Result<[f32; 3], MdrError> {
    Ok([
        read_f32(bytes, offset)?,
        read_f32(bytes, offset + 4)?,
        read_f32(bytes, offset + 8)?,
    ])
}

fn read_c_string(bytes: &[u8], offset: usize, max_len: usize) -> Result<String, MdrError> {
    let end = offset.checked_add(max_len).ok_or(MdrError::InvalidOffset)?;
    let slice = bytes.get(offset..end).ok_or(MdrError::Truncated)?;
    let nul_pos = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Ok(String::from_utf8_lossy(&slice[..nul_pos]).into_owned())
}

fn push_i32(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(buf: &mut Vec<u8>, value: f32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_vec3(buf: &mut Vec<u8>, value: [f32; 3]) {
    for component in value {
        push_f32(buf, component);
    }
}

fn push_c_string(buf: &mut Vec<u8>, text: &str, fixed_len: usize) {
    let mut padded = vec![0_u8; fixed_len];
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(fixed_len.saturating_sub(1));
    padded[..copy_len].copy_from_slice(&bytes[..copy_len]);
    buf.extend_from_slice(&padded);
}

fn patch_i32(buf: &mut [u8], offset: usize, value: i32) {
    let bytes = value.to_le_bytes();
    if let Some(slot) = buf.get_mut(offset..offset + 4) {
        slot.copy_from_slice(&bytes);
    }
}
