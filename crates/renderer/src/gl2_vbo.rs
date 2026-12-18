//! OpenGL 2 interleaved VAO/VBO vertex packing, static surface batching, and
//! GLSL shader permutation synthesis (`code/renderergl2/tr_vbo.c`,
//! `code/renderergl2/tr_glsl.c`).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::{self, Write as _};

use crate::curve::DrawVert;
use crate::world::WorldSurface;

// ---------------------------------------------------------------------------
// Vertex attribute locations & bitmasks (`code/renderergl2/tr_local.h`)
// ---------------------------------------------------------------------------

/// Attribute location for 3D vertex positions (`attr_Position`).
pub const ATTR_INDEX_POSITION: u32 = 0;
/// Attribute location for primary texture coordinates (`attr_TexCoord0`).
pub const ATTR_INDEX_TEXCOORD: u32 = 1;
/// Attribute location for lightmap texture coordinates (`attr_TexCoord1`).
pub const ATTR_INDEX_LIGHTCOORD: u32 = 2;
/// Attribute location for tangent vectors (`attr_Tangent`).
pub const ATTR_INDEX_TANGENT: u32 = 3;
/// Attribute location for vertex normals (`attr_Normal`).
pub const ATTR_INDEX_NORMAL: u32 = 4;
/// Attribute location for vertex RGBA colors (`attr_Color`).
pub const ATTR_INDEX_COLOR: u32 = 5;
/// Reserved paint color location from ioq3 `tr_local.h` (`attr_PaintColor`).
pub const ATTR_INDEX_PAINTCOLOR: u32 = 6;
/// Attribute location for lightmap light directions (`attr_LightDirection`).
pub const ATTR_INDEX_LIGHTDIRECTION: u32 = 7;
/// Attribute location for skeletal bone indices (`attr_BoneIndexes`).
pub const ATTR_INDEX_BONE_INDEXES: u32 = 8;
/// Attribute location for skeletal bone weights (`attr_BoneWeights`).
pub const ATTR_INDEX_BONE_WEIGHTS: u32 = 9;
/// Attribute location for keyframe-2 position (`attr_Position2`).
pub const ATTR_INDEX_POSITION2: u32 = 10;
/// Attribute location for keyframe-2 tangent (`attr_Tangent2`).
pub const ATTR_INDEX_TANGENT2: u32 = 11;
/// Attribute location for keyframe-2 normal (`attr_Normal2`).
pub const ATTR_INDEX_NORMAL2: u32 = 12;
/// Total number of vertex attribute slots in GL2 (`ATTR_INDEX_COUNT`).
pub const ATTR_INDEX_COUNT: u32 = 13;

/// Attribute bit for [`ATTR_INDEX_POSITION`].
pub const ATTR_POSITION: u32 = 1 << ATTR_INDEX_POSITION;
/// Attribute bit for [`ATTR_INDEX_TEXCOORD`].
pub const ATTR_TEXCOORD: u32 = 1 << ATTR_INDEX_TEXCOORD;
/// Attribute bit for [`ATTR_INDEX_LIGHTCOORD`].
pub const ATTR_LIGHTCOORD: u32 = 1 << ATTR_INDEX_LIGHTCOORD;
/// Attribute bit for [`ATTR_INDEX_TANGENT`].
pub const ATTR_TANGENT: u32 = 1 << ATTR_INDEX_TANGENT;
/// Attribute bit for [`ATTR_INDEX_NORMAL`].
pub const ATTR_NORMAL: u32 = 1 << ATTR_INDEX_NORMAL;
/// Attribute bit for [`ATTR_INDEX_COLOR`].
pub const ATTR_COLOR: u32 = 1 << ATTR_INDEX_COLOR;
/// Attribute bit for [`ATTR_INDEX_LIGHTDIRECTION`].
pub const ATTR_LIGHTDIRECTION: u32 = 1 << ATTR_INDEX_LIGHTDIRECTION;
/// Attribute bit for [`ATTR_INDEX_BONE_INDEXES`].
pub const ATTR_BONE_INDEXES: u32 = 1 << ATTR_INDEX_BONE_INDEXES;
/// Attribute bit for [`ATTR_INDEX_BONE_WEIGHTS`].
pub const ATTR_BONE_WEIGHTS: u32 = 1 << ATTR_INDEX_BONE_WEIGHTS;

/// Minimal attribute mask containing position and primary UV (`20`-byte stride).
pub const ATTR_MINIMAL_UV: u32 = ATTR_POSITION | ATTR_TEXCOORD;

/// Full static world surface attribute mask matching `R_CreateVao2` (`60`-byte stride).
pub const ATTR_WORLD_SURFACE: u32 = ATTR_POSITION
    | ATTR_NORMAL
    | ATTR_TANGENT
    | ATTR_TEXCOORD
    | ATTR_LIGHTCOORD
    | ATTR_COLOR
    | ATTR_LIGHTDIRECTION;

/// Bitmask of all attributes supported by [`build_packed_vao`].
pub const ATTR_ALL_KNOWN: u32 = ATTR_WORLD_SURFACE | ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS;

/// Maximum length (exclusive of NUL) for a VAO debug name (`MAX_QPATH` in `tr_vbo.c`).
pub const MAX_VAO_NAME_LEN: usize = 64;

/// Default maximum skeletal bone matrices exported to GLSL shaders (`MAX_GLSL_BONES`).
pub const DEFAULT_MAX_GLSL_BONES: u32 = 64;

// ---------------------------------------------------------------------------
// GLSL permutation bitmasks (`code/renderergl2/tr_local.h`, `tr_glsl.c`)
// ---------------------------------------------------------------------------

/// Generic shader flag: enable vertex deformation (`#define USE_DEFORM_VERTEXES`).
pub const GENERICDEF_USE_DEFORM_VERTEXES: u32 = 0x0001;
/// Generic shader flag: enable `tcGen` and `tcMod` (`#define USE_TCGEN`, `#define USE_TCMOD`).
pub const GENERICDEF_USE_TCGEN_AND_TCMOD: u32 = 0x0002;
/// Generic shader flag: enable MD3 GPU vertex lerp animation (`#define USE_VERTEX_ANIMATION`).
pub const GENERICDEF_USE_VERTEX_ANIMATION: u32 = 0x0004;
/// Generic shader flag: enable fog attenuation (`#define USE_FOG`).
pub const GENERICDEF_USE_FOG: u32 = 0x0008;
/// Generic shader flag: enable vertex `rgbGen` / `alphaGen` (`#define USE_RGBAGEN`).
pub const GENERICDEF_USE_RGBAGEN: u32 = 0x0010;
/// Generic shader flag: enable IQM skeletal skinning (`#define USE_BONE_ANIMATION`).
pub const GENERICDEF_USE_BONE_ANIMATION: u32 = 0x0020;
/// Bitmask of all valid `GENERICDEF_*` permutation flags.
pub const GENERICDEF_ALL: u32 = 0x003F;

/// `LightAll` lighting mode: lightmap (`#define USE_LIGHTMAP`).
pub const LIGHTDEF_USE_LIGHTMAP: u32 = 0x0001;
/// `LightAll` lighting mode: entity light grid vector (`#define USE_LIGHT_VECTOR`).
pub const LIGHTDEF_USE_LIGHT_VECTOR: u32 = 0x0002;
/// `LightAll` lighting mode: per-vertex lighting (`#define USE_LIGHT_VERTEX`).
pub const LIGHTDEF_USE_LIGHT_VERTEX: u32 = 0x0003;
/// Bitmask extracting the 2-bit lighting mode from `LIGHTDEF_*` flags.
pub const LIGHTDEF_LIGHTTYPE_MASK: u32 = 0x0003;
/// `LightAll` flag: enable entity GPU vertex animation (`#define USE_VERTEX_ANIMATION`).
pub const LIGHTDEF_ENTITY_VERTEX_ANIMATION: u32 = 0x0004;
/// `LightAll` flag: enable `tcGen` and `tcMod` (`#define USE_TCGEN`, `#define USE_TCMOD`).
pub const LIGHTDEF_USE_TCGEN_AND_TCMOD: u32 = 0x0008;
/// `LightAll` flag: enable parallax occlusion mapping (`#define USE_PARALLAXMAP`).
pub const LIGHTDEF_USE_PARALLAXMAP: u32 = 0x0010;
/// `LightAll` flag: enable cascaded sun shadow mapping (`#define USE_SHADOWMAP`).
pub const LIGHTDEF_USE_SHADOWMAP: u32 = 0x0020;
/// `LightAll` flag: enable entity skeletal bone animation (`#define USE_BONE_ANIMATION`).
pub const LIGHTDEF_ENTITY_BONE_ANIMATION: u32 = 0x0040;
/// `LightAll` material flag: enable tangent-space normal mapping (`#define USE_NORMALMAP`).
pub const LIGHTDEF_USE_NORMALMAP: u32 = 0x0080;
/// `LightAll` material flag: enable directional deluxe mapping (`#define USE_DELUXEMAP`).
pub const LIGHTDEF_USE_DELUXEMAP: u32 = 0x0100;
/// `LightAll` material flag: enable specular reflection mapping (`#define USE_SPECULARMAP`).
pub const LIGHTDEF_USE_SPECULARMAP: u32 = 0x0200;
/// `LightAll` material flag: enable environment cubemap reflections (`#define USE_CUBEMAP`).
pub const LIGHTDEF_USE_CUBEMAP: u32 = 0x0400;
/// Bitmask of all valid `LIGHTDEF_*` permutation flags.
pub const LIGHTDEF_ALL: u32 = 0x07FF;

/// `FogPass` shader flag: enable vertex deformation (`#define USE_DEFORM_VERTEXES`).
pub const FOGDEF_USE_DEFORM_VERTEXES: u32 = 0x0001;
/// `FogPass` shader flag: enable MD3 vertex animation (`#define USE_VERTEX_ANIMATION`).
pub const FOGDEF_USE_VERTEX_ANIMATION: u32 = 0x0002;
/// `FogPass` shader flag: enable skeletal animation (`#define USE_BONE_ANIMATION`).
pub const FOGDEF_USE_BONE_ANIMATION: u32 = 0x0004;

/// `DLight` shader flag: enable vertex deformation (`#define USE_DEFORM_VERTEXES`).
pub const DLIGHTDEF_USE_DEFORM_VERTEXES: u32 = 0x0001;

/// `ShadowFill` shader flag: enable MD3 vertex animation (`#define USE_VERTEX_ANIMATION`).
pub const SHADOWMAPDEF_USE_VERTEX_ANIMATION: u32 = 0x0001;
/// `ShadowFill` shader flag: enable skeletal animation (`#define USE_BONE_ANIMATION`).
pub const SHADOWMAPDEF_USE_BONE_ANIMATION: u32 = 0x0002;

/// `CalcLevels4x` shader flag: first luminance reduction pass (`#define FIRST_PASS`).
pub const CALCLEVELSDEF_FIRST_PASS: u32 = 0x0001;

/// `DepthBlur` shader flag: vertical blur axis instead of horizontal (`#define USE_VERTICAL_BLUR`).
pub const DEPTHBLURDEF_VERTICAL: u32 = 0x0001;
/// `DepthBlur` shader flag: omit depth-aware bilateral weights (disables `#define USE_DEPTH`).
pub const DEPTHBLURDEF_NO_DEPTH: u32 = 0x0002;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Errors returned when validating or packing interleaved VAO/VBO buffers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VboError {
    /// VAO name was empty.
    EmptyName,
    /// VAO name length met or exceeded [`MAX_VAO_NAME_LEN`].
    NameTooLong {
        /// Actual byte length of the supplied name.
        len: usize,
        /// Exclusive upper bound (`MAX_QPATH`).
        max_len: usize,
    },
    /// Input vertex slice was empty.
    EmptyVertices,
    /// Input index slice was empty.
    EmptyIndices,
    /// Attribute bitmask had no bits set.
    EmptyAttribMask,
    /// Attribute bitmask contained unsupported or reserved bits.
    UnsupportedAttribMask {
        /// Bits not present in [`ATTR_ALL_KNOWN`].
        unknown_bits: u32,
    },
    /// A triangle index exceeded `verts.len()`.
    IndexOutOfBounds {
        /// Position within the index buffer.
        index_position: usize,
        /// Out-of-bounds vertex index value.
        index: u32,
        /// Available vertex count.
        vertex_count: usize,
    },
    /// Merged vertex count exceeded `u32::MAX`.
    VertexCountOverflow {
        /// Total vertex count that overflowed 32-bit indexing.
        total_vertices: usize,
    },
    /// Merged index count exceeded `u32::MAX`.
    IndexCountOverflow {
        /// Total index count that overflowed 32-bit slice offsets.
        total_indices: usize,
    },
    /// No surfaces were provided to [`merge_surface_vaos`].
    EmptySurfaceBatch,
}

impl fmt::Display for VboError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => write!(f, "VAO name must not be empty"),
            Self::NameTooLong { len, max_len } => {
                write!(f, "VAO name length {len} exceeds maximum {max_len} bytes")
            }
            Self::EmptyVertices => write!(f, "VAO requires at least one vertex"),
            Self::EmptyIndices => write!(f, "VAO requires at least one index"),
            Self::EmptyAttribMask => {
                write!(f, "VAO attribute mask must enable at least one attribute")
            }
            Self::UnsupportedAttribMask { unknown_bits } => {
                write!(
                    f,
                    "VAO attribute mask contains unsupported bits: 0x{unknown_bits:08x}"
                )
            }
            Self::IndexOutOfBounds {
                index_position,
                index,
                vertex_count,
            } => write!(
                f,
                "index[{index_position}] = {index} is out of bounds for {vertex_count} vertices"
            ),
            Self::VertexCountOverflow { total_vertices } => {
                write!(f, "merged vertex count {total_vertices} exceeds u32::MAX")
            }
            Self::IndexCountOverflow { total_indices } => {
                write!(f, "merged index count {total_indices} exceeds u32::MAX")
            }
            Self::EmptySurfaceBatch => write!(f, "cannot merge an empty surface batch into a VAO"),
        }
    }
}

impl std::error::Error for VboError {}

// ---------------------------------------------------------------------------
// Interleaved VAO/VBO types (`tr_vbo.c`)
// ---------------------------------------------------------------------------

/// Scalar element representation used inside packed vertex buffers.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum VaoComponentType {
    /// 32-bit IEEE-754 floating-point value (`GL_FLOAT`).
    F32,
    /// 16-bit signed integer (`GL_SHORT`).
    I16,
    /// 16-bit unsigned integer (`GL_UNSIGNED_SHORT`).
    U16,
    /// 8-bit unsigned integer (`GL_UNSIGNED_BYTE`).
    U8,
}

impl VaoComponentType {
    /// Size in bytes of a single scalar component.
    pub const fn byte_size(self) -> usize {
        match self {
            Self::F32 => 4,
            Self::I16 | Self::U16 => 2,
            Self::U8 => 1,
        }
    }
}

/// Vertex attribute semantic supported by the GL2 VAO packer (`tr_vbo.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum VaoAttribKind {
    /// 3D vertex position (`attr_Position`, location 0, `3 x f32`).
    Position,
    /// Surface normal (`attr_Normal`, location 4, `4 x i16` normalized).
    Normal,
    /// Tangent vector and bitangent handedness (`attr_Tangent`, location 3, `4 x i16` normalized).
    Tangent,
    /// Primary diffuse texture coordinates (`attr_TexCoord0`, location 1, `2 x f32`).
    TexCoord,
    /// Lightmap texture coordinates (`attr_TexCoord1`, location 2, `2 x f32`).
    LightCoord,
    /// Vertex RGBA color (`attr_Color`, location 5, `4 x u16` normalized).
    Color,
    /// Lightmap light direction (`attr_LightDirection`, location 7, `4 x i16` normalized).
    LightDir,
    /// Skeletal bone matrix indices (`attr_BoneIndexes`, location 8, `4 x u8`).
    BoneIndexes,
    /// Skeletal bone blend weights (`attr_BoneWeights`, location 9, `4 x u8` normalized).
    BoneWeights,
}

impl VaoAttribKind {
    /// Canonical interleaved packing order matching `R_CreateVao2` in `tr_vbo.c`.
    pub const PACK_ORDER: [Self; 9] = [
        Self::Position,
        Self::Normal,
        Self::Tangent,
        Self::TexCoord,
        Self::LightCoord,
        Self::Color,
        Self::LightDir,
        Self::BoneIndexes,
        Self::BoneWeights,
    ];

    /// Exact Quake III GL2 vertex attribute binding location (`ATTR_INDEX_*`).
    pub const fn location(self) -> u32 {
        match self {
            Self::Position => ATTR_INDEX_POSITION,
            Self::Normal => ATTR_INDEX_NORMAL,
            Self::Tangent => ATTR_INDEX_TANGENT,
            Self::TexCoord => ATTR_INDEX_TEXCOORD,
            Self::LightCoord => ATTR_INDEX_LIGHTCOORD,
            Self::Color => ATTR_INDEX_COLOR,
            Self::LightDir => ATTR_INDEX_LIGHTDIRECTION,
            Self::BoneIndexes => ATTR_INDEX_BONE_INDEXES,
            Self::BoneWeights => ATTR_INDEX_BONE_WEIGHTS,
        }
    }

    /// Bitmask bit corresponding to this attribute (`1 << location`).
    pub const fn bit(self) -> u32 {
        1 << self.location()
    }

    /// GLSL attribute identifier bound via `glBindAttribLocation` in `tr_glsl.c`.
    pub const fn glsl_name(self) -> &'static str {
        match self {
            Self::Position => "attr_Position",
            Self::Normal => "attr_Normal",
            Self::Tangent => "attr_Tangent",
            Self::TexCoord => "attr_TexCoord0",
            Self::LightCoord => "attr_TexCoord1",
            Self::Color => "attr_Color",
            Self::LightDir => "attr_LightDirection",
            Self::BoneIndexes => "attr_BoneIndexes",
            Self::BoneWeights => "attr_BoneWeights",
        }
    }

    /// Number of scalar components stored in the VBO for this attribute.
    pub const fn components(self) -> u8 {
        match self {
            Self::Position => 3,
            Self::TexCoord | Self::LightCoord => 2,
            Self::Normal
            | Self::Tangent
            | Self::Color
            | Self::LightDir
            | Self::BoneIndexes
            | Self::BoneWeights => 4,
        }
    }

    /// Packed scalar representation in the vertex byte stream.
    pub const fn component_type(self) -> VaoComponentType {
        match self {
            Self::Position | Self::TexCoord | Self::LightCoord => VaoComponentType::F32,
            Self::Normal | Self::Tangent | Self::LightDir => VaoComponentType::I16,
            Self::Color => VaoComponentType::U16,
            Self::BoneIndexes | Self::BoneWeights => VaoComponentType::U8,
        }
    }

    /// Whether the GPU normalizes integer values into `[-1, 1]` or `[0, 1]`.
    pub const fn normalized(self) -> bool {
        matches!(
            self,
            Self::Normal | Self::Tangent | Self::Color | Self::LightDir | Self::BoneWeights
        )
    }

    /// Packed byte size of one vertex's data for this attribute.
    pub const fn byte_size(self) -> usize {
        match self {
            Self::Position => 12,
            Self::Normal
            | Self::Tangent
            | Self::TexCoord
            | Self::LightCoord
            | Self::Color
            | Self::LightDir => 8,
            Self::BoneIndexes | Self::BoneWeights => 4,
        }
    }

    /// Required byte alignment within an interleaved vertex record.
    pub const fn alignment(self) -> usize {
        let _ = self;
        4
    }
}

/// Interleaved vertex attribute pointer descriptor (`vaoAttrib_t`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VaoAttribDesc {
    /// Semantic kind of this attribute.
    pub kind: VaoAttribKind,
    /// OpenGL vertex attribute location (`ATTR_INDEX_*`).
    pub location: u32,
    /// Number of scalar components per vertex (`2`, `3`, or `4`).
    pub components: u8,
    /// Scalar representation in the packed vertex buffer.
    pub component_type: VaoComponentType,
    /// Byte offset of this attribute from the start of a vertex record.
    pub offset: usize,
    /// Interleaved stride in bytes between consecutive vertices.
    pub stride: usize,
    /// Whether integer components are normalized on vertex fetch.
    pub normalized: bool,
}

/// Unpacked floating-point vertex input for [`build_packed_vao`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VaoVertexInput {
    /// Object/world-space position.
    pub position: [f32; 3],
    /// Unit surface normal.
    pub normal: [f32; 3],
    /// Tangent vector `(x, y, z)` and bitangent handedness `w` (`+1.0` or `-1.0`).
    pub tangent: [f32; 4],
    /// Primary diffuse texture coordinates `(s, t)`.
    pub texcoord: [f32; 2],
    /// Lightmap texture coordinates `(s, t)`.
    pub lightcoord: [f32; 2],
    /// Normalized RGBA color in `[0.0, 1.0]`.
    pub color: [f32; 4],
    /// Unit dominant light direction vector.
    pub lightdir: [f32; 3],
}

impl From<&DrawVert> for VaoVertexInput {
    fn from(vert: &DrawVert) -> Self {
        let tangent = orthogonal_tangent(vert.normal);
        Self {
            position: vert.xyz,
            normal: vert.normal,
            tangent,
            texcoord: vert.st,
            lightcoord: vert.lightmap,
            color: [
                f32::from(vert.color[0]) / 255.0,
                f32::from(vert.color[1]) / 255.0,
                f32::from(vert.color[2]) / 255.0,
                f32::from(vert.color[3]) / 255.0,
            ],
            lightdir: vert.normal,
        }
    }
}

/// Packed interleaved vertex and index buffers ready for GL2 VBO/IBO upload (`vao_t`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackedVaoBuffer {
    /// Debug name (`vao->name`).
    pub name: String,
    /// Little-endian interleaved vertex byte buffer (`GL_ARRAY_BUFFER`).
    pub vertex_bytes: Vec<u8>,
    /// Little-endian `u32` triangle index byte buffer (`GL_ELEMENT_ARRAY_BUFFER`).
    pub index_bytes: Vec<u8>,
    /// Number of vertices stored in `vertex_bytes`.
    pub vertex_count: usize,
    /// Number of `u32` indices stored in `index_bytes`.
    pub index_count: usize,
    /// Interleaved byte stride per vertex.
    pub stride: usize,
    /// Active vertex attribute descriptors in offset order.
    pub attribs: Vec<VaoAttribDesc>,
}

impl PackedVaoBuffer {
    /// Looks up an attribute descriptor by semantic kind.
    pub fn attrib(&self, kind: VaoAttribKind) -> Option<&VaoAttribDesc> {
        self.attribs.iter().find(|desc| desc.kind == kind)
    }

    /// Unpacks a single vertex back into floating-point representation.
    ///
    /// Returns `None` if `vertex_index >= self.vertex_count`.
    pub fn unpack_vertex(&self, vertex_index: usize) -> Option<VaoVertexInput> {
        if vertex_index >= self.vertex_count {
            return None;
        }
        let base = vertex_index.checked_mul(self.stride)?;
        let record = self
            .vertex_bytes
            .get(base..base.checked_add(self.stride)?)?;
        let mut out = VaoVertexInput::default();

        for desc in &self.attribs {
            let end = desc.offset.checked_add(desc.kind.byte_size())?;
            let slice = record.get(desc.offset..end)?;
            match desc.kind {
                VaoAttribKind::Position => {
                    out.position = [
                        read_f32_le(slice, 0)?,
                        read_f32_le(slice, 4)?,
                        read_f32_le(slice, 8)?,
                    ];
                }
                VaoAttribKind::Normal => {
                    let packed = [
                        read_i16_le(slice, 0)?,
                        read_i16_le(slice, 2)?,
                        read_i16_le(slice, 4)?,
                        read_i16_le(slice, 6)?,
                    ];
                    out.normal = vao_unpack_normal(packed);
                }
                VaoAttribKind::Tangent => {
                    let packed = [
                        read_i16_le(slice, 0)?,
                        read_i16_le(slice, 2)?,
                        read_i16_le(slice, 4)?,
                        read_i16_le(slice, 6)?,
                    ];
                    out.tangent = vao_unpack_tangent(packed);
                }
                VaoAttribKind::TexCoord => {
                    out.texcoord = [read_f32_le(slice, 0)?, read_f32_le(slice, 4)?];
                }
                VaoAttribKind::LightCoord => {
                    out.lightcoord = [read_f32_le(slice, 0)?, read_f32_le(slice, 4)?];
                }
                VaoAttribKind::Color => {
                    let packed = [
                        read_u16_le(slice, 0)?,
                        read_u16_le(slice, 2)?,
                        read_u16_le(slice, 4)?,
                        read_u16_le(slice, 6)?,
                    ];
                    out.color = vao_unpack_color(packed);
                }
                VaoAttribKind::LightDir => {
                    let packed = [
                        read_i16_le(slice, 0)?,
                        read_i16_le(slice, 2)?,
                        read_i16_le(slice, 4)?,
                        read_i16_le(slice, 6)?,
                    ];
                    out.lightdir = vao_unpack_normal(packed);
                }
                VaoAttribKind::BoneIndexes | VaoAttribKind::BoneWeights => {}
            }
        }

        Some(out)
    }

    /// Decodes the little-endian `index_bytes` payload back into `u32` indices.
    pub fn unpack_indices(&self) -> Vec<u32> {
        self.index_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&chunk| u32::from_le_bytes(chunk))
            .collect()
    }
}

/// Draw range slice for one surface inside a merged static world VAO.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VaoDrawSlice {
    /// Starting index offset inside the merged index buffer.
    pub first_index: u32,
    /// Number of indices belonging to this surface.
    pub index_count: u32,
    /// Lowest global vertex index referenced by this surface.
    pub min_vertex: u32,
    /// Highest global vertex index referenced by this surface.
    pub max_vertex: u32,
}

/// Borrowed vertex/index slices for a single surface passed to [`merge_surface_vaos`].
#[derive(Clone, Copy, Debug)]
pub struct VaoSurfaceInput<'a> {
    /// Vertices for this surface.
    pub verts: &'a [VaoVertexInput],
    /// Surface-local triangle indices in `0..verts.len()`.
    pub indices: &'a [u32],
}

/// Batched static world VAO along with per-surface draw slices.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedVaoBatch {
    /// Single interleaved vertex and index buffer containing all merged surfaces.
    pub buffer: PackedVaoBuffer,
    /// Per-surface index ranges and vertex bounds in input order.
    pub slices: Vec<VaoDrawSlice>,
}

// ---------------------------------------------------------------------------
// Normalized integer packing helpers (`R_VaoPack*` / `R_VaoUnpack*`)
// ---------------------------------------------------------------------------

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "input is finite and clamped to [-32767.0, 32767.0] before i16 conversion"
)]
fn pack_snorm16(value: f32) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    let clamped = value.clamp(-1.0, 1.0);
    let scaled = clamped * 32_767.0 + if clamped > 0.0 { 0.5 } else { -0.5 };
    scaled.clamp(-32_767.0, 32_767.0) as i16
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "input is finite and clamped to [0.0, 65535.0] before u16 conversion"
)]
fn pack_unorm16(value: f32) -> u16 {
    if !value.is_finite() {
        return 0;
    }
    let clamped = value.clamp(0.0, 1.0);
    let scaled = clamped * 65_535.0 + 0.5;
    scaled.clamp(0.0, 65_535.0) as u16
}

/// Packs a 3D unit normal into 4 signed 16-bit normalized integers (`R_VaoPackNormal`).
pub fn vao_pack_normal(normal: [f32; 3]) -> [i16; 4] {
    [
        pack_snorm16(normal[0]),
        pack_snorm16(normal[1]),
        pack_snorm16(normal[2]),
        0,
    ]
}

/// Unpacks 4 signed 16-bit normalized integers back into a 3D normal (`R_VaoUnpackNormal`).
pub fn vao_unpack_normal(packed: [i16; 4]) -> [f32; 3] {
    [
        f32::from(packed[0]) / 32_767.0,
        f32::from(packed[1]) / 32_767.0,
        f32::from(packed[2]) / 32_767.0,
    ]
}

/// Packs a 4D tangent vector into 4 signed 16-bit normalized integers (`R_VaoPackTangent`).
pub fn vao_pack_tangent(tangent: [f32; 4]) -> [i16; 4] {
    [
        pack_snorm16(tangent[0]),
        pack_snorm16(tangent[1]),
        pack_snorm16(tangent[2]),
        pack_snorm16(tangent[3]),
    ]
}

/// Unpacks 4 signed 16-bit normalized integers back into a 4D tangent (`R_VaoUnpackTangent`).
pub fn vao_unpack_tangent(packed: [i16; 4]) -> [f32; 4] {
    [
        f32::from(packed[0]) / 32_767.0,
        f32::from(packed[1]) / 32_767.0,
        f32::from(packed[2]) / 32_767.0,
        f32::from(packed[3]) / 32_767.0,
    ]
}

/// Packs normalized RGBA `[0.0, 1.0]` color components into 4 `u16` values (`R_VaoPackColor`).
pub fn vao_pack_color(color: [f32; 4]) -> [u16; 4] {
    [
        pack_unorm16(color[0]),
        pack_unorm16(color[1]),
        pack_unorm16(color[2]),
        pack_unorm16(color[3]),
    ]
}

/// Unpacks 4 normalized `u16` color components back into `[0.0, 1.0]` floats.
pub fn vao_unpack_color(packed: [u16; 4]) -> [f32; 4] {
    [
        f32::from(packed[0]) / 65_535.0,
        f32::from(packed[1]) / 65_535.0,
        f32::from(packed[2]) / 65_535.0,
        f32::from(packed[3]) / 65_535.0,
    ]
}

// ---------------------------------------------------------------------------
// VAO layout & packing (`R_CreateVao2`, `VaoCache_Commit`)
// ---------------------------------------------------------------------------

const fn align_up(value: usize, align: usize) -> usize {
    if align <= 1 {
        return value;
    }
    let rem = value % align;
    if rem == 0 {
        value
    } else {
        value + (align - rem)
    }
}

fn read_f32_le(bytes: &[u8], offset: usize) -> Option<f32> {
    let chunk = bytes.get(offset..offset.checked_add(4)?)?;
    Some(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

fn read_i16_le(bytes: &[u8], offset: usize) -> Option<i16> {
    let chunk = bytes.get(offset..offset.checked_add(2)?)?;
    Some(i16::from_le_bytes([chunk[0], chunk[1]]))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let chunk = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([chunk[0], chunk[1]]))
}

fn orthogonal_tangent(normal: [f32; 3]) -> [f32; 4] {
    let axis = if normal[2].abs() < 0.9 {
        [0.0_f32, 0.0, 1.0]
    } else {
        [1.0_f32, 0.0, 0.0]
    };
    let tx = axis[1] * normal[2] - axis[2] * normal[1];
    let ty = axis[2] * normal[0] - axis[0] * normal[2];
    let tz = axis[0] * normal[1] - axis[1] * normal[0];
    let len = (tx * tx + ty * ty + tz * tz).sqrt();
    if len > 1e-6 {
        [tx / len, ty / len, tz / len, 1.0]
    } else {
        [1.0, 0.0, 0.0, 1.0]
    }
}

/// Computes the interleaved byte stride and attribute layout for `attrib_mask`.
///
/// # Errors
///
/// Returns [`VboError::EmptyAttribMask`] if `attrib_mask == 0`, or
/// [`VboError::UnsupportedAttribMask`] if any bit outside [`ATTR_ALL_KNOWN`] is set.
pub fn compute_vao_layout(attrib_mask: u32) -> Result<(usize, Vec<VaoAttribDesc>), VboError> {
    if attrib_mask == 0 {
        return Err(VboError::EmptyAttribMask);
    }
    let unknown_bits = attrib_mask & !ATTR_ALL_KNOWN;
    if unknown_bits != 0 {
        return Err(VboError::UnsupportedAttribMask { unknown_bits });
    }

    let mut attribs = Vec::new();
    let mut offset = 0_usize;

    for kind in VaoAttribKind::PACK_ORDER {
        if (attrib_mask & kind.bit()) == 0 {
            continue;
        }
        offset = align_up(offset, kind.alignment());
        attribs.push(VaoAttribDesc {
            kind,
            location: kind.location(),
            components: kind.components(),
            component_type: kind.component_type(),
            offset,
            stride: 0,
            normalized: kind.normalized(),
        });
        offset += kind.byte_size();
    }

    let stride = align_up(offset, 4);
    for desc in &mut attribs {
        desc.stride = stride;
    }

    Ok((stride, attribs))
}

/// Packs vertices and triangle indices into an interleaved little-endian VAO buffer.
///
/// Matches `R_CreateVao2` in `code/renderergl2/tr_vbo.c`: validates the name length,
/// non-empty buffers, attribute mask, and every index against `verts.len()`.
///
/// # Errors
///
/// Returns a [`VboError`] if the name, buffers, attribute mask, or indices fail validation.
pub fn build_packed_vao(
    name: &str,
    verts: &[VaoVertexInput],
    indices: &[u32],
    attrib_mask: u32,
) -> Result<PackedVaoBuffer, VboError> {
    if name.is_empty() {
        return Err(VboError::EmptyName);
    }
    if name.len() >= MAX_VAO_NAME_LEN {
        return Err(VboError::NameTooLong {
            len: name.len(),
            max_len: MAX_VAO_NAME_LEN,
        });
    }
    if verts.is_empty() {
        return Err(VboError::EmptyVertices);
    }
    if indices.is_empty() {
        return Err(VboError::EmptyIndices);
    }

    let (stride, attribs) = compute_vao_layout(attrib_mask)?;

    let vertex_count = verts.len();
    for (index_position, &index) in indices.iter().enumerate() {
        let index_usize = usize::try_from(index).unwrap_or(usize::MAX);
        if index_usize >= vertex_count {
            return Err(VboError::IndexOutOfBounds {
                index_position,
                index,
                vertex_count,
            });
        }
    }

    let mut vertex_bytes = vec![0_u8; vertex_count.saturating_mul(stride)];
    for (v_idx, vert) in verts.iter().enumerate() {
        let row_start = v_idx.saturating_mul(stride);
        for desc in &attribs {
            let dst_start = row_start + desc.offset;
            match desc.kind {
                VaoAttribKind::Position => {
                    write_f32_slice(&mut vertex_bytes, dst_start, &vert.position);
                }
                VaoAttribKind::Normal => {
                    let packed = vao_pack_normal(vert.normal);
                    write_i16_slice(&mut vertex_bytes, dst_start, &packed);
                }
                VaoAttribKind::Tangent => {
                    let packed = vao_pack_tangent(vert.tangent);
                    write_i16_slice(&mut vertex_bytes, dst_start, &packed);
                }
                VaoAttribKind::TexCoord => {
                    write_f32_slice(&mut vertex_bytes, dst_start, &vert.texcoord);
                }
                VaoAttribKind::LightCoord => {
                    write_f32_slice(&mut vertex_bytes, dst_start, &vert.lightcoord);
                }
                VaoAttribKind::Color => {
                    let packed = vao_pack_color(vert.color);
                    write_u16_slice(&mut vertex_bytes, dst_start, &packed);
                }
                VaoAttribKind::LightDir => {
                    let packed = vao_pack_normal(vert.lightdir);
                    write_i16_slice(&mut vertex_bytes, dst_start, &packed);
                }
                VaoAttribKind::BoneIndexes => {
                    write_u8_slice(&mut vertex_bytes, dst_start, &[0, 0, 0, 0]);
                }
                VaoAttribKind::BoneWeights => {
                    write_u8_slice(&mut vertex_bytes, dst_start, &[255, 0, 0, 0]);
                }
            }
        }
    }

    let mut index_bytes = Vec::with_capacity(indices.len().saturating_mul(4));
    for &idx in indices {
        index_bytes.extend_from_slice(&idx.to_le_bytes());
    }

    Ok(PackedVaoBuffer {
        name: name.to_owned(),
        vertex_bytes,
        index_bytes,
        vertex_count,
        index_count: indices.len(),
        stride,
        attribs,
    })
}

fn write_f32_slice(buf: &mut [u8], offset: usize, values: &[f32]) {
    for (i, &val) in values.iter().enumerate() {
        let start = offset + i * 4;
        if let Some(dst) = buf.get_mut(start..start + 4) {
            dst.copy_from_slice(&val.to_le_bytes());
        }
    }
}

fn write_i16_slice(buf: &mut [u8], offset: usize, values: &[i16]) {
    for (i, &val) in values.iter().enumerate() {
        let start = offset + i * 2;
        if let Some(dst) = buf.get_mut(start..start + 2) {
            dst.copy_from_slice(&val.to_le_bytes());
        }
    }
}

fn write_u16_slice(buf: &mut [u8], offset: usize, values: &[u16]) {
    for (i, &val) in values.iter().enumerate() {
        let start = offset + i * 2;
        if let Some(dst) = buf.get_mut(start..start + 2) {
            dst.copy_from_slice(&val.to_le_bytes());
        }
    }
}

fn write_u8_slice(buf: &mut [u8], offset: usize, values: &[u8]) {
    if let Some(dst) = buf.get_mut(offset..offset + values.len()) {
        dst.copy_from_slice(values);
    }
}

/// Merges multiple surface vertex/index buffers into a single static world VAO.
///
/// Each input surface receives a [`VaoDrawSlice`] recording its starting index,
/// index count, and `[min_vertex, max_vertex]` bounds within the merged VAO.
///
/// # Errors
///
/// Returns a [`VboError`] if `surfaces` is empty, any surface has empty geometry
/// or out-of-bounds local indices, or the merged counts overflow `u32`.
pub fn merge_surface_vaos(
    name: &str,
    surfaces: &[VaoSurfaceInput<'_>],
    attrib_mask: u32,
) -> Result<MergedVaoBatch, VboError> {
    if surfaces.is_empty() {
        return Err(VboError::EmptySurfaceBatch);
    }

    let total_verts: usize = surfaces.iter().map(|s| s.verts.len()).sum();
    let total_indices: usize = surfaces.iter().map(|s| s.indices.len()).sum();
    if u32::try_from(total_verts).is_err() {
        return Err(VboError::VertexCountOverflow {
            total_vertices: total_verts,
        });
    }
    if u32::try_from(total_indices).is_err() {
        return Err(VboError::IndexCountOverflow { total_indices });
    }

    let mut merged_verts = Vec::with_capacity(total_verts);
    let mut merged_indices = Vec::with_capacity(total_indices);
    let mut slices = Vec::with_capacity(surfaces.len());

    for surf in surfaces {
        if surf.verts.is_empty() {
            return Err(VboError::EmptyVertices);
        }
        if surf.indices.is_empty() {
            return Err(VboError::EmptyIndices);
        }

        let base_vertex =
            u32::try_from(merged_verts.len())
                .ok()
                .ok_or(VboError::VertexCountOverflow {
                    total_vertices: merged_verts.len(),
                })?;
        let first_index =
            u32::try_from(merged_indices.len())
                .ok()
                .ok_or(VboError::IndexCountOverflow {
                    total_indices: merged_indices.len(),
                })?;
        let index_count =
            u32::try_from(surf.indices.len())
                .ok()
                .ok_or(VboError::IndexCountOverflow {
                    total_indices: surf.indices.len(),
                })?;

        let mut min_vertex = u32::MAX;
        let mut max_vertex = 0_u32;

        for (index_position, &local_idx) in surf.indices.iter().enumerate() {
            let local_usize = usize::try_from(local_idx).unwrap_or(usize::MAX);
            if local_usize >= surf.verts.len() {
                return Err(VboError::IndexOutOfBounds {
                    index_position,
                    index: local_idx,
                    vertex_count: surf.verts.len(),
                });
            }
            let global_idx =
                base_vertex
                    .checked_add(local_idx)
                    .ok_or(VboError::VertexCountOverflow {
                        total_vertices: merged_verts.len().saturating_add(local_usize),
                    })?;
            min_vertex = min_vertex.min(global_idx);
            max_vertex = max_vertex.max(global_idx);
            merged_indices.push(global_idx);
        }

        merged_verts.extend_from_slice(surf.verts);
        slices.push(VaoDrawSlice {
            first_index,
            index_count,
            min_vertex,
            max_vertex,
        });
    }

    let buffer = build_packed_vao(name, &merged_verts, &merged_indices, attrib_mask)?;
    Ok(MergedVaoBatch { buffer, slices })
}

/// Extracts triangle geometry from a BSP [`WorldSurface`] for static VAO packing.
///
/// Converts `Face`, `Triangles`, and subdivided Bezier `Grid` surfaces into
/// [`VaoVertexInput`] vertices and `u32` triangle indices. Returns `None` for
/// point `Flare` surfaces or degenerate geometry with no triangles.
pub fn world_surface_to_vao_geometry(
    surface: &WorldSurface,
) -> Option<(Vec<VaoVertexInput>, Vec<u32>)> {
    match surface {
        WorldSurface::Face { verts, indices, .. }
        | WorldSurface::Triangles { verts, indices, .. } => {
            if verts.is_empty() || indices.is_empty() {
                return None;
            }
            let converted = verts.iter().map(VaoVertexInput::from).collect();
            Some((converted, indices.clone()))
        }
        WorldSurface::Grid { mesh, .. } => {
            if mesh.width < 2 || mesh.height < 2 || mesh.verts.len() < mesh.width * mesh.height {
                return None;
            }
            let converted: Vec<VaoVertexInput> =
                mesh.verts.iter().map(VaoVertexInput::from).collect();
            let quad_count = (mesh.width - 1) * (mesh.height - 1);
            let mut indices = Vec::with_capacity(quad_count * 6);
            for row in 0..(mesh.height - 1) {
                for col in 0..(mesh.width - 1) {
                    let v00 = u32::try_from(row * mesh.width + col).ok()?;
                    let v10 = u32::try_from(row * mesh.width + col + 1).ok()?;
                    let v01 = u32::try_from((row + 1) * mesh.width + col).ok()?;
                    let v11 = u32::try_from((row + 1) * mesh.width + col + 1).ok()?;
                    indices.extend_from_slice(&[v00, v10, v01, v10, v11, v01]);
                }
            }
            Some((converted, indices))
        }
        WorldSurface::Flare { .. } => None,
    }
}

// ---------------------------------------------------------------------------
// GLSL shader permutation & uniform synthesizer (`tr_glsl.c`)
// ---------------------------------------------------------------------------

/// GLSL program families instantiated by `GLSL_InitGPUShaders` (`tr_glsl.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum GlslProgramFamily {
    /// Generic unlit/stage shader (`generic_vp.glsl` / `generic_fp.glsl`).
    Generic,
    /// Full lighting & material shader (`lightall_vp.glsl` / `lightall_fp.glsl`).
    LightAll,
    /// Shadow map depth fill shader (`shadowfill_vp.glsl` / `shadowfill_fp.glsl`).
    ShadowFill,
    /// Projected entity shadow shader (`pshadow_vp.glsl` / `pshadow_fp.glsl`).
    PShadow,
    /// Volumetric fog pass shader (`fogpass_vp.glsl` / `fogpass_fp.glsl`).
    FogPass,
    /// Dynamic point light pass shader (`dlight_vp.glsl` / `dlight_fp.glsl`).
    DLight,
    /// Bokeh depth-of-field / bloom filter (`bokeh_vp.glsl` / `bokeh_fp.glsl`).
    Bokeh,
    /// HDR tone mapping pass (`tonemap_vp.glsl` / `tonemap_fp.glsl`).
    ToneMap,
    /// 4x luminance histogram reduction (`calclevels4x_vp.glsl` / `calclevels4x_fp.glsl`).
    CalcLevels4x,
    /// Screen-space ambient occlusion (`ssao_vp.glsl` / `ssao_fp.glsl`).
    Ssao,
    /// Bilateral depth-aware blur (`depthblur_vp.glsl` / `depthblur_fp.glsl`).
    DepthBlur,
}

impl GlslProgramFamily {
    /// All 11 GLSL program families in canonical order.
    pub const ALL: [Self; 11] = [
        Self::Generic,
        Self::LightAll,
        Self::ShadowFill,
        Self::PShadow,
        Self::FogPass,
        Self::DLight,
        Self::Bokeh,
        Self::ToneMap,
        Self::CalcLevels4x,
        Self::Ssao,
        Self::DepthBlur,
    ];

    /// ioq3 shader stem name used in `code/renderergl2/tr_glsl.c`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::LightAll => "lightall",
            Self::ShadowFill => "shadowfill",
            Self::PShadow => "pshadow",
            Self::FogPass => "fogpass",
            Self::DLight => "dlight",
            Self::Bokeh => "bokeh",
            Self::ToneMap => "tonemap",
            Self::CalcLevels4x => "calclevels4x",
            Self::Ssao => "ssao",
            Self::DepthBlur => "depthBlur",
        }
    }

    /// Vertex attribute bitmask bound for this program family and variant (`tr_glsl.c`).
    pub const fn required_attribs(self, variant_flags: u32) -> u32 {
        match self {
            Self::Generic => {
                let mut attribs =
                    ATTR_POSITION | ATTR_TEXCOORD | ATTR_LIGHTCOORD | ATTR_NORMAL | ATTR_COLOR;
                if (variant_flags & GENERICDEF_USE_VERTEX_ANIMATION) == 0
                    && (variant_flags & GENERICDEF_USE_BONE_ANIMATION) != 0
                {
                    attribs |= ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS;
                }
                attribs
            }
            Self::LightAll => {
                let mut attribs = ATTR_POSITION | ATTR_TEXCOORD | ATTR_COLOR | ATTR_NORMAL;
                let light_type = variant_flags & LIGHTDEF_LIGHTTYPE_MASK;
                if light_type == LIGHTDEF_USE_LIGHTMAP {
                    attribs |= ATTR_LIGHTCOORD | ATTR_LIGHTDIRECTION;
                } else if light_type == LIGHTDEF_USE_LIGHT_VERTEX {
                    attribs |= ATTR_LIGHTDIRECTION;
                }
                if (variant_flags & (LIGHTDEF_USE_NORMALMAP | LIGHTDEF_USE_PARALLAXMAP)) != 0 {
                    attribs |= ATTR_TANGENT;
                }
                if (variant_flags & LIGHTDEF_ENTITY_VERTEX_ANIMATION) == 0
                    && (variant_flags & LIGHTDEF_ENTITY_BONE_ANIMATION) != 0
                {
                    attribs |= ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS;
                }
                attribs
            }
            Self::ShadowFill => {
                let mut attribs = ATTR_POSITION | ATTR_NORMAL | ATTR_TEXCOORD;
                if (variant_flags & SHADOWMAPDEF_USE_VERTEX_ANIMATION) == 0
                    && (variant_flags & SHADOWMAPDEF_USE_BONE_ANIMATION) != 0
                {
                    attribs |= ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS;
                }
                attribs
            }
            Self::PShadow => ATTR_POSITION | ATTR_NORMAL,
            Self::FogPass => {
                let mut attribs = ATTR_POSITION | ATTR_NORMAL | ATTR_TEXCOORD;
                if (variant_flags & FOGDEF_USE_VERTEX_ANIMATION) == 0
                    && (variant_flags & FOGDEF_USE_BONE_ANIMATION) != 0
                {
                    attribs |= ATTR_BONE_INDEXES | ATTR_BONE_WEIGHTS;
                }
                attribs
            }
            Self::DLight => ATTR_POSITION | ATTR_NORMAL | ATTR_TEXCOORD,
            Self::Bokeh | Self::ToneMap | Self::CalcLevels4x | Self::Ssao | Self::DepthBlur => {
                ATTR_POSITION | ATTR_TEXCOORD
            }
        }
    }
}

/// Synthesized GLSL vertex/fragment shader pair and active uniform list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlslShaderSource {
    /// Shader program family.
    pub family: GlslProgramFamily,
    /// Variant permutation flags.
    pub variant_flags: u32,
    /// Common `#version` and `#define` preprocessor preamble.
    pub defines_header: String,
    /// Synthesized GLSL vertex shader source.
    pub vertex_source: String,
    /// Synthesized GLSL fragment shader source.
    pub fragment_source: String,
    /// Active uniform identifiers matching `uniformsInfo` in `tr_glsl.c`.
    pub uniforms: Vec<&'static str>,
}

fn push_unique_uniform(uniforms: &mut Vec<&'static str>, name: &'static str) {
    if !uniforms.contains(&name) {
        uniforms.push(name);
    }
}

fn append_lightall_defines(header: &mut String, variant_flags: u32) {
    let light_type = variant_flags & LIGHTDEF_LIGHTTYPE_MASK;
    let has_normal_or_spec = (variant_flags
        & (LIGHTDEF_USE_NORMALMAP | LIGHTDEF_USE_SPECULARMAP | LIGHTDEF_USE_PARALLAXMAP))
        != 0;
    if light_type != 0 {
        header.push_str("#define USE_LIGHT\n");
        if !has_normal_or_spec {
            header.push_str("#define USE_FAST_LIGHT\n");
        }
        match light_type {
            LIGHTDEF_USE_LIGHTMAP => header.push_str("#define USE_LIGHTMAP\n"),
            LIGHTDEF_USE_LIGHT_VECTOR => header.push_str("#define USE_LIGHT_VECTOR\n"),
            LIGHTDEF_USE_LIGHT_VERTEX => header.push_str("#define USE_LIGHT_VERTEX\n"),
            _ => {}
        }
    }
    if (variant_flags & LIGHTDEF_USE_NORMALMAP) != 0 {
        header.push_str("#define USE_NORMALMAP\n");
    }
    if (variant_flags & LIGHTDEF_USE_DELUXEMAP) != 0 {
        header.push_str("#define USE_DELUXEMAP\n");
    }
    if (variant_flags & LIGHTDEF_USE_SPECULARMAP) != 0 {
        header.push_str("#define USE_SPECULARMAP\n");
    }
    if (variant_flags & LIGHTDEF_USE_PARALLAXMAP) != 0 {
        header.push_str("#define USE_PARALLAXMAP\n");
    }
    if (variant_flags & LIGHTDEF_USE_SHADOWMAP) != 0 {
        header.push_str("#define USE_SHADOWMAP\n#define USE_PRIMARY_LIGHT\n");
    }
    if (variant_flags & LIGHTDEF_USE_TCGEN_AND_TCMOD) != 0 {
        header.push_str("#define USE_TCGEN\n#define USE_TCMOD\n");
    }
    if (variant_flags & LIGHTDEF_USE_CUBEMAP) != 0 {
        header.push_str("#define USE_CUBEMAP\n");
    }
    if (variant_flags & LIGHTDEF_ENTITY_VERTEX_ANIMATION) != 0 {
        header.push_str("#define USE_MODELMATRIX\n#define USE_VERTEX_ANIMATION\n");
    } else if (variant_flags & LIGHTDEF_ENTITY_BONE_ANIMATION) != 0 {
        let _ = writeln!(
            header,
            "#define USE_MODELMATRIX\n#define USE_BONE_ANIMATION\n#define MAX_GLSL_BONES {DEFAULT_MAX_GLSL_BONES}"
        );
    }
}

fn build_defines_header(
    family: GlslProgramFamily,
    variant_flags: u32,
    glsl_version: u32,
) -> String {
    let mut header = String::with_capacity(256);
    let _ = writeln!(header, "#version {glsl_version}");
    header.push_str("#ifndef M_PI\n#define M_PI 3.14159265358979323846\n#endif\n");

    match family {
        GlslProgramFamily::Generic => {
            if (variant_flags & GENERICDEF_USE_DEFORM_VERTEXES) != 0 {
                header.push_str("#define USE_DEFORM_VERTEXES\n");
            }
            if (variant_flags & GENERICDEF_USE_TCGEN_AND_TCMOD) != 0 {
                header.push_str("#define USE_TCGEN\n#define USE_TCMOD\n");
            }
            if (variant_flags & GENERICDEF_USE_VERTEX_ANIMATION) != 0 {
                header.push_str("#define USE_VERTEX_ANIMATION\n");
            } else if (variant_flags & GENERICDEF_USE_BONE_ANIMATION) != 0 {
                let _ = writeln!(
                    header,
                    "#define USE_BONE_ANIMATION\n#define MAX_GLSL_BONES {DEFAULT_MAX_GLSL_BONES}"
                );
            }
            if (variant_flags & GENERICDEF_USE_FOG) != 0 {
                header.push_str("#define USE_FOG\n");
            }
            if (variant_flags & GENERICDEF_USE_RGBAGEN) != 0 {
                header.push_str("#define USE_RGBAGEN\n");
            }
        }
        GlslProgramFamily::LightAll => append_lightall_defines(&mut header, variant_flags),
        GlslProgramFamily::ShadowFill => {
            if (variant_flags & SHADOWMAPDEF_USE_VERTEX_ANIMATION) != 0 {
                header.push_str("#define USE_VERTEX_ANIMATION\n");
            } else if (variant_flags & SHADOWMAPDEF_USE_BONE_ANIMATION) != 0 {
                let _ = writeln!(
                    header,
                    "#define USE_BONE_ANIMATION\n#define MAX_GLSL_BONES {DEFAULT_MAX_GLSL_BONES}"
                );
            }
        }
        GlslProgramFamily::PShadow => {
            header.push_str("#define USE_PCF\n#define USE_DISCARD\n");
        }
        GlslProgramFamily::FogPass => {
            if (variant_flags & FOGDEF_USE_DEFORM_VERTEXES) != 0 {
                header.push_str("#define USE_DEFORM_VERTEXES\n");
            }
            if (variant_flags & FOGDEF_USE_VERTEX_ANIMATION) != 0 {
                header.push_str("#define USE_VERTEX_ANIMATION\n");
            } else if (variant_flags & FOGDEF_USE_BONE_ANIMATION) != 0 {
                let _ = writeln!(
                    header,
                    "#define USE_BONE_ANIMATION\n#define MAX_GLSL_BONES {DEFAULT_MAX_GLSL_BONES}"
                );
            }
        }
        GlslProgramFamily::DLight => {
            if (variant_flags & DLIGHTDEF_USE_DEFORM_VERTEXES) != 0 {
                header.push_str("#define USE_DEFORM_VERTEXES\n");
            }
        }
        GlslProgramFamily::CalcLevels4x => {
            if (variant_flags & CALCLEVELSDEF_FIRST_PASS) != 0 {
                header.push_str("#define FIRST_PASS\n");
            }
        }
        GlslProgramFamily::DepthBlur => {
            if (variant_flags & DEPTHBLURDEF_VERTICAL) != 0 {
                header.push_str("#define USE_VERTICAL_BLUR\n");
            } else {
                header.push_str("#define USE_HORIZONTAL_BLUR\n");
            }
            if (variant_flags & DEPTHBLURDEF_NO_DEPTH) == 0 {
                header.push_str("#define USE_DEPTH\n");
            }
        }
        GlslProgramFamily::Bokeh | GlslProgramFamily::ToneMap | GlslProgramFamily::Ssao => {}
    }

    header
}

fn stage_compat_preamble(glsl_version: u32, stage_kind: StageKind) -> &'static str {
    if glsl_version >= 130 {
        match stage_kind {
            StageKind::Vertex => "#define attribute in\n#define varying out\n",
            StageKind::Fragment => {
                "#define varying in\nout vec4 out_Color;\n#define gl_FragColor out_Color\n#define texture2D texture\n#define textureCubeLod textureLod\n#define shadow2D texture\n"
            }
        }
    } else {
        ""
    }
}

#[derive(Clone, Copy)]
enum StageKind {
    Vertex,
    Fragment,
}

fn append_generic_vertex_decls(
    variant_flags: u32,
    vertex_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec3 attr_Normal;\n\
         attribute vec4 attr_Color;\n\
         attribute vec4 attr_TexCoord0;\n",
    );
    if (variant_flags & GENERICDEF_USE_TCGEN_AND_TCMOD) != 0 {
        vertex_body.push_str("attribute vec4 attr_TexCoord1;\n");
    }
    if (variant_flags & GENERICDEF_USE_VERTEX_ANIMATION) != 0 {
        vertex_body.push_str("attribute vec3 attr_Position2;\nattribute vec3 attr_Normal2;\n");
    } else if (variant_flags & GENERICDEF_USE_BONE_ANIMATION) != 0 {
        vertex_body
            .push_str("attribute vec4 attr_BoneIndexes;\nattribute vec4 attr_BoneWeights;\n");
    }

    vertex_body.push_str(
        "uniform mat4 u_ModelViewProjectionMatrix;\n\
         uniform vec4 u_BaseColor;\n\
         uniform vec4 u_VertColor;\n",
    );
    push_unique_uniform(uniforms, "u_ModelViewProjectionMatrix");
    push_unique_uniform(uniforms, "u_BaseColor");
    push_unique_uniform(uniforms, "u_VertColor");

    if (variant_flags & GENERICDEF_USE_DEFORM_VERTEXES) != 0 {
        vertex_body.push_str(
            "uniform int u_DeformGen;\n\
             uniform float u_DeformParams[5];\n\
             uniform float u_Time;\n",
        );
        push_unique_uniform(uniforms, "u_DeformGen");
        push_unique_uniform(uniforms, "u_DeformParams");
        push_unique_uniform(uniforms, "u_Time");
    }
    if (variant_flags & GENERICDEF_USE_TCGEN_AND_TCMOD) != 0 {
        vertex_body.push_str(
            "uniform int u_TCGen0;\n\
             uniform vec3 u_TCGen0Vector0;\n\
             uniform vec3 u_TCGen0Vector1;\n\
             uniform vec3 u_LocalViewOrigin;\n\
             uniform vec4 u_DiffuseTexMatrix0;\n\
             uniform vec4 u_DiffuseTexMatrix1;\n",
        );
        for name in [
            "u_TCGen0",
            "u_TCGen0Vector0",
            "u_TCGen0Vector1",
            "u_LocalViewOrigin",
            "u_DiffuseTexMatrix0",
            "u_DiffuseTexMatrix1",
        ] {
            push_unique_uniform(uniforms, name);
        }
    }
    if (variant_flags & GENERICDEF_USE_VERTEX_ANIMATION) != 0 {
        vertex_body.push_str("uniform float u_VertexLerp;\n");
        push_unique_uniform(uniforms, "u_VertexLerp");
    } else if (variant_flags & GENERICDEF_USE_BONE_ANIMATION) != 0 {
        vertex_body.push_str("uniform mat4 u_BoneMatrix[MAX_GLSL_BONES];\n");
        push_unique_uniform(uniforms, "u_BoneMatrix");
    }
    if (variant_flags & GENERICDEF_USE_FOG) != 0 {
        vertex_body.push_str(
            "uniform vec4 u_FogDistance;\n\
             uniform vec4 u_FogDepth;\n\
             uniform float u_FogEyeT;\n\
             uniform vec4 u_FogColorMask;\n",
        );
        for name in ["u_FogDistance", "u_FogDepth", "u_FogEyeT", "u_FogColorMask"] {
            push_unique_uniform(uniforms, name);
        }
    }
    if (variant_flags & GENERICDEF_USE_RGBAGEN) != 0 {
        vertex_body.push_str(
            "uniform int u_ColorGen;\n\
             uniform int u_AlphaGen;\n\
             uniform vec3 u_AmbientLight;\n\
             uniform vec3 u_DirectedLight;\n\
             uniform vec3 u_ModelLightDir;\n\
             uniform float u_PortalRange;\n",
        );
        if (variant_flags & GENERICDEF_USE_TCGEN_AND_TCMOD) == 0 {
            vertex_body.push_str("uniform vec3 u_LocalViewOrigin;\n");
        }
        for name in [
            "u_ColorGen",
            "u_AlphaGen",
            "u_AmbientLight",
            "u_DirectedLight",
            "u_ModelLightDir",
            "u_PortalRange",
            "u_LocalViewOrigin",
        ] {
            push_unique_uniform(uniforms, name);
        }
    }
}

fn synthesize_generic(
    variant_flags: u32,
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    append_generic_vertex_decls(variant_flags, vertex_body, uniforms);

    vertex_body.push_str(
        "varying vec2 var_DiffuseTex;\n\
         varying vec4 var_Color;\n\
         void main()\n\
         {\n\
             vec3 position = attr_Position;\n\
             vec3 normal = attr_Normal;\n",
    );
    if (variant_flags & GENERICDEF_USE_VERTEX_ANIMATION) != 0 {
        vertex_body.push_str(
            "    position = mix(attr_Position, attr_Position2, u_VertexLerp);\n\
             normal = normalize(mix(attr_Normal, attr_Normal2, u_VertexLerp));\n",
        );
    } else if (variant_flags & GENERICDEF_USE_BONE_ANIMATION) != 0 {
        vertex_body.push_str(
            "    mat4 skin = u_BoneMatrix[int(attr_BoneIndexes.x)] * attr_BoneWeights.x;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.y)] * attr_BoneWeights.y;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.z)] * attr_BoneWeights.z;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.w)] * attr_BoneWeights.w;\n\
             position = (skin * vec4(position, 1.0)).xyz;\n\
             normal = normalize(mat3(skin) * normal);\n",
        );
    }
    if (variant_flags & GENERICDEF_USE_DEFORM_VERTEXES) != 0 {
        vertex_body.push_str(
            "    float phase = u_DeformParams[2] + u_Time * u_DeformParams[3];\n\
             float wave = sin(phase * 2.0 * M_PI);\n\
             position += normal * (u_DeformParams[0] + wave * u_DeformParams[1]);\n",
        );
    }
    vertex_body.push_str("    gl_Position = u_ModelViewProjectionMatrix * vec4(position, 1.0);\n");
    if (variant_flags & GENERICDEF_USE_TCGEN_AND_TCMOD) != 0 {
        vertex_body.push_str(
            "    vec2 st = (u_TCGen0 == 1) ? attr_TexCoord1.st : attr_TexCoord0.st;\n\
             var_DiffuseTex = vec2(\n\
                 st.x * u_DiffuseTexMatrix0.x + st.y * u_DiffuseTexMatrix0.y + u_DiffuseTexMatrix0.z,\n\
                 st.x * u_DiffuseTexMatrix1.x + st.y * u_DiffuseTexMatrix1.y + u_DiffuseTexMatrix1.z\n\
             );\n",
        );
    } else {
        vertex_body.push_str("    var_DiffuseTex = attr_TexCoord0.st;\n");
    }
    if (variant_flags & GENERICDEF_USE_RGBAGEN) != 0 {
        vertex_body.push_str(
            "    vec4 color = u_VertColor * attr_Color + u_BaseColor;\n\
             float incoming = clamp(dot(normal, u_ModelLightDir), 0.0, 1.0);\n\
             color.rgb = mix(color.rgb, clamp(u_DirectedLight * incoming + u_AmbientLight, 0.0, 1.0), float(u_ColorGen != 0));\n\
             var_Color = color;\n",
        );
    } else {
        vertex_body.push_str("    var_Color = u_VertColor * attr_Color + u_BaseColor;\n");
    }
    if (variant_flags & GENERICDEF_USE_FOG) != 0 {
        vertex_body.push_str(
            "    float fogS = dot(vec4(position, 1.0), u_FogDistance) * 8.0;\n\
             float fogT = max(dot(vec4(position, 1.0), u_FogDepth), 0.0);\n\
             var_Color *= vec4(1.0) - u_FogColorMask * sqrt(clamp(fogS * fogT, 0.0, 1.0));\n",
        );
    }
    vertex_body.push_str("}\n");

    fragment_body.push_str(
        "uniform sampler2D u_DiffuseMap;\n\
         uniform int u_AlphaTest;\n\
         varying vec2 var_DiffuseTex;\n\
         varying vec4 var_Color;\n\
         void main()\n\
         {\n\
             vec4 color = texture2D(u_DiffuseMap, var_DiffuseTex);\n\
             float alpha = color.a * var_Color.a;\n\
             if ((u_AlphaTest == 1 && alpha == 0.0) || (u_AlphaTest == 2 && alpha >= 0.5) || (u_AlphaTest == 3 && alpha < 0.5))\n\
                 discard;\n\
             gl_FragColor = vec4(color.rgb * var_Color.rgb, alpha);\n\
         }\n",
    );
    push_unique_uniform(uniforms, "u_DiffuseMap");
    push_unique_uniform(uniforms, "u_AlphaTest");
}

#[expect(
    clippy::too_many_lines,
    reason = "LightAll permutation synthesis mirrors all tr_glsl.c lightall_vp/fp feature branches"
)]
fn synthesize_lightall(
    variant_flags: u32,
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    let light_type = variant_flags & LIGHTDEF_LIGHTTYPE_MASK;
    let use_lightmap = light_type == LIGHTDEF_USE_LIGHTMAP;
    let use_light_vector = light_type == LIGHTDEF_USE_LIGHT_VECTOR;
    let use_normalmap = (variant_flags & LIGHTDEF_USE_NORMALMAP) != 0;
    let use_deluxemap = (variant_flags & LIGHTDEF_USE_DELUXEMAP) != 0;
    let use_specularmap = (variant_flags & LIGHTDEF_USE_SPECULARMAP) != 0;
    let use_parallaxmap = (variant_flags & LIGHTDEF_USE_PARALLAXMAP) != 0;
    let use_shadowmap = (variant_flags & LIGHTDEF_USE_SHADOWMAP) != 0;
    let use_tcgen = (variant_flags & LIGHTDEF_USE_TCGEN_AND_TCMOD) != 0;
    let use_cubemap = (variant_flags & LIGHTDEF_USE_CUBEMAP) != 0;
    let use_vert_anim = (variant_flags & LIGHTDEF_ENTITY_VERTEX_ANIMATION) != 0;
    let use_bone_anim = !use_vert_anim && (variant_flags & LIGHTDEF_ENTITY_BONE_ANIMATION) != 0;
    let needs_tangent_space =
        use_normalmap || use_specularmap || use_parallaxmap || use_cubemap || use_deluxemap;

    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec3 attr_Normal;\n\
         attribute vec4 attr_Tangent;\n\
         attribute vec4 attr_TexCoord0;\n\
         attribute vec4 attr_Color;\n",
    );
    if use_lightmap || use_tcgen {
        vertex_body.push_str("attribute vec4 attr_TexCoord1;\n");
    }
    if light_type != 0 && !use_light_vector {
        vertex_body.push_str("attribute vec3 attr_LightDirection;\n");
    }
    if use_vert_anim {
        vertex_body.push_str(
            "attribute vec3 attr_Position2;\n\
             attribute vec3 attr_Normal2;\n\
             attribute vec4 attr_Tangent2;\n",
        );
    } else if use_bone_anim {
        vertex_body
            .push_str("attribute vec4 attr_BoneIndexes;\nattribute vec4 attr_BoneWeights;\n");
    }

    vertex_body.push_str(
        "uniform mat4 u_ModelViewProjectionMatrix;\n\
         uniform vec4 u_BaseColor;\n\
         uniform vec4 u_VertColor;\n",
    );
    push_unique_uniform(uniforms, "u_ModelViewProjectionMatrix");
    push_unique_uniform(uniforms, "u_BaseColor");
    push_unique_uniform(uniforms, "u_VertColor");

    if needs_tangent_space || light_type != 0 {
        vertex_body.push_str("uniform vec3 u_ViewOrigin;\n");
        push_unique_uniform(uniforms, "u_ViewOrigin");
    }
    if use_vert_anim || use_bone_anim {
        vertex_body.push_str("uniform mat4 u_ModelMatrix;\n");
        push_unique_uniform(uniforms, "u_ModelMatrix");
    }
    if use_vert_anim {
        vertex_body.push_str("uniform float u_VertexLerp;\n");
        push_unique_uniform(uniforms, "u_VertexLerp");
    } else if use_bone_anim {
        vertex_body.push_str("uniform mat4 u_BoneMatrix[MAX_GLSL_BONES];\n");
        push_unique_uniform(uniforms, "u_BoneMatrix");
    }
    if use_tcgen {
        vertex_body.push_str(
            "uniform int u_TCGen0;\n\
             uniform vec3 u_TCGen0Vector0;\n\
             uniform vec3 u_TCGen0Vector1;\n\
             uniform vec3 u_LocalViewOrigin;\n\
             uniform vec4 u_DiffuseTexMatrix0;\n\
             uniform vec4 u_DiffuseTexMatrix1;\n",
        );
        push_unique_uniform(uniforms, "u_TCGen0");
        push_unique_uniform(uniforms, "u_TCGen0Vector0");
        push_unique_uniform(uniforms, "u_TCGen0Vector1");
        push_unique_uniform(uniforms, "u_LocalViewOrigin");
        push_unique_uniform(uniforms, "u_DiffuseTexMatrix0");
        push_unique_uniform(uniforms, "u_DiffuseTexMatrix1");
    }
    if use_light_vector {
        vertex_body.push_str(
            "uniform vec4 u_LightOrigin;\n\
             uniform float u_LightRadius;\n\
             uniform vec3 u_DirectedLight;\n\
             uniform vec3 u_AmbientLight;\n",
        );
        push_unique_uniform(uniforms, "u_LightOrigin");
        push_unique_uniform(uniforms, "u_LightRadius");
        push_unique_uniform(uniforms, "u_DirectedLight");
        push_unique_uniform(uniforms, "u_AmbientLight");
    }
    if use_shadowmap {
        vertex_body.push_str(
            "uniform vec4 u_PrimaryLightOrigin;\n\
             uniform float u_PrimaryLightRadius;\n",
        );
        push_unique_uniform(uniforms, "u_PrimaryLightOrigin");
        push_unique_uniform(uniforms, "u_PrimaryLightRadius");
    }

    vertex_body.push_str(
        "varying vec4 var_TexCoords;\n\
         varying vec4 var_Color;\n\
         varying vec4 var_Normal;\n\
         varying vec4 var_Tangent;\n\
         varying vec4 var_Bitangent;\n\
         varying vec4 var_LightDir;\n",
    );
    if use_shadowmap {
        vertex_body.push_str("varying vec4 var_PrimaryLightDir;\n");
    }

    vertex_body.push_str(
        "void main()\n\
         {\n\
             vec3 position = attr_Position;\n\
             vec3 normal = attr_Normal;\n\
             vec3 tangent = attr_Tangent.xyz;\n",
    );
    if use_vert_anim {
        vertex_body.push_str(
            "    position = mix(attr_Position, attr_Position2, u_VertexLerp);\n\
             normal = normalize(mix(attr_Normal, attr_Normal2, u_VertexLerp));\n\
             tangent = normalize(mix(attr_Tangent.xyz, attr_Tangent2.xyz, u_VertexLerp));\n",
        );
    } else if use_bone_anim {
        vertex_body.push_str(
            "    mat4 skin = u_BoneMatrix[int(attr_BoneIndexes.x)] * attr_BoneWeights.x;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.y)] * attr_BoneWeights.y;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.z)] * attr_BoneWeights.z;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.w)] * attr_BoneWeights.w;\n\
             position = (skin * vec4(position, 1.0)).xyz;\n\
             normal = normalize(mat3(skin) * normal);\n\
             tangent = normalize(mat3(skin) * tangent);\n",
        );
    }
    vertex_body.push_str("    gl_Position = u_ModelViewProjectionMatrix * vec4(position, 1.0);\n");
    if use_tcgen {
        vertex_body.push_str(
            "    vec2 st = attr_TexCoord0.st;\n\
             var_TexCoords.xy = vec2(\n\
                 st.x * u_DiffuseTexMatrix0.x + st.y * u_DiffuseTexMatrix0.y + u_DiffuseTexMatrix0.z,\n\
                 st.x * u_DiffuseTexMatrix1.x + st.y * u_DiffuseTexMatrix1.y + u_DiffuseTexMatrix1.z\n\
             );\n",
        );
    } else {
        vertex_body.push_str("    var_TexCoords.xy = attr_TexCoord0.st;\n");
    }
    if use_lightmap {
        vertex_body.push_str("    var_TexCoords.zw = attr_TexCoord1.st;\n");
    } else {
        vertex_body.push_str("    var_TexCoords.zw = vec2(0.0);\n");
    }
    if use_vert_anim || use_bone_anim {
        vertex_body.push_str(
            "    position = (u_ModelMatrix * vec4(position, 1.0)).xyz;\n\
             normal = normalize((u_ModelMatrix * vec4(normal, 0.0)).xyz);\n\
             tangent = normalize((u_ModelMatrix * vec4(tangent, 0.0)).xyz);\n",
        );
    }
    vertex_body.push_str(
        "    vec3 bitangent = cross(normal, tangent) * attr_Tangent.w;\n\
         var_Color = u_VertColor * attr_Color + u_BaseColor;\n",
    );
    if needs_tangent_space || light_type != 0 {
        vertex_body.push_str("    vec3 viewDir = u_ViewOrigin - position;\n");
    } else {
        vertex_body.push_str("    vec3 viewDir = -position;\n");
    }
    vertex_body.push_str(
        "    var_Normal = vec4(normal, viewDir.x);\n\
         var_Tangent = vec4(tangent, viewDir.y);\n\
         var_Bitangent = vec4(bitangent, viewDir.z);\n",
    );
    if use_light_vector {
        vertex_body.push_str(
            "    vec3 lightDir = u_LightOrigin.xyz - position * u_LightOrigin.w;\n\
             var_LightDir = vec4(lightDir, u_LightRadius * u_LightRadius);\n\
             var_Color.rgb *= u_DirectedLight + u_AmbientLight;\n",
        );
    } else if light_type != 0 {
        vertex_body.push_str("    var_LightDir = vec4(attr_LightDirection, 0.0);\n");
    } else {
        vertex_body.push_str("    var_LightDir = vec4(normal, 0.0);\n");
    }
    if use_shadowmap {
        vertex_body.push_str(
            "    var_PrimaryLightDir = vec4(u_PrimaryLightOrigin.xyz - position * u_PrimaryLightOrigin.w, u_PrimaryLightRadius * u_PrimaryLightRadius);\n",
        );
    }
    vertex_body.push_str("}\n");

    fragment_body.push_str(
        "uniform sampler2D u_DiffuseMap;\n\
         uniform int u_AlphaTest;\n",
    );
    push_unique_uniform(uniforms, "u_DiffuseMap");
    push_unique_uniform(uniforms, "u_AlphaTest");

    if use_lightmap {
        fragment_body.push_str("uniform sampler2D u_LightMap;\n");
        push_unique_uniform(uniforms, "u_LightMap");
    }
    if use_normalmap || use_parallaxmap {
        fragment_body.push_str("uniform sampler2D u_NormalMap;\nuniform vec4 u_NormalScale;\n");
        push_unique_uniform(uniforms, "u_NormalMap");
        push_unique_uniform(uniforms, "u_NormalScale");
    }
    if use_deluxemap {
        fragment_body.push_str("uniform sampler2D u_DeluxeMap;\n");
        push_unique_uniform(uniforms, "u_DeluxeMap");
    }
    if use_specularmap {
        fragment_body.push_str("uniform sampler2D u_SpecularMap;\nuniform vec4 u_SpecularScale;\n");
        push_unique_uniform(uniforms, "u_SpecularMap");
        push_unique_uniform(uniforms, "u_SpecularScale");
    }
    if use_shadowmap {
        fragment_body.push_str(
            "uniform sampler2D u_ShadowMap;\n\
             uniform vec3 u_PrimaryLightColor;\n\
             uniform vec3 u_PrimaryLightAmbient;\n",
        );
        push_unique_uniform(uniforms, "u_ShadowMap");
        push_unique_uniform(uniforms, "u_PrimaryLightColor");
        push_unique_uniform(uniforms, "u_PrimaryLightAmbient");
    }
    if use_cubemap {
        fragment_body.push_str("uniform samplerCube u_CubeMap;\nuniform vec4 u_CubeMapInfo;\n");
        push_unique_uniform(uniforms, "u_CubeMap");
        push_unique_uniform(uniforms, "u_CubeMapInfo");
    }
    if use_normalmap || use_deluxemap || use_specularmap || use_cubemap {
        fragment_body.push_str("uniform vec4 u_EnableTextures;\n");
        push_unique_uniform(uniforms, "u_EnableTextures");
    }

    fragment_body.push_str(
        "varying vec4 var_TexCoords;\n\
         varying vec4 var_Color;\n\
         varying vec4 var_Normal;\n\
         varying vec4 var_Tangent;\n\
         varying vec4 var_Bitangent;\n\
         varying vec4 var_LightDir;\n",
    );
    if use_shadowmap {
        fragment_body.push_str("varying vec4 var_PrimaryLightDir;\n");
    }

    fragment_body.push_str(
        "void main()\n\
         {\n\
             vec2 texCoords = var_TexCoords.xy;\n\
             vec3 viewDir = normalize(vec3(var_Normal.w, var_Tangent.w, var_Bitangent.w));\n\
             mat3 tangentToWorld = mat3(var_Tangent.xyz, var_Bitangent.xyz, var_Normal.xyz);\n",
    );
    if use_parallaxmap {
        fragment_body.push_str(
            "    float height = 1.0 - texture2D(u_NormalMap, texCoords).a;\n\
             vec3 viewTs = viewDir * tangentToWorld;\n\
             texCoords += viewTs.xy * (height * u_NormalScale.a);\n",
        );
    }
    fragment_body.push_str(
        "    vec4 diffuse = texture2D(u_DiffuseMap, texCoords);\n\
         float alpha = diffuse.a * var_Color.a;\n\
         if ((u_AlphaTest == 1 && alpha == 0.0) || (u_AlphaTest == 2 && alpha >= 0.5) || (u_AlphaTest == 3 && alpha < 0.5))\n\
             discard;\n\
         vec3 lightColor = var_Color.rgb;\n",
    );
    if use_lightmap {
        fragment_body.push_str("    lightColor *= texture2D(u_LightMap, var_TexCoords.zw).rgb;\n");
    }
    if use_normalmap || use_parallaxmap {
        fragment_body.push_str(
            "    vec3 nSample = texture2D(u_NormalMap, texCoords).xyz * 2.0 - 1.0;\n\
             nSample.xy *= u_NormalScale.xy;\n\
             vec3 N = normalize(tangentToWorld * nSample);\n",
        );
    } else {
        fragment_body.push_str("    vec3 N = normalize(var_Normal.xyz);\n");
    }
    if use_deluxemap {
        fragment_body.push_str(
            "    vec3 deluxeDir = texture2D(u_DeluxeMap, var_TexCoords.zw).xyz * 2.0 - 1.0;\n\
             vec3 L = normalize(mix(var_LightDir.xyz, deluxeDir, u_EnableTextures.y));\n",
        );
    } else {
        fragment_body.push_str("    vec3 L = normalize(var_LightDir.xyz);\n");
    }
    fragment_body.push_str(
        "    float nl = clamp(dot(N, L), 0.0, 1.0);\n\
         vec3 finalColor = diffuse.rgb * lightColor * max(nl, 0.25);\n",
    );
    if use_specularmap {
        fragment_body.push_str(
            "    vec4 spec = texture2D(u_SpecularMap, texCoords) * u_SpecularScale;\n\
             vec3 H = normalize(L + viewDir);\n\
             float specTerm = pow(clamp(dot(N, H), 0.0, 1.0), 16.0);\n\
             finalColor += spec.rgb * lightColor * specTerm;\n",
        );
    }
    if use_shadowmap {
        fragment_body.push_str(
            "    float shadow = texture2D(u_ShadowMap, var_TexCoords.xy).r;\n\
             vec3 primaryL = normalize(var_PrimaryLightDir.xyz);\n\
             float primaryNl = clamp(dot(N, primaryL), 0.0, 1.0);\n\
             finalColor += diffuse.rgb * (u_PrimaryLightColor * primaryNl * shadow + u_PrimaryLightAmbient);\n",
        );
    }
    if use_cubemap {
        fragment_body.push_str(
            "    vec3 refl = reflect(-viewDir, N);\n\
             vec3 envColor = textureCubeLod(u_CubeMap, refl, 0.0).rgb * u_CubeMapInfo.w;\n\
             finalColor += envColor * u_EnableTextures.w;\n",
        );
    }
    fragment_body.push_str("    gl_FragColor = vec4(finalColor, alpha);\n}\n");
}

fn synthesize_shadowfill(
    variant_flags: u32,
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    let use_vert_anim = (variant_flags & SHADOWMAPDEF_USE_VERTEX_ANIMATION) != 0;
    let use_bone_anim = !use_vert_anim && (variant_flags & SHADOWMAPDEF_USE_BONE_ANIMATION) != 0;

    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec3 attr_Normal;\n\
         attribute vec4 attr_TexCoord0;\n",
    );
    if use_vert_anim {
        vertex_body.push_str("attribute vec3 attr_Position2;\nuniform float u_VertexLerp;\n");
        push_unique_uniform(uniforms, "u_VertexLerp");
    } else if use_bone_anim {
        vertex_body.push_str(
            "attribute vec4 attr_BoneIndexes;\n\
             attribute vec4 attr_BoneWeights;\n\
             uniform mat4 u_BoneMatrix[MAX_GLSL_BONES];\n",
        );
        push_unique_uniform(uniforms, "u_BoneMatrix");
    }
    vertex_body.push_str(
        "uniform mat4 u_ModelViewProjectionMatrix;\n\
         uniform mat4 u_ModelMatrix;\n\
         varying vec3 var_Position;\n\
         void main()\n\
         {\n\
             vec3 position = attr_Position;\n",
    );
    if use_vert_anim {
        vertex_body.push_str("    position = mix(attr_Position, attr_Position2, u_VertexLerp);\n");
    } else if use_bone_anim {
        vertex_body.push_str(
            "    mat4 skin = u_BoneMatrix[int(attr_BoneIndexes.x)] * attr_BoneWeights.x;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.y)] * attr_BoneWeights.y;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.z)] * attr_BoneWeights.z;\n\
             skin += u_BoneMatrix[int(attr_BoneIndexes.w)] * attr_BoneWeights.w;\n\
             position = (skin * vec4(position, 1.0)).xyz;\n",
        );
    }
    vertex_body.push_str(
        "    gl_Position = u_ModelViewProjectionMatrix * vec4(position, 1.0);\n\
         var_Position = (u_ModelMatrix * vec4(position, 1.0)).xyz;\n\
         }\n",
    );
    push_unique_uniform(uniforms, "u_ModelViewProjectionMatrix");
    push_unique_uniform(uniforms, "u_ModelMatrix");

    fragment_body.push_str(
        "uniform vec4 u_LightOrigin;\n\
         uniform float u_LightRadius;\n\
         varying vec3 var_Position;\n\
         void main()\n\
         {\n\
             float depth = length(u_LightOrigin.xyz - var_Position) / max(u_LightRadius, 1e-6);\n\
             gl_FragColor = vec4(depth, depth, depth, 1.0);\n\
         }\n",
    );
    push_unique_uniform(uniforms, "u_LightOrigin");
    push_unique_uniform(uniforms, "u_LightRadius");
}

fn synthesize_pshadow(
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec3 attr_Normal;\n\
         uniform mat4 u_ModelViewProjectionMatrix;\n\
         varying vec3 var_Position;\n\
         varying vec3 var_Normal;\n\
         void main()\n\
         {\n\
             gl_Position = u_ModelViewProjectionMatrix * vec4(attr_Position, 1.0);\n\
             var_Position = attr_Position;\n\
             var_Normal = attr_Normal;\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_ShadowMap;\n\
         uniform vec3 u_LightForward;\n\
         uniform vec3 u_LightUp;\n\
         uniform vec3 u_LightRight;\n\
         uniform vec4 u_LightOrigin;\n\
         uniform float u_LightRadius;\n\
         varying vec3 var_Position;\n\
         varying vec3 var_Normal;\n\
         void main()\n\
         {\n\
             vec3 lightToPos = var_Position - u_LightOrigin.xyz;\n\
             vec2 st = vec2(dot(u_LightRight, lightToPos), dot(u_LightUp, lightToPos)) / max(u_LightRadius, 1e-6) + 0.5;\n\
             float depth = dot(u_LightForward, lightToPos) / max(u_LightRadius, 1e-6);\n\
             float occ = texture2D(u_ShadowMap, st).r;\n\
             float fade = clamp(dot(var_Normal, -u_LightForward), 0.0, 1.0) * float(depth > occ);\n\
             gl_FragColor = vec4(vec3(1.0 - fade), 1.0);\n\
         }\n",
    );
    for name in [
        "u_ModelViewProjectionMatrix",
        "u_ShadowMap",
        "u_LightForward",
        "u_LightUp",
        "u_LightRight",
        "u_LightOrigin",
        "u_LightRadius",
    ] {
        push_unique_uniform(uniforms, name);
    }
}

fn synthesize_fogpass(
    variant_flags: u32,
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    let use_deform = (variant_flags & FOGDEF_USE_DEFORM_VERTEXES) != 0;
    let use_vert_anim = (variant_flags & FOGDEF_USE_VERTEX_ANIMATION) != 0;
    let use_bone_anim = !use_vert_anim && (variant_flags & FOGDEF_USE_BONE_ANIMATION) != 0;

    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec3 attr_Normal;\n\
         attribute vec4 attr_TexCoord0;\n\
         uniform vec4 u_FogDistance;\n\
         uniform vec4 u_FogDepth;\n\
         uniform float u_FogEyeT;\n\
         uniform mat4 u_ModelViewProjectionMatrix;\n\
         uniform vec4 u_Color;\n",
    );
    for name in [
        "u_FogDistance",
        "u_FogDepth",
        "u_FogEyeT",
        "u_ModelViewProjectionMatrix",
        "u_Color",
    ] {
        push_unique_uniform(uniforms, name);
    }
    if use_deform {
        vertex_body.push_str(
            "uniform int u_DeformGen;\nuniform float u_DeformParams[5];\nuniform float u_Time;\n",
        );
        push_unique_uniform(uniforms, "u_DeformGen");
        push_unique_uniform(uniforms, "u_DeformParams");
        push_unique_uniform(uniforms, "u_Time");
    }
    if use_vert_anim {
        vertex_body.push_str("attribute vec3 attr_Position2;\nuniform float u_VertexLerp;\n");
        push_unique_uniform(uniforms, "u_VertexLerp");
    } else if use_bone_anim {
        vertex_body.push_str(
            "attribute vec4 attr_BoneIndexes;\n\
             attribute vec4 attr_BoneWeights;\n\
             uniform mat4 u_BoneMatrix[MAX_GLSL_BONES];\n",
        );
        push_unique_uniform(uniforms, "u_BoneMatrix");
    }
    vertex_body.push_str(
        "varying float var_Scale;\n\
         void main()\n\
         {\n\
             vec3 position = attr_Position;\n",
    );
    if use_vert_anim {
        vertex_body.push_str("    position = mix(attr_Position, attr_Position2, u_VertexLerp);\n");
    } else if use_bone_anim {
        vertex_body.push_str(
            "    mat4 skin = u_BoneMatrix[int(attr_BoneIndexes.x)] * attr_BoneWeights.x;\n\
             position = (skin * vec4(position, 1.0)).xyz;\n",
        );
    }
    if use_deform {
        vertex_body.push_str(
            "    position += attr_Normal * (u_DeformParams[0] + sin(u_Time * u_DeformParams[3]) * u_DeformParams[1]);\n",
        );
    }
    vertex_body.push_str(
        "    gl_Position = u_ModelViewProjectionMatrix * vec4(position, 1.0);\n\
         float s = dot(vec4(position, 1.0), u_FogDistance) * 8.0;\n\
         float t = max(dot(vec4(position, 1.0), u_FogDepth), 0.0);\n\
         var_Scale = clamp(s * t, 0.0, 1.0) * u_Color.a;\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform vec4 u_Color;\n\
         varying float var_Scale;\n\
         void main()\n\
         {\n\
             gl_FragColor = vec4(u_Color.rgb, sqrt(clamp(var_Scale, 0.0, 1.0)));\n\
         }\n",
    );
}

fn synthesize_dlight(
    variant_flags: u32,
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    let use_deform = (variant_flags & DLIGHTDEF_USE_DEFORM_VERTEXES) != 0;
    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec4 attr_TexCoord0;\n\
         attribute vec3 attr_Normal;\n\
         uniform vec4 u_DlightInfo;\n\
         uniform vec4 u_Color;\n\
         uniform mat4 u_ModelViewProjectionMatrix;\n",
    );
    for name in ["u_DlightInfo", "u_Color", "u_ModelViewProjectionMatrix"] {
        push_unique_uniform(uniforms, name);
    }
    if use_deform {
        vertex_body.push_str(
            "uniform int u_DeformGen;\nuniform float u_DeformParams[5];\nuniform float u_Time;\n",
        );
        push_unique_uniform(uniforms, "u_DeformGen");
        push_unique_uniform(uniforms, "u_DeformParams");
        push_unique_uniform(uniforms, "u_Time");
    }
    vertex_body.push_str(
        "varying vec2 var_Tex1;\n\
         varying vec4 var_Color;\n\
         void main()\n\
         {\n\
             vec3 position = attr_Position;\n",
    );
    if use_deform {
        vertex_body.push_str(
            "    position += attr_Normal * (u_DeformParams[0] + sin(u_Time * u_DeformParams[3]) * u_DeformParams[1]);\n",
        );
    }
    vertex_body.push_str(
        "    vec3 dist = u_DlightInfo.xyz - position;\n\
         float atten = clamp(1.0 - dot(dist, dist) * u_DlightInfo.a * u_DlightInfo.a, 0.0, 1.0);\n\
         gl_Position = u_ModelViewProjectionMatrix * vec4(position, 1.0);\n\
         var_Tex1 = attr_TexCoord0.st;\n\
         var_Color = vec4(u_Color.rgb * atten, u_Color.a);\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_DiffuseMap;\n\
         uniform int u_AlphaTest;\n\
         varying vec2 var_Tex1;\n\
         varying vec4 var_Color;\n\
         void main()\n\
         {\n\
             vec4 color = texture2D(u_DiffuseMap, var_Tex1);\n\
             if (u_AlphaTest == 1 && color.a == 0.0) discard;\n\
             gl_FragColor = color * var_Color;\n\
         }\n",
    );
    push_unique_uniform(uniforms, "u_DiffuseMap");
    push_unique_uniform(uniforms, "u_AlphaTest");
}

fn synthesize_bokeh(
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec4 attr_TexCoord0;\n\
         uniform mat4 u_ModelViewProjectionMatrix;\n\
         varying vec2 var_TexCoords;\n\
         void main()\n\
         {\n\
             gl_Position = u_ModelViewProjectionMatrix * vec4(attr_Position, 1.0);\n\
             var_TexCoords = attr_TexCoord0.st;\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_TextureMap;\n\
         uniform vec4 u_Color;\n\
         uniform vec2 u_InvTexRes;\n\
         varying vec2 var_TexCoords;\n\
         void main()\n\
         {\n\
             vec4 c = texture2D(u_TextureMap, var_TexCoords);\n\
             c += texture2D(u_TextureMap, var_TexCoords + vec2(u_InvTexRes.x, 0.0));\n\
             c += texture2D(u_TextureMap, var_TexCoords - vec2(u_InvTexRes.x, 0.0));\n\
             c += texture2D(u_TextureMap, var_TexCoords + vec2(0.0, u_InvTexRes.y));\n\
             c += texture2D(u_TextureMap, var_TexCoords - vec2(0.0, u_InvTexRes.y));\n\
             gl_FragColor = (c * 0.2) * u_Color;\n\
         }\n",
    );
    for name in [
        "u_ModelViewProjectionMatrix",
        "u_TextureMap",
        "u_Color",
        "u_InvTexRes",
    ] {
        push_unique_uniform(uniforms, name);
    }
}

fn synthesize_tonemap(
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec4 attr_TexCoord0;\n\
         uniform mat4 u_ModelViewProjectionMatrix;\n\
         uniform vec3 u_ToneMinAvgMaxLinear;\n\
         varying vec2 var_TexCoords;\n\
         varying float var_InvWhite;\n\
         void main()\n\
         {\n\
             gl_Position = u_ModelViewProjectionMatrix * vec4(attr_Position, 1.0);\n\
             var_TexCoords = attr_TexCoord0.st;\n\
             var_InvWhite = 1.0 / max(u_ToneMinAvgMaxLinear.z, 1e-4);\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_TextureMap;\n\
         uniform sampler2D u_LevelsMap;\n\
         uniform vec4 u_Color;\n\
         uniform vec2 u_AutoExposureMinMax;\n\
         uniform vec3 u_ToneMinAvgMaxLinear;\n\
         varying vec2 var_TexCoords;\n\
         varying float var_InvWhite;\n\
         void main()\n\
         {\n\
             vec4 color = texture2D(u_TextureMap, var_TexCoords) * u_Color;\n\
             vec3 levels = texture2D(u_LevelsMap, vec2(0.5)).rgb;\n\
             float exposure = clamp(u_ToneMinAvgMaxLinear.y / max(levels.g, 1e-4), u_AutoExposureMinMax.x, u_AutoExposureMinMax.y);\n\
             vec3 mapped = (color.rgb * exposure) * var_InvWhite;\n\
             gl_FragColor = vec4(mapped / (mapped + vec3(1.0)), color.a);\n\
         }\n",
    );
    for name in [
        "u_ModelViewProjectionMatrix",
        "u_ToneMinAvgMaxLinear",
        "u_TextureMap",
        "u_LevelsMap",
        "u_Color",
        "u_AutoExposureMinMax",
    ] {
        push_unique_uniform(uniforms, name);
    }
}

fn synthesize_calclevels4x(
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    vertex_body.push_str(
        "attribute vec3 attr_Position;\n\
         attribute vec4 attr_TexCoord0;\n\
         uniform mat4 u_ModelViewProjectionMatrix;\n\
         varying vec2 var_TexCoords;\n\
         void main()\n\
         {\n\
             gl_Position = u_ModelViewProjectionMatrix * vec4(attr_Position, 1.0);\n\
             var_TexCoords = attr_TexCoord0.st;\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_TextureMap;\n\
         uniform vec4 u_Color;\n\
         uniform vec2 u_InvTexRes;\n\
         varying vec2 var_TexCoords;\n\
         void main()\n\
         {\n\
             vec3 s0 = texture2D(u_TextureMap, var_TexCoords).rgb;\n\
             vec3 s1 = texture2D(u_TextureMap, var_TexCoords + u_InvTexRes).rgb;\n\
             vec3 avg = 0.5 * (s0 + s1) * u_Color.rgb;\n\
             float luma = dot(avg, vec3(0.2126, 0.7152, 0.0722));\n\
             gl_FragColor = vec4(luma, luma, luma, 1.0);\n\
         }\n",
    );
    for name in [
        "u_ModelViewProjectionMatrix",
        "u_TextureMap",
        "u_Color",
        "u_InvTexRes",
    ] {
        push_unique_uniform(uniforms, name);
    }
}

fn synthesize_ssao(
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    vertex_body.push_str(
        "attribute vec4 attr_Position;\n\
         attribute vec4 attr_TexCoord0;\n\
         varying vec2 var_ScreenTex;\n\
         void main()\n\
         {\n\
             gl_Position = attr_Position;\n\
             var_ScreenTex = attr_TexCoord0.xy;\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_ScreenDepthMap;\n\
         uniform vec4 u_ViewInfo;\n\
         varying vec2 var_ScreenTex;\n\
         void main()\n\
         {\n\
             float centerDepth = texture2D(u_ScreenDepthMap, var_ScreenTex).r;\n\
             float nearDepth = texture2D(u_ScreenDepthMap, var_ScreenTex + u_ViewInfo.zw).r;\n\
             float occ = clamp(1.0 - max(centerDepth - nearDepth, 0.0) * u_ViewInfo.x, 0.0, 1.0);\n\
             gl_FragColor = vec4(vec3(occ), 1.0);\n\
         }\n",
    );
    push_unique_uniform(uniforms, "u_ScreenDepthMap");
    push_unique_uniform(uniforms, "u_ViewInfo");
}

fn synthesize_depthblur(
    variant_flags: u32,
    vertex_body: &mut String,
    fragment_body: &mut String,
    uniforms: &mut Vec<&'static str>,
) {
    let vertical = (variant_flags & DEPTHBLURDEF_VERTICAL) != 0;
    let use_depth = (variant_flags & DEPTHBLURDEF_NO_DEPTH) == 0;

    vertex_body.push_str(
        "attribute vec4 attr_Position;\n\
         attribute vec4 attr_TexCoord0;\n\
         uniform vec4 u_ViewInfo;\n\
         varying vec2 var_ScreenTex;\n\
         void main()\n\
         {\n\
             gl_Position = attr_Position;\n\
             var_ScreenTex = attr_TexCoord0.xy;\n\
         }\n",
    );
    fragment_body.push_str(
        "uniform sampler2D u_ScreenImageMap;\n\
         uniform sampler2D u_ScreenDepthMap;\n\
         uniform vec4 u_ViewInfo;\n\
         varying vec2 var_ScreenTex;\n\
         void main()\n\
         {\n",
    );
    if vertical {
        fragment_body.push_str("    vec2 stepUv = vec2(0.0, u_ViewInfo.w);\n");
    } else {
        fragment_body.push_str("    vec2 stepUv = vec2(u_ViewInfo.z, 0.0);\n");
    }
    fragment_body.push_str(
        "    vec4 center = texture2D(u_ScreenImageMap, var_ScreenTex);\n\
         vec4 tapPos = texture2D(u_ScreenImageMap, var_ScreenTex + stepUv);\n\
         vec4 tapNeg = texture2D(u_ScreenImageMap, var_ScreenTex - stepUv);\n",
    );
    if use_depth {
        fragment_body.push_str(
            "    float d0 = texture2D(u_ScreenDepthMap, var_ScreenTex).r;\n\
             float dp = texture2D(u_ScreenDepthMap, var_ScreenTex + stepUv).r;\n\
             float dn = texture2D(u_ScreenDepthMap, var_ScreenTex - stepUv).r;\n\
             float wp = exp(-abs(d0 - dp) * u_ViewInfo.x);\n\
             float wn = exp(-abs(d0 - dn) * u_ViewInfo.x);\n\
             gl_FragColor = (center + tapPos * wp + tapNeg * wn) / (1.0 + wp + wn);\n",
        );
    } else {
        fragment_body.push_str("    gl_FragColor = (center + tapPos + tapNeg) / 3.0;\n");
    }
    fragment_body.push_str("}\n");

    push_unique_uniform(uniforms, "u_ScreenImageMap");
    push_unique_uniform(uniforms, "u_ScreenDepthMap");
    push_unique_uniform(uniforms, "u_ViewInfo");
}

/// Synthesizes a valid GLSL vertex/fragment shader pair and uniform manifest
/// for the given program family, permutation flags, and GLSL language version.
pub fn synthesize_glsl_program(
    family: GlslProgramFamily,
    variant_flags: u32,
    glsl_version: u32,
) -> GlslShaderSource {
    let defines_header = build_defines_header(family, variant_flags, glsl_version);

    let mut vertex_body = String::with_capacity(512);
    let mut fragment_body = String::with_capacity(512);
    let mut uniforms = Vec::new();

    match family {
        GlslProgramFamily::Generic => {
            synthesize_generic(
                variant_flags,
                &mut vertex_body,
                &mut fragment_body,
                &mut uniforms,
            );
        }
        GlslProgramFamily::LightAll => {
            synthesize_lightall(
                variant_flags,
                &mut vertex_body,
                &mut fragment_body,
                &mut uniforms,
            );
        }
        GlslProgramFamily::ShadowFill => {
            synthesize_shadowfill(
                variant_flags,
                &mut vertex_body,
                &mut fragment_body,
                &mut uniforms,
            );
        }
        GlslProgramFamily::PShadow => {
            synthesize_pshadow(&mut vertex_body, &mut fragment_body, &mut uniforms);
        }
        GlslProgramFamily::FogPass => {
            synthesize_fogpass(
                variant_flags,
                &mut vertex_body,
                &mut fragment_body,
                &mut uniforms,
            );
        }
        GlslProgramFamily::DLight => {
            synthesize_dlight(
                variant_flags,
                &mut vertex_body,
                &mut fragment_body,
                &mut uniforms,
            );
        }
        GlslProgramFamily::Bokeh => {
            synthesize_bokeh(&mut vertex_body, &mut fragment_body, &mut uniforms);
        }
        GlslProgramFamily::ToneMap => {
            synthesize_tonemap(&mut vertex_body, &mut fragment_body, &mut uniforms);
        }
        GlslProgramFamily::CalcLevels4x => {
            synthesize_calclevels4x(&mut vertex_body, &mut fragment_body, &mut uniforms);
        }
        GlslProgramFamily::Ssao => {
            synthesize_ssao(&mut vertex_body, &mut fragment_body, &mut uniforms);
        }
        GlslProgramFamily::DepthBlur => {
            synthesize_depthblur(
                variant_flags,
                &mut vertex_body,
                &mut fragment_body,
                &mut uniforms,
            );
        }
    }

    let mut vertex_source = String::with_capacity(defines_header.len() + vertex_body.len() + 64);
    vertex_source.push_str(&defines_header);
    vertex_source.push_str(stage_compat_preamble(glsl_version, StageKind::Vertex));
    vertex_source.push_str(&vertex_body);

    let mut fragment_source =
        String::with_capacity(defines_header.len() + fragment_body.len() + 160);
    fragment_source.push_str(&defines_header);
    fragment_source.push_str(stage_compat_preamble(glsl_version, StageKind::Fragment));
    fragment_source.push_str(&fragment_body);

    GlslShaderSource {
        family,
        variant_flags,
        defines_header,
        vertex_source,
        fragment_source,
        uniforms,
    }
}

// ---------------------------------------------------------------------------
// GLSL program cache
// ---------------------------------------------------------------------------

/// Cache key identifying a `(family, variant_flags)` GLSL permutation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GlslProgramKey {
    /// Shader program family.
    pub family: GlslProgramFamily,
    /// Permutation flag bitmask.
    pub variant_flags: u32,
}

/// Hit/miss counters and occupancy snapshot for [`GlslProgramCache`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GlslCacheStats {
    /// Lookups served from existing cached entries.
    pub hits: u64,
    /// Lookups that synthesized and cached a new program variant.
    pub misses: u64,
    /// Number of distinct permutations currently stored in the cache.
    pub cached_programs: usize,
}

/// Cache of synthesized GLSL program permutations keyed by `(family, variant_flags)`.
#[derive(Clone, Debug)]
pub struct GlslProgramCache {
    glsl_version: u32,
    entries: HashMap<GlslProgramKey, GlslShaderSource>,
    hits: u64,
    misses: u64,
}

impl Default for GlslProgramCache {
    fn default() -> Self {
        Self::new(150)
    }
}

impl GlslProgramCache {
    /// Creates an empty program cache targeting `glsl_version` (for example `150` or `330`).
    pub fn new(glsl_version: u32) -> Self {
        Self {
            glsl_version,
            entries: HashMap::new(),
            hits: 0,
            misses: 0,
        }
    }

    /// Returns the GLSL version targeted by shaders synthesized in this cache.
    pub const fn glsl_version(&self) -> u32 {
        self.glsl_version
    }

    /// Returns the cached shader program for `(family, variant_flags)`, synthesizing
    /// and caching it on a cache miss.
    pub fn get_or_synthesize(
        &mut self,
        family: GlslProgramFamily,
        variant_flags: u32,
    ) -> &GlslShaderSource {
        let key = GlslProgramKey {
            family,
            variant_flags,
        };
        match self.entries.entry(key) {
            Entry::Occupied(occupied) => {
                self.hits = self.hits.saturating_add(1);
                occupied.into_mut()
            }
            Entry::Vacant(vacant) => {
                self.misses = self.misses.saturating_add(1);
                vacant.insert(synthesize_glsl_program(
                    family,
                    variant_flags,
                    self.glsl_version,
                ))
            }
        }
    }

    /// Looks up a previously synthesized permutation without updating hit/miss stats.
    pub fn get(&self, family: GlslProgramFamily, variant_flags: u32) -> Option<&GlslShaderSource> {
        self.entries.get(&GlslProgramKey {
            family,
            variant_flags,
        })
    }

    /// Returns current hit, miss, and entry counts.
    pub fn stats(&self) -> GlslCacheStats {
        GlslCacheStats {
            hits: self.hits,
            misses: self.misses,
            cached_programs: self.entries.len(),
        }
    }

    /// Number of cached shader permutations.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no shader permutations are cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops all cached permutations and resets hit/miss counters.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
    }
}
