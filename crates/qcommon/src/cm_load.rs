//! Collision map loader ported from `code/qcommon/cm_load.c`.
//!
//! This loads the brush-collision portion of an IBSP v46 BSP file: shaders,
//! planes, nodes, leafs, leaf brush/surface lists, brushes, brush sides,
//! submodels, the entity string, and visibility rows.
//!
//! TODO: `cm_patch.c` is out of scope for this slice, so patch surfaces
//! (`LUMP_SURFACES` / `LUMP_DRAWVERTS`) are validated for basic size alignment
//! but not converted into patch collision data. The dynamic box hull
//! (`CM_InitBoxHull` / `CM_TempBoxModel`) and area flooding
//! (`CM_FloodAreaConnections`) also remain for later slices; area portal
//! storage is initialized to zero here.

use std::fmt;

use crate::q_math::dot_product;

/// Brush contents bit: solid.
pub const CONTENTS_SOLID: i32 = 1;
/// Brush contents bit: lava.
pub const CONTENTS_LAVA: i32 = 8;
/// Brush contents bit: slime.
pub const CONTENTS_SLIME: i32 = 16;
/// Brush contents bit: water.
pub const CONTENTS_WATER: i32 = 32;
/// Brush contents bit: fog volume.
pub const CONTENTS_FOG: i32 = 64;
/// Brush contents bit: player clip.
pub const CONTENTS_PLAYERCLIP: i32 = 0x10000;
/// Brush contents bit: monster clip.
pub const CONTENTS_MONSTERCLIP: i32 = 0x20000;
/// Keep `1/8` unit away to keep positions valid before network snapping.
pub const SURFACE_CLIP_EPSILON: f32 = crate::cm_bounds::SURFACE_CLIP_EPSILON;

/// Collision map loading error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmError(pub String);

impl fmt::Display for CmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CmError {}

/// Collision plane (`cplane_t` without the cached plane type).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CPlane {
    /// Unit plane normal.
    pub normal: [f32; 3],
    /// Plane distance from the origin.
    pub dist: f32,
    /// Bit `j` is set when `normal[j] < 0`.
    pub signbits: u8,
}

/// BSP node (`cNode_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CNode {
    /// Index into [`ClipMap::planes`].
    pub plane_index: usize,
    /// Child node/leaf indexes; negative values encode leaf `-1 - child`.
    pub children: [i32; 2],
}

/// BSP leaf (`cLeaf_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CLeaf {
    /// Visibility cluster, or `-1` for an opaque leaf.
    pub cluster: i32,
    /// Area number, or `-1`.
    pub area: i32,
    /// Leaf bounds minimum.
    pub mins: [f32; 3],
    /// Leaf bounds maximum.
    pub maxs: [f32; 3],
    /// Start index in [`ClipMap::leaf_surfaces`].
    pub first_leaf_surface: usize,
    /// Number of entries in [`ClipMap::leaf_surfaces`].
    pub num_leaf_surfaces: usize,
    /// Start index in [`ClipMap::leaf_brushes`].
    pub first_leaf_brush: usize,
    /// Number of entries in [`ClipMap::leaf_brushes`].
    pub num_leaf_brushes: usize,
}

/// Resolved brush side (`cbrushside_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CBrushSide {
    /// Index into [`ClipMap::planes`].
    pub plane_index: usize,
    /// Surface flags copied from the shader.
    pub surface_flags: i32,
    /// Shader index (`0` if the source brush side had an invalid shader).
    pub shader_num: i32,
}

/// Collision brush (`cbrush_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CBrush {
    /// Shader that determines the brush contents.
    pub shader_num: i32,
    /// Contents flags from the brush shader.
    pub contents: i32,
    /// Brush bounds minimum computed by `CM_BoundBrush`.
    pub bounds_min: [f32; 3],
    /// Brush bounds maximum computed by `CM_BoundBrush`.
    pub bounds_max: [f32; 3],
    /// Resolved brush sides.
    pub sides: Vec<CBrushSide>,
    /// Scratch counter for duplicate brush checks.
    pub check_count: u32,
}

/// Collision shader (`dshader_t` plus its decoded name).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CShader {
    /// Shader path from the 64-byte `dshader_t::shader` field.
    pub name: String,
    /// Surface flags.
    pub surface_flags: i32,
    /// Contents flags.
    pub content_flags: i32,
}

/// Per-area flood state (`cArea_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CArea {
    /// Connected-component flood number, zero before flooding.
    pub floodnum: i32,
    /// Generation counter this flood number is valid for.
    pub floodvalid: i32,
}

/// Collision model (world model or inline submodel).
///
/// `dmodel_t` in `qfiles.h` has no `origin`/`headNode` fields (those belong
/// to other id Tech BSP formats), so those fields default to zero here. As in
/// `CMod_LoadSubmodels`, the world model (`models[0]`) keeps an empty leaf;
/// `point_contents` traverses the world node tree for model `0`. Submodels get
/// a synthetic leaf whose brush/surface ranges are appended to the shared
/// leaf-brush/leaf-surface arrays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CModel {
    /// Bounds minimum, spread outward by one unit like `CMod_LoadSubmodels`.
    pub mins: [f32; 3],
    /// Bounds maximum, spread outward by one unit like `CMod_LoadSubmodels`.
    pub maxs: [f32; 3],
    /// Model origin (always zero for IBSP v46 `dmodel_t`).
    pub origin: [f32; 3],
    /// Root node (zero for IBSP v46 `dmodel_t`).
    pub head_node: i32,
    /// First surface index from `dmodel_t`.
    pub first_surface: i32,
    /// Number of surfaces from `dmodel_t`.
    pub num_surfaces: i32,
    /// Leaf holding submodel brushes/surfaces.
    pub leaf: CLeaf,
}

/// Collision patch (`cPatch_t`), stored per raw BSP surface index.
#[derive(Clone, Debug)]
pub struct CPatch {
    /// Shader index from the source surface.
    pub shader_num: i32,
    /// Contents flags from the surface shader.
    pub contents: i32,
    /// Surface flags from the surface shader.
    pub surface_flags: i32,
    /// Generated facet collision, or `None` if generation failed.
    pub collision: Option<crate::cm_patch::PatchCollision>,
}

/// Loaded collision map (`clipMap_t`).
#[derive(Clone, Debug, Default)]
pub struct ClipMap {
    /// Map name (left empty by the byte-slice loader).
    pub name: String,
    /// Shaders referenced by brush sides and brushes.
    pub shaders: Vec<CShader>,
    /// Collision planes.
    pub planes: Vec<CPlane>,
    /// BSP nodes.
    pub nodes: Vec<CNode>,
    /// BSP leafs.
    pub leafs: Vec<CLeaf>,
    /// Leaf brush index table.
    pub leaf_brushes: Vec<usize>,
    /// Leaf surface index table.
    pub leaf_surfaces: Vec<usize>,
    /// Collision brushes.
    pub brushes: Vec<CBrush>,
    /// World model and inline submodels.
    pub models: Vec<CModel>,
    /// Entity lump text.
    pub entity_string: String,
    /// Number of visibility clusters.
    pub num_clusters: i32,
    /// Bytes per visibility row.
    pub cluster_bytes: i32,
    /// Cluster PVS rows.
    pub visibility: Vec<u8>,
    /// Whether real visibility data was present in the BSP.
    pub vised: bool,
    /// Number of areas.
    pub num_areas: i32,
    /// Area connectivity counts (`num_areas * num_areas`), zero until flooded.
    pub area_portals: Vec<i32>,
    /// Per-area flood state (`cArea_t`), indexed by area number.
    pub areas: Vec<CArea>,
    /// Current flood generation (`cm.floodvalid`).
    pub floodvalid: i32,
    /// Patch collision entries indexed by raw BSP surface index (`None` for
    /// planar/triangle-soup surfaces and non-colliding patches).
    pub patches: Vec<Option<CPatch>>,
}

const BSP_IDENT: u32 = 0x5053_4249; // little-endian "IBSP"
const BSP_VERSION: i32 = 46;
const HEADER_LUMPS: usize = 17;
const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;

const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_PLANES: usize = 2;
const LUMP_NODES: usize = 3;
const LUMP_LEAFS: usize = 4;
const LUMP_LEAFSURFACES: usize = 5;
const LUMP_LEAFBRUSHES: usize = 6;
const LUMP_MODELS: usize = 7;
const LUMP_BRUSHES: usize = 8;
const LUMP_BRUSHSIDES: usize = 9;
const LUMP_DRAWVERTS: usize = 10;
const LUMP_SURFACES: usize = 13;
const LUMP_VISIBILITY: usize = 16;

const SHADER_SIZE: usize = 72;
const PLANE_SIZE: usize = 16;
const NODE_SIZE: usize = 36;
const LEAF_SIZE: usize = 48;
const INDEX_SIZE: usize = 4;
const MODEL_SIZE: usize = 40;
const BRUSH_SIZE: usize = 12;
const BRUSH_SIDE_SIZE: usize = 8;
const DRAWVERT_SIZE: usize = 44;
const SURFACE_SIZE: usize = 104;
const VIS_HEADER_SIZE: usize = 8;
const MAX_SUBMODELS: usize = 256;
const MAX_LOADED_AREAS: i32 = 0x100;

#[derive(Clone, Copy, Debug, Default)]
struct Lump {
    offset: usize,
    len: usize,
}

fn bytes_at<const N: usize>(data: &[u8], offset: usize) -> Option<[u8; N]> {
    let end = offset.checked_add(N)?;
    data.get(offset..end)?.try_into().ok()
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes_at::<4>(data, offset)?))
}

fn read_i32(data: &[u8], offset: usize) -> Option<i32> {
    Some(i32::from_le_bytes(bytes_at::<4>(data, offset)?))
}

fn read_f32(data: &[u8], offset: usize) -> Option<f32> {
    Some(f32::from_le_bytes(bytes_at::<4>(data, offset)?))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts int leaf bounds directly to float"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}

fn nonnegative_to_usize(value: i32, label: &str) -> Result<usize, CmError> {
    usize::try_from(value)
        .ok()
        .ok_or_else(|| CmError(format!("{label}: bad value {value}")))
}

fn u32_to_usize(value: u32, label: &str) -> Result<usize, CmError> {
    usize::try_from(value)
        .ok()
        .ok_or_else(|| CmError(format!("{label}: index {value} does not fit usize")))
}

fn parse_header(bytes: &[u8]) -> Result<[Lump; HEADER_LUMPS], CmError> {
    let len = bytes.len();
    if len < HEADER_SIZE {
        return Err(CmError(format!(
            "BSP file too small: {len} bytes, need at least {HEADER_SIZE}"
        )));
    }
    let ident = read_u32(bytes, 0).ok_or_else(|| CmError("missing BSP ident".to_owned()))?;
    if ident != BSP_IDENT {
        return Err(CmError(format!(
            "bad BSP ident 0x{ident:08x} (expected 0x{BSP_IDENT:08x})"
        )));
    }
    let version = read_i32(bytes, 4).ok_or_else(|| CmError("missing BSP version".to_owned()))?;
    if version != BSP_VERSION {
        return Err(CmError(format!(
            "wrong BSP version {version} (expected {BSP_VERSION})"
        )));
    }

    let mut lumps = [Lump::default(); HEADER_LUMPS];
    for (index, lump) in lumps.iter_mut().enumerate() {
        let entry = 8 + index * 8;
        let file_ofs = read_i32(bytes, entry)
            .ok_or_else(|| CmError(format!("missing lump {index} offset")))?;
        let file_len = read_i32(bytes, entry + 4)
            .ok_or_else(|| CmError(format!("missing lump {index} length")))?;
        let offset = nonnegative_to_usize(file_ofs, &format!("lump {index} offset"))?;
        let length = nonnegative_to_usize(file_len, &format!("lump {index} length"))?;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| CmError(format!("lump {index} range overflows")))?;
        if end > len {
            return Err(CmError(format!(
                "lump {index} range {offset}..{end} exceeds file size {len}"
            )));
        }
        *lump = Lump {
            offset,
            len: length,
        };
    }
    Ok(lumps)
}

fn lump_bytes<'a>(
    data: &'a [u8],
    lumps: &[Lump; HEADER_LUMPS],
    index: usize,
) -> Result<&'a [u8], CmError> {
    let lump = lumps
        .get(index)
        .copied()
        .ok_or_else(|| CmError(format!("invalid lump index {index}")))?;
    let end = lump
        .offset
        .checked_add(lump.len)
        .ok_or_else(|| CmError(format!("lump {index} range overflows")))?;
    data.get(lump.offset..end)
        .ok_or_else(|| CmError(format!("lump {index} is out of range")))
}

fn parse_shaders(raw: &[u8]) -> Result<Vec<CShader>, CmError> {
    if !raw.len().is_multiple_of(SHADER_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadShaders: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / SHADER_SIZE;
    if count < 1 {
        return Err(CmError("Map with no shaders".to_owned()));
    }
    let mut shaders = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * SHADER_SIZE;
        let name_bytes = raw
            .get(base..base + 64)
            .ok_or_else(|| CmError(format!("shader {index} name out of range")))?;
        let name_end = name_bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(name_bytes.len());
        let name = String::from_utf8_lossy(&name_bytes[..name_end]).into_owned();
        let surface_flags = read_i32(raw, base + 64)
            .ok_or_else(|| CmError(format!("shader {index} missing surface flags")))?;
        let content_flags = read_i32(raw, base + 68)
            .ok_or_else(|| CmError(format!("shader {index} missing content flags")))?;
        shaders.push(CShader {
            name,
            surface_flags,
            content_flags,
        });
    }
    Ok(shaders)
}

fn parse_planes(raw: &[u8]) -> Result<Vec<CPlane>, CmError> {
    if !raw.len().is_multiple_of(PLANE_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadPlanes: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / PLANE_SIZE;
    if count < 1 {
        return Err(CmError("Map with no planes".to_owned()));
    }
    let mut planes = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * PLANE_SIZE;
        let x = read_f32(raw, base)
            .ok_or_else(|| CmError(format!("plane {index} missing normal x")))?;
        let y = read_f32(raw, base + 4)
            .ok_or_else(|| CmError(format!("plane {index} missing normal y")))?;
        let z = read_f32(raw, base + 8)
            .ok_or_else(|| CmError(format!("plane {index} missing normal z")))?;
        let dist = read_f32(raw, base + 12)
            .ok_or_else(|| CmError(format!("plane {index} missing distance")))?;
        let normal = [x, y, z];
        let mut signbits = 0_u8;
        for (axis, &component) in normal.iter().enumerate() {
            if component < 0.0 {
                signbits |= 1_u8 << axis;
            }
        }
        planes.push(CPlane {
            normal,
            dist,
            signbits,
        });
    }
    Ok(planes)
}

fn parse_index_lump(raw: &[u8], label: &str) -> Result<Vec<usize>, CmError> {
    if !raw.len().is_multiple_of(INDEX_SIZE) {
        return Err(CmError(format!("{label}: funny lump size {}", raw.len())));
    }
    let count = raw.len() / INDEX_SIZE;
    let mut values = Vec::with_capacity(count);
    for index in 0..count {
        let value = read_u32(raw, index * INDEX_SIZE)
            .ok_or_else(|| CmError(format!("{label}: missing index {index}")))?;
        values.push(u32_to_usize(value, label)?);
    }
    Ok(values)
}

fn parse_leafs(
    raw: &[u8],
    num_leaf_surfaces: usize,
    num_leaf_brushes: usize,
) -> Result<(Vec<CLeaf>, i32), CmError> {
    if !raw.len().is_multiple_of(LEAF_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadLeafs: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / LEAF_SIZE;
    if count < 1 {
        return Err(CmError("Map with no leafs".to_owned()));
    }
    let mut leafs = Vec::with_capacity(count);
    let mut num_areas = 0_i32;
    for index in 0..count {
        let base = index * LEAF_SIZE;
        let cluster =
            read_i32(raw, base).ok_or_else(|| CmError(format!("leaf {index} missing cluster")))?;
        let area =
            read_i32(raw, base + 4).ok_or_else(|| CmError(format!("leaf {index} missing area")))?;
        let mut mins = [0.0_f32; 3];
        for (axis, min) in mins.iter_mut().enumerate() {
            let value = read_i32(raw, base + 8 + axis * 4)
                .ok_or_else(|| CmError(format!("leaf {index} missing mins")))?;
            *min = int_to_float(value);
        }
        let mut maxs = [0.0_f32; 3];
        for (axis, max) in maxs.iter_mut().enumerate() {
            let value = read_i32(raw, base + 20 + axis * 4)
                .ok_or_else(|| CmError(format!("leaf {index} missing maxs")))?;
            *max = int_to_float(value);
        }
        let first_leaf_surface = read_i32(raw, base + 32)
            .ok_or_else(|| CmError(format!("leaf {index} missing first surface")))?;
        let leaf_surfaces = read_i32(raw, base + 36)
            .ok_or_else(|| CmError(format!("leaf {index} missing surface count")))?;
        let first_leaf_brush = read_i32(raw, base + 40)
            .ok_or_else(|| CmError(format!("leaf {index} missing first brush")))?;
        let leaf_brushes = read_i32(raw, base + 44)
            .ok_or_else(|| CmError(format!("leaf {index} missing brush count")))?;

        let first_leaf_surface =
            nonnegative_to_usize(first_leaf_surface, &format!("leaf {index} first surface"))?;
        let leaf_surfaces =
            nonnegative_to_usize(leaf_surfaces, &format!("leaf {index} surface count"))?;
        let first_leaf_brush =
            nonnegative_to_usize(first_leaf_brush, &format!("leaf {index} first brush"))?;
        let leaf_brushes =
            nonnegative_to_usize(leaf_brushes, &format!("leaf {index} brush count"))?;

        let surface_end = first_leaf_surface
            .checked_add(leaf_surfaces)
            .ok_or_else(|| CmError(format!("leaf {index} surface range overflows")))?;
        if surface_end > num_leaf_surfaces {
            return Err(CmError(format!(
                "leaf {index} surface range {first_leaf_surface}..{surface_end} exceeds {num_leaf_surfaces} entries"
            )));
        }
        let brush_end = first_leaf_brush
            .checked_add(leaf_brushes)
            .ok_or_else(|| CmError(format!("leaf {index} brush range overflows")))?;
        if brush_end > num_leaf_brushes {
            return Err(CmError(format!(
                "leaf {index} brush range {first_leaf_brush}..{brush_end} exceeds {num_leaf_brushes} entries"
            )));
        }

        if area >= num_areas {
            let next = area
                .checked_add(1)
                .ok_or_else(|| CmError(format!("leaf {index} area {area} overflows")))?;
            if next > MAX_LOADED_AREAS {
                return Err(CmError(format!(
                    "leaf {index} area {area} exceeds MAX_MAP_AREAS"
                )));
            }
            num_areas = next;
        }

        leafs.push(CLeaf {
            cluster,
            area,
            mins,
            maxs,
            first_leaf_surface,
            num_leaf_surfaces: leaf_surfaces,
            first_leaf_brush,
            num_leaf_brushes: leaf_brushes,
        });
    }
    Ok((leafs, num_areas))
}

fn parse_brush_sides(
    raw: &[u8],
    num_planes: usize,
    shaders: &[CShader],
) -> Result<Vec<CBrushSide>, CmError> {
    if !raw.len().is_multiple_of(BRUSH_SIDE_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadBrushSides: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / BRUSH_SIDE_SIZE;
    let mut sides = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * BRUSH_SIDE_SIZE;
        let plane_num = read_i32(raw, base)
            .ok_or_else(|| CmError(format!("brush side {index} missing planeNum")))?;
        let plane_index = nonnegative_to_usize(plane_num, &format!("brush side {index} planeNum"))?;
        if plane_index >= num_planes {
            return Err(CmError(format!(
                "brush side {index} planeNum {plane_num} out of range ({num_planes} planes)"
            )));
        }
        let shader_num = read_i32(raw, base + 4)
            .ok_or_else(|| CmError(format!("brush side {index} missing shaderNum")))?;
        let resolved = usize::try_from(shader_num)
            .ok()
            .and_then(|shader_index| shaders.get(shader_index));
        let (shader_num, surface_flags) = match resolved {
            Some(shader) => (shader_num, shader.surface_flags),
            // Keep loading maps with bad brush-side shader references, matching
            // the requested tolerant fallback (C uses Com_Error here).
            None => (0, 0),
        };
        sides.push(CBrushSide {
            plane_index,
            surface_flags,
            shader_num,
        });
    }
    Ok(sides)
}

fn bound_brush(planes: &[CPlane], sides: &[CBrushSide]) -> ([f32; 3], [f32; 3]) {
    let side_dist = |side_index: usize| -> Option<f32> {
        let side = sides.get(side_index)?;
        planes.get(side.plane_index).map(|plane| plane.dist)
    };
    let min_x = side_dist(0).map_or(0.0, |dist| -dist);
    let max_x = side_dist(1).unwrap_or(0.0);
    let min_y = side_dist(2).map_or(0.0, |dist| -dist);
    let max_y = side_dist(3).unwrap_or(0.0);
    let min_z = side_dist(4).map_or(0.0, |dist| -dist);
    let max_z = side_dist(5).unwrap_or(0.0);
    ([min_x, min_y, min_z], [max_x, max_y, max_z])
}

fn parse_brushes(
    raw: &[u8],
    brush_sides: &[CBrushSide],
    planes: &[CPlane],
    shaders: &[CShader],
) -> Result<Vec<CBrush>, CmError> {
    if !raw.len().is_multiple_of(BRUSH_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadBrushes: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / BRUSH_SIZE;
    let mut brushes = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * BRUSH_SIZE;
        let first_side = read_i32(raw, base)
            .ok_or_else(|| CmError(format!("brush {index} missing firstSide")))?;
        let num_sides = read_i32(raw, base + 4)
            .ok_or_else(|| CmError(format!("brush {index} missing numSides")))?;
        let shader_num = read_i32(raw, base + 8)
            .ok_or_else(|| CmError(format!("brush {index} missing shaderNum")))?;

        let first_side = nonnegative_to_usize(first_side, &format!("brush {index} firstSide"))?;
        let num_sides = nonnegative_to_usize(num_sides, &format!("brush {index} numSides"))?;
        let side_end = first_side
            .checked_add(num_sides)
            .ok_or_else(|| CmError(format!("brush {index} side range overflows")))?;
        let sides_slice = brush_sides.get(first_side..side_end).ok_or_else(|| {
            CmError(format!(
                "brush {index} side range {first_side}..{side_end} exceeds {} sides",
                brush_sides.len()
            ))
        })?;

        let shader_index = nonnegative_to_usize(shader_num, &format!("brush {index} shaderNum"))?;
        let shader = shaders.get(shader_index).ok_or_else(|| {
            CmError(format!(
                "CMod_LoadBrushes: bad shaderNum {shader_num} on brush {index}"
            ))
        })?;

        let sides = sides_slice.to_vec();
        let (bounds_min, bounds_max) = bound_brush(planes, &sides);
        brushes.push(CBrush {
            shader_num,
            contents: shader.content_flags,
            bounds_min,
            bounds_max,
            sides,
            check_count: 0,
        });
    }
    Ok(brushes)
}

const MST_PATCH: i32 = 2;
const MAX_PATCH_VERTS: usize = 1024;

fn parse_patches(
    surface_lump: &[u8],
    drawvert_lump: &[u8],
    shaders: &[CShader],
) -> Result<Vec<Option<CPatch>>, CmError> {
    let count = surface_lump.len() / SURFACE_SIZE;
    let vert_count = drawvert_lump.len() / DRAWVERT_SIZE;
    let mut patches: Vec<Option<CPatch>> = vec![None; count];
    for (index, slot) in patches.iter_mut().enumerate() {
        let base = index * SURFACE_SIZE;
        // shaderNum, fogNum, surfaceType, firstVert
        let shader_num = read_i32(surface_lump, base)
            .ok_or_else(|| CmError(format!("surface {index} missing shader")))?;
        let surface_type = read_i32(surface_lump, base + 8)
            .ok_or_else(|| CmError(format!("surface {index} missing type")))?;
        if surface_type != MST_PATCH {
            continue;
        }
        let first_vert = read_i32(surface_lump, base + 12)
            .ok_or_else(|| CmError(format!("surface {index} missing firstVert")))?;
        let width = read_i32(surface_lump, base + 96)
            .ok_or_else(|| CmError(format!("surface {index} missing patchWidth")))?;
        let height = read_i32(surface_lump, base + 100)
            .ok_or_else(|| CmError(format!("surface {index} missing patchHeight")))?;
        let (Ok(width_usize), Ok(height_usize), Ok(first_usize)) = (
            usize::try_from(width),
            usize::try_from(height),
            usize::try_from(first_vert),
        ) else {
            return Err(CmError(format!(
                "patch surface {index} has negative dimensions"
            )));
        };
        let Some(vertex_total) = width_usize.checked_mul(height_usize) else {
            return Err(CmError(format!(
                "patch surface {index} vertex count overflows"
            )));
        };
        if vertex_total > MAX_PATCH_VERTS {
            return Err(CmError("ParseMesh: MAX_PATCH_VERTS".to_owned()));
        }
        let Some(vertex_end) = first_usize.checked_add(vertex_total) else {
            return Err(CmError(format!(
                "patch surface {index} vertex range overflows"
            )));
        };
        if vertex_end > vert_count {
            return Err(CmError(format!(
                "patch surface {index} vertices {first_usize}..{vertex_end} exceed {vert_count}"
            )));
        }
        let mut points = Vec::with_capacity(vertex_total);
        for vert in first_usize..vertex_end {
            let vbase = vert * DRAWVERT_SIZE;
            let x = read_f32(drawvert_lump, vbase)
                .ok_or_else(|| CmError(format!("drawvert {vert} missing x")))?;
            let y = read_f32(drawvert_lump, vbase + 4)
                .ok_or_else(|| CmError(format!("drawvert {vert} missing y")))?;
            let z = read_f32(drawvert_lump, vbase + 8)
                .ok_or_else(|| CmError(format!("drawvert {vert} missing z")))?;
            points.push([x, y, z]);
        }
        let shader = usize::try_from(shader_num)
            .ok()
            .and_then(|index| shaders.get(index));
        let (contents, surface_flags) =
            shader.map_or((0, 0), |entry| (entry.content_flags, entry.surface_flags));
        let collision = crate::cm_patch::generate_patch_collide(width_usize, height_usize, &points);
        *slot = Some(CPatch {
            shader_num,
            contents,
            surface_flags,
            collision,
        });
    }
    Ok(patches)
}

fn parse_models(
    raw: &[u8],
    num_brushes: usize,
    num_surfaces: usize,
    leaf_brushes: &mut Vec<usize>,
    leaf_surfaces: &mut Vec<usize>,
) -> Result<Vec<CModel>, CmError> {
    if !raw.len().is_multiple_of(MODEL_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadSubmodels: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / MODEL_SIZE;
    if count < 1 {
        return Err(CmError("Map with no models".to_owned()));
    }
    if count > MAX_SUBMODELS {
        return Err(CmError("MAX_SUBMODELS exceeded".to_owned()));
    }
    let mut models = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * MODEL_SIZE;
        let mut mins = [0.0_f32; 3];
        for (axis, min) in mins.iter_mut().enumerate() {
            let value = read_f32(raw, base + axis * 4)
                .ok_or_else(|| CmError(format!("model {index} missing mins")))?;
            *min = value - 1.0;
        }
        let mut maxs = [0.0_f32; 3];
        for (axis, max) in maxs.iter_mut().enumerate() {
            let value = read_f32(raw, base + 12 + axis * 4)
                .ok_or_else(|| CmError(format!("model {index} missing maxs")))?;
            *max = value + 1.0;
        }
        let first_surface = read_i32(raw, base + 24)
            .ok_or_else(|| CmError(format!("model {index} missing firstSurface")))?;
        let model_surfaces = read_i32(raw, base + 28)
            .ok_or_else(|| CmError(format!("model {index} missing numSurfaces")))?;
        let first_brush = read_i32(raw, base + 32)
            .ok_or_else(|| CmError(format!("model {index} missing firstBrush")))?;
        let model_brushes = read_i32(raw, base + 36)
            .ok_or_else(|| CmError(format!("model {index} missing numBrushes")))?;

        let mut leaf = CLeaf::default();
        if index != 0 {
            let first_brush =
                nonnegative_to_usize(first_brush, &format!("model {index} firstBrush"))?;
            let model_brushes =
                nonnegative_to_usize(model_brushes, &format!("model {index} numBrushes"))?;
            let brush_end = first_brush
                .checked_add(model_brushes)
                .ok_or_else(|| CmError(format!("model {index} brush range overflows")))?;
            if brush_end > num_brushes {
                return Err(CmError(format!(
                    "model {index} brush range {first_brush}..{brush_end} exceeds {num_brushes} brushes"
                )));
            }
            let first_leaf_brush = leaf_brushes.len();
            leaf_brushes.extend(first_brush..brush_end);
            leaf.first_leaf_brush = first_leaf_brush;
            leaf.num_leaf_brushes = model_brushes;

            let first_surface =
                nonnegative_to_usize(first_surface, &format!("model {index} firstSurface"))?;
            let model_surfaces =
                nonnegative_to_usize(model_surfaces, &format!("model {index} numSurfaces"))?;
            let surface_end = first_surface
                .checked_add(model_surfaces)
                .ok_or_else(|| CmError(format!("model {index} surface range overflows")))?;
            if surface_end > num_surfaces {
                return Err(CmError(format!(
                    "model {index} surface range {first_surface}..{surface_end} exceeds {num_surfaces} surfaces"
                )));
            }
            let first_leaf_surface = leaf_surfaces.len();
            leaf_surfaces.extend(first_surface..surface_end);
            leaf.first_leaf_surface = first_leaf_surface;
            leaf.num_leaf_surfaces = model_surfaces;
        }

        models.push(CModel {
            mins,
            maxs,
            origin: [0.0; 3],
            head_node: 0,
            first_surface,
            num_surfaces: model_surfaces,
            leaf,
        });
    }
    Ok(models)
}

fn parse_nodes(raw: &[u8], num_planes: usize, num_leafs: usize) -> Result<Vec<CNode>, CmError> {
    if !raw.len().is_multiple_of(NODE_SIZE) {
        return Err(CmError(format!(
            "CMod_LoadNodes: funny lump size {}",
            raw.len()
        )));
    }
    let count = raw.len() / NODE_SIZE;
    if count < 1 {
        return Err(CmError("Map has no nodes".to_owned()));
    }
    let mut nodes = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * NODE_SIZE;
        let plane_num =
            read_i32(raw, base).ok_or_else(|| CmError(format!("node {index} missing planeNum")))?;
        let plane_index = nonnegative_to_usize(plane_num, &format!("node {index} planeNum"))?;
        if plane_index >= num_planes {
            return Err(CmError(format!(
                "node {index} planeNum {plane_num} out of range ({num_planes} planes)"
            )));
        }
        let child0 = read_i32(raw, base + 4)
            .ok_or_else(|| CmError(format!("node {index} missing child 0")))?;
        let child1 = read_i32(raw, base + 8)
            .ok_or_else(|| CmError(format!("node {index} missing child 1")))?;
        for child in [child0, child1] {
            if child >= 0 {
                let child_node = nonnegative_to_usize(child, &format!("node {index} child"))?;
                if child_node >= count {
                    return Err(CmError(format!(
                        "node {index} child node {child} out of range ({count} nodes)"
                    )));
                }
            } else {
                let leaf_number = -1_i64 - i64::from(child);
                let leaf = usize::try_from(leaf_number)
                    .ok()
                    .ok_or_else(|| CmError(format!("node {index} bad leaf child {child}")))?;
                if leaf >= num_leafs {
                    return Err(CmError(format!(
                        "node {index} child leaf {leaf} out of range ({num_leafs} leafs)"
                    )));
                }
            }
        }
        nodes.push(CNode {
            plane_index,
            children: [child0, child1],
        });
    }
    Ok(nodes)
}

fn parse_entity_string(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw)
        .trim_end_matches('\0')
        .to_owned()
}

fn parse_visibility(raw: &[u8]) -> Result<(i32, i32, Vec<u8>, bool), CmError> {
    if raw.is_empty() {
        return Ok((1, 1, vec![0xff], false));
    }
    if raw.len() < VIS_HEADER_SIZE {
        return Err(CmError(format!(
            "visibility lump too small: {} bytes",
            raw.len()
        )));
    }
    let num_clusters =
        read_i32(raw, 0).ok_or_else(|| CmError("visibility missing cluster count".to_owned()))?;
    let cluster_bytes =
        read_i32(raw, 4).ok_or_else(|| CmError("visibility missing cluster bytes".to_owned()))?;
    if num_clusters <= 0 || cluster_bytes <= 0 {
        return Ok((1, 1, vec![0xff], false));
    }
    let data = raw
        .get(VIS_HEADER_SIZE..)
        .ok_or_else(|| CmError("visibility header truncated".to_owned()))?;
    let clusters = nonnegative_to_usize(num_clusters, "visibility cluster count")?;
    let bytes_per_cluster = nonnegative_to_usize(cluster_bytes, "visibility cluster bytes")?;
    let needed = clusters
        .checked_mul(bytes_per_cluster)
        .ok_or_else(|| CmError("visibility table size overflows".to_owned()))?;
    if data.len() < needed {
        let data_len = data.len();
        return Err(CmError(format!(
            "visibility lump too small: {data_len} bytes, need {needed}"
        )));
    }
    Ok((num_clusters, cluster_bytes, data.to_vec(), true))
}

fn bounds_intersect_point(mins: [f32; 3], maxs: [f32; 3], point: [f32; 3]) -> bool {
    !(maxs[0] < point[0] - SURFACE_CLIP_EPSILON
        || maxs[1] < point[1] - SURFACE_CLIP_EPSILON
        || maxs[2] < point[2] - SURFACE_CLIP_EPSILON
        || mins[0] > point[0] + SURFACE_CLIP_EPSILON
        || mins[1] > point[1] + SURFACE_CLIP_EPSILON
        || mins[2] > point[2] + SURFACE_CLIP_EPSILON)
}

impl ClipMap {
    /// Parse an IBSP v46 collision map from raw bytes.
    ///
    /// # Errors
    ///
    /// Returns [`CmError`] if the header, lump ranges, record sizes, or
    /// referenced plane/shader/brush/leaf indexes are invalid.
    pub fn load(bytes: &[u8]) -> Result<Self, CmError> {
        let lumps = parse_header(bytes)?;

        let shaders = parse_shaders(lump_bytes(bytes, &lumps, LUMP_SHADERS)?)?;
        let planes = parse_planes(lump_bytes(bytes, &lumps, LUMP_PLANES)?)?;
        let mut leaf_surfaces = parse_index_lump(
            lump_bytes(bytes, &lumps, LUMP_LEAFSURFACES)?,
            "CMod_LoadLeafSurfaces",
        )?;
        let mut leaf_brushes = parse_index_lump(
            lump_bytes(bytes, &lumps, LUMP_LEAFBRUSHES)?,
            "CMod_LoadLeafBrushes",
        )?;
        let (leafs, num_areas) = parse_leafs(
            lump_bytes(bytes, &lumps, LUMP_LEAFS)?,
            leaf_surfaces.len(),
            leaf_brushes.len(),
        )?;
        let brush_sides = parse_brush_sides(
            lump_bytes(bytes, &lumps, LUMP_BRUSHSIDES)?,
            planes.len(),
            &shaders,
        )?;
        let brushes = parse_brushes(
            lump_bytes(bytes, &lumps, LUMP_BRUSHES)?,
            &brush_sides,
            &planes,
            &shaders,
        )?;

        let surface_lump = lump_bytes(bytes, &lumps, LUMP_SURFACES)?;
        if !surface_lump.len().is_multiple_of(SURFACE_SIZE) {
            return Err(CmError(format!(
                "CMod_LoadPatches: funny surface lump size {}",
                surface_lump.len()
            )));
        }
        let drawvert_lump = lump_bytes(bytes, &lumps, LUMP_DRAWVERTS)?;
        if !drawvert_lump.len().is_multiple_of(DRAWVERT_SIZE) {
            return Err(CmError(format!(
                "CMod_LoadPatches: funny drawvert lump size {}",
                drawvert_lump.len()
            )));
        }
        let num_surfaces = surface_lump.len() / SURFACE_SIZE;
        let patches = parse_patches(surface_lump, drawvert_lump, &shaders)?;

        let models = parse_models(
            lump_bytes(bytes, &lumps, LUMP_MODELS)?,
            brushes.len(),
            num_surfaces,
            &mut leaf_brushes,
            &mut leaf_surfaces,
        )?;
        let nodes = parse_nodes(
            lump_bytes(bytes, &lumps, LUMP_NODES)?,
            planes.len(),
            leafs.len(),
        )?;
        let entity_string = parse_entity_string(lump_bytes(bytes, &lumps, LUMP_ENTITIES)?);
        let (num_clusters, cluster_bytes, visibility, vised) =
            parse_visibility(lump_bytes(bytes, &lumps, LUMP_VISIBILITY)?)?;

        let areas = nonnegative_to_usize(num_areas, "area count")?;
        let portal_count = areas
            .checked_mul(areas)
            .ok_or_else(|| CmError("area portal table size overflows".to_owned()))?;

        let mut map = Self {
            name: String::new(),
            shaders,
            planes,
            nodes,
            leafs,
            leaf_brushes,
            leaf_surfaces,
            brushes,
            models,
            entity_string,
            num_clusters,
            cluster_bytes,
            visibility,
            vised,
            num_areas,
            area_portals: vec![0; portal_count],
            areas: vec![CArea::default(); areas],
            floodvalid: 0,
            patches,
        };
        crate::cm_test::flood_area_connections(&mut map);
        Ok(map)
    }

    /// Cluster of a leaf, or `None` if the leaf index is out of range.
    #[must_use]
    pub fn leaf_cluster(&self, leaf: usize) -> Option<i32> {
        self.leafs.get(leaf).map(|entry| entry.cluster)
    }

    /// PVS row for a cluster, or `None` if the cluster/row is out of range.
    #[must_use]
    pub fn cluster_pvs(&self, cluster: usize) -> Option<&[u8]> {
        let clusters = usize::try_from(self.num_clusters).ok()?;
        let row_bytes = usize::try_from(self.cluster_bytes).ok()?;
        if cluster >= clusters || row_bytes == 0 {
            return None;
        }
        let start = cluster.checked_mul(row_bytes)?;
        let end = start.checked_add(row_bytes)?;
        self.visibility.get(start..end)
    }

    /// Find the leaf containing `point` for a model.
    ///
    /// The world model (`model == 0`) starts at node `0`. Submodels start at
    /// [`CModel::head_node`], mirroring `CM_PointLeafnum_r(p, headnode)`.
    #[must_use]
    pub fn point_leaf(&self, point: [f32; 3], model: usize) -> Option<usize> {
        let mut num = if model == 0 {
            0_i32
        } else {
            self.models.get(model)?.head_node
        };
        let guard = self.nodes.len().saturating_add(1);
        for _ in 0..guard {
            if num < 0 {
                let leaf_number = -1_i64 - i64::from(num);
                let leaf = usize::try_from(leaf_number).ok()?;
                return (leaf < self.leafs.len()).then_some(leaf);
            }
            let node = self.nodes.get(usize::try_from(num).ok()?)?;
            let plane = self.planes.get(node.plane_index)?;
            let distance = dot_product(&plane.normal, &point) - plane.dist;
            num = if distance < 0.0 {
                node.children[1]
            } else {
                node.children[0]
            };
        }
        None
    }

    /// Contents at `point` for a model, mirroring `CM_PointContents`.
    ///
    /// The world model traverses the node tree; inline submodels evaluate their
    /// synthetic leaf brush list.
    #[must_use]
    pub fn point_contents(&self, point: [f32; 3], model: usize) -> i32 {
        if self.nodes.is_empty() {
            return 0;
        }
        let leaf = if model == 0 {
            let Some(leaf_index) = self.point_leaf(point, 0) else {
                return 0;
            };
            let Some(leaf) = self.leafs.get(leaf_index) else {
                return 0;
            };
            leaf
        } else {
            let Some(model_data) = self.models.get(model) else {
                return 0;
            };
            &model_data.leaf
        };
        self.leaf_contents(leaf, point)
    }

    fn leaf_contents(&self, leaf: &CLeaf, point: [f32; 3]) -> i32 {
        let Some(brush_end) = leaf.first_leaf_brush.checked_add(leaf.num_leaf_brushes) else {
            return 0;
        };
        let Some(brush_indices) = self.leaf_brushes.get(leaf.first_leaf_brush..brush_end) else {
            return 0;
        };
        let mut contents = 0_i32;
        for &brush_index in brush_indices {
            let Some(brush) = self.brushes.get(brush_index) else {
                continue;
            };
            if !bounds_intersect_point(brush.bounds_min, brush.bounds_max, point) {
                continue;
            }
            let inside = brush.sides.iter().all(|side| {
                let Some(plane) = self.planes.get(side.plane_index) else {
                    return false;
                };
                dot_product(&plane.normal, &point) <= plane.dist
            });
            if inside {
                contents |= brush.contents;
            }
        }
        contents
    }

    /// Bounds of a model, or `None` if the model index is out of range.
    #[must_use]
    pub fn model_bounds(&self, model: usize) -> Option<([f32; 3], [f32; 3])> {
        self.models.get(model).map(|entry| (entry.mins, entry.maxs))
    }

    /// Number of inline models loaded from the BSP.
    #[must_use]
    pub fn inline_model_count(&self) -> usize {
        self.models.len()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::pak::{DEFAULT_BASEDIR, PakSet};

    const LUMPS: usize = HEADER_LUMPS;

    fn put_i32(out: &mut Vec<u8>, value: i32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn put_f32(out: &mut Vec<u8>, value: f32) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    fn push_shader(
        lumps: &mut [Vec<u8>; LUMPS],
        name: &str,
        surface_flags: i32,
        content_flags: i32,
    ) {
        let mut record = [0_u8; SHADER_SIZE];
        let bytes = name.as_bytes();
        let copy_len = bytes.len().min(63);
        record[..copy_len].copy_from_slice(&bytes[..copy_len]);
        record[64..68].copy_from_slice(&surface_flags.to_le_bytes());
        record[68..72].copy_from_slice(&content_flags.to_le_bytes());
        lumps[LUMP_SHADERS].extend_from_slice(&record);
    }

    fn push_plane(lumps: &mut [Vec<u8>; LUMPS], normal: [f32; 3], dist: f32) {
        for component in normal {
            put_f32(&mut lumps[LUMP_PLANES], component);
        }
        put_f32(&mut lumps[LUMP_PLANES], dist);
    }

    fn push_leaf(
        lumps: &mut [Vec<u8>; LUMPS],
        cluster: i32,
        area: i32,
        first_surface: i32,
        num_surfaces: i32,
        first_brush: i32,
        num_brushes: i32,
    ) {
        put_i32(&mut lumps[LUMP_LEAFS], cluster);
        put_i32(&mut lumps[LUMP_LEAFS], area);
        for _ in 0..3 {
            put_i32(&mut lumps[LUMP_LEAFS], 0);
        }
        for _ in 0..3 {
            put_i32(&mut lumps[LUMP_LEAFS], 16);
        }
        put_i32(&mut lumps[LUMP_LEAFS], first_surface);
        put_i32(&mut lumps[LUMP_LEAFS], num_surfaces);
        put_i32(&mut lumps[LUMP_LEAFS], first_brush);
        put_i32(&mut lumps[LUMP_LEAFS], num_brushes);
    }

    fn minimal_lumps() -> [Vec<u8>; LUMPS] {
        let mut lumps: [Vec<u8>; LUMPS] = std::array::from_fn(|_| Vec::new());
        push_shader(&mut lumps, "textures/test/solid", 7, CONTENTS_SOLID);

        // Box [-x=0, +x=16, ...] with normals ordered -x,+x,-y,+y,-z,+z.
        push_plane(&mut lumps, [-1.0, 0.0, 0.0], 0.0);
        push_plane(&mut lumps, [1.0, 0.0, 0.0], 16.0);
        push_plane(&mut lumps, [0.0, -1.0, 0.0], 0.0);
        push_plane(&mut lumps, [0.0, 1.0, 0.0], 16.0);
        push_plane(&mut lumps, [0.0, 0.0, -1.0], 0.0);
        push_plane(&mut lumps, [0.0, 0.0, 1.0], 16.0);

        // One node splitting on plane 0: d >= 0 -> node child 0 (leaf 1),
        // d < 0 -> node child 1 (leaf 0, which owns the brush).
        put_i32(&mut lumps[LUMP_NODES], 0);
        put_i32(&mut lumps[LUMP_NODES], -2);
        put_i32(&mut lumps[LUMP_NODES], -1);
        for _ in 0..6 {
            put_i32(&mut lumps[LUMP_NODES], 0);
        }

        push_leaf(&mut lumps, 0, 0, 0, 0, 0, 1);
        push_leaf(&mut lumps, -1, -1, 0, 0, 0, 0);
        put_i32(&mut lumps[LUMP_LEAFBRUSHES], 0);
        // Leaf surfaces lump stays empty.

        // World model: mins/maxs, 4 ints.
        for _ in 0..3 {
            put_f32(&mut lumps[LUMP_MODELS], 0.0);
        }
        for _ in 0..3 {
            put_f32(&mut lumps[LUMP_MODELS], 16.0);
        }
        put_i32(&mut lumps[LUMP_MODELS], 0);
        put_i32(&mut lumps[LUMP_MODELS], 0);
        put_i32(&mut lumps[LUMP_MODELS], 0);
        put_i32(&mut lumps[LUMP_MODELS], 1);

        // One brush with six sides referencing planes 0..=5.
        put_i32(&mut lumps[LUMP_BRUSHES], 0);
        put_i32(&mut lumps[LUMP_BRUSHES], 6);
        put_i32(&mut lumps[LUMP_BRUSHES], 0);
        for plane_num in 0..6 {
            put_i32(&mut lumps[LUMP_BRUSHSIDES], plane_num);
            put_i32(&mut lumps[LUMP_BRUSHSIDES], 0);
        }

        lumps[LUMP_ENTITIES].extend_from_slice(b"{\n\"classname\" \"worldspawn\"\n}\0");

        // One cluster with a single PVS byte.
        put_i32(&mut lumps[LUMP_VISIBILITY], 1);
        put_i32(&mut lumps[LUMP_VISIBILITY], 1);
        lumps[LUMP_VISIBILITY].push(0x01);
        lumps
    }

    fn build_bsp(lumps: &[Vec<u8>; LUMPS]) -> Vec<u8> {
        let header_end = HEADER_SIZE;
        let mut offsets = [0_usize; LUMPS];
        let mut cursor = header_end;
        for (index, lump) in lumps.iter().enumerate() {
            offsets[index] = cursor;
            cursor += lump.len();
            cursor = (cursor + 3) & !3;
        }
        let mut out = Vec::new();
        out.extend_from_slice(&BSP_IDENT.to_le_bytes());
        put_i32(&mut out, BSP_VERSION);
        for (index, lump) in lumps.iter().enumerate() {
            put_i32(&mut out, i32::try_from(offsets[index]).unwrap());
            put_i32(&mut out, i32::try_from(lump.len()).unwrap());
        }
        assert_eq!(out.len(), header_end, "header size mismatch");
        for (index, lump) in lumps.iter().enumerate() {
            while out.len() < offsets[index] {
                out.push(0);
            }
            out.extend_from_slice(lump);
        }
        out
    }

    fn minimal_bsp() -> Vec<u8> {
        build_bsp(&minimal_lumps())
    }

    #[test]
    fn synthetic_bsp_loads_and_tests_world() {
        let bytes = minimal_bsp();
        let cm = ClipMap::load(&bytes).expect("minimal BSP should load");

        assert_eq!(cm.shaders.len(), 1, "shader count");
        assert_eq!(cm.shaders[0].name, "textures/test/solid", "shader name");
        assert_eq!(cm.shaders[0].surface_flags, 7, "shader surface flags");
        assert_eq!(cm.shaders[0].content_flags, CONTENTS_SOLID, "contents");
        assert_eq!(cm.inline_model_count(), 1, "inline model count");
        assert_eq!(cm.models.len(), 1, "model count");
        assert!(cm.entity_string.contains("worldspawn"), "entity string");
        assert!(cm.vised, "valid visibility should set vised");
        assert_eq!(cm.num_clusters, 1, "cluster count");
        assert_eq!(cm.cluster_bytes, 1, "cluster bytes");
        assert_eq!(cm.cluster_pvs(0), Some(&[0x01_u8][..]), "cluster 0 PVS");
        assert_eq!(cm.cluster_pvs(1), None, "cluster 1 out of range");
        assert_eq!(cm.num_areas, 1, "area count from leaves");
        assert_eq!(cm.area_portals.len(), 1, "area portal table");

        let expected_signbits = [1_u8, 0, 2, 0, 4, 0];
        for (plane, expected) in cm.planes.iter().zip(expected_signbits) {
            assert_eq!(plane.signbits, expected, "plane signbits");
        }

        assert_eq!(cm.planes.len(), 6, "plane count");
        assert_eq!(cm.nodes.len(), 1, "node count");
        assert_eq!(cm.leafs.len(), 2, "leaf count");
        assert_eq!(cm.brushes.len(), 1, "brush count");
        assert_eq!(cm.brushes[0].sides.len(), 6, "brush side count");
        assert_eq!(cm.brushes[0].contents, CONTENTS_SOLID, "brush contents");
        assert_eq!(cm.brushes[0].sides[0].surface_flags, 7, "side flags");
        for axis in 0..3 {
            assert!(
                (cm.brushes[0].bounds_min[axis] - 0.0).abs() < f32::EPSILON,
                "brush min axis {axis}"
            );
            assert!(
                (cm.brushes[0].bounds_max[axis] - 16.0).abs() < f32::EPSILON,
                "brush max axis {axis}"
            );
        }

        let (mins, maxs) = cm.model_bounds(0).expect("world bounds");
        for axis in 0..3 {
            assert!(
                (mins[axis] - -1.0).abs() < f32::EPSILON,
                "model min axis {axis}"
            );
            assert!(
                (maxs[axis] - 17.0).abs() < f32::EPSILON,
                "model max axis {axis}"
            );
        }
        assert_eq!(cm.model_bounds(1), None, "missing model bounds");

        assert_eq!(cm.point_leaf([8.0, 8.0, 8.0], 0), Some(0), "inside leaf");
        assert_eq!(cm.point_leaf([-8.0, 0.0, 0.0], 0), Some(1), "outside leaf");
        assert_eq!(cm.point_leaf([8.0, 8.0, 8.0], 9), None, "bad model");
        assert_eq!(cm.leaf_cluster(0), Some(0), "leaf 0 cluster");
        assert_eq!(cm.leaf_cluster(1), Some(-1), "leaf 1 cluster");
        assert_eq!(cm.leaf_cluster(2), None, "missing leaf cluster");

        assert_eq!(
            cm.point_contents([8.0, 8.0, 8.0], 0),
            CONTENTS_SOLID,
            "inside solid"
        );
        assert_eq!(
            cm.point_contents([16.0, 8.0, 8.0], 0),
            CONTENTS_SOLID,
            "on +x face"
        );
        assert_eq!(
            cm.point_contents([0.0, 0.0, 0.0], 0),
            0,
            "on -x face splits to empty leaf"
        );
        assert_eq!(cm.point_contents([20.0, 8.0, 8.0], 0), 0, "outside brush");
        assert_eq!(cm.point_contents([-8.0, 0.0, 0.0], 0), 0, "empty leaf");
        assert_eq!(
            cm.point_contents([8.0, 8.0, 8.0], 9),
            0,
            "bad model contents"
        );
        assert_eq!(
            cm.point_contents([8.0, 8.0, 8.0], 1),
            0,
            "world model leaf is empty"
        );
    }

    #[test]
    fn synthetic_visibility_fallback() {
        let mut lumps = minimal_lumps();
        lumps[LUMP_VISIBILITY].clear();
        let cm = ClipMap::load(&build_bsp(&lumps)).expect("fallback visibility loads");
        assert!(!cm.vised, "missing visibility should not be vised");
        assert_eq!(cm.num_clusters, 1, "fallback cluster count");
        assert_eq!(cm.cluster_bytes, 1, "fallback cluster bytes");
        assert_eq!(cm.visibility, vec![0xff], "fallback visibility bytes");
        assert_eq!(cm.cluster_pvs(0), Some(&[0xff_u8][..]), "fallback PVS row");
        assert_eq!(cm.cluster_pvs(1), None, "fallback cluster out of range");
    }

    #[test]
    fn synthetic_invalid_brush_side_shader_falls_back() {
        let mut lumps = minimal_lumps();
        // Rewrite each brush side's shaderNum to an out-of-range value.
        for side in 0..6 {
            let offset = side * BRUSH_SIDE_SIZE + 4;
            lumps[LUMP_BRUSHSIDES][offset..offset + 4].copy_from_slice(&99_i32.to_le_bytes());
        }
        let cm = ClipMap::load(&build_bsp(&lumps)).expect("bad side shader falls back");
        for side in &cm.brushes[0].sides {
            assert_eq!(side.shader_num, 0, "fallback shader number");
            assert_eq!(side.surface_flags, 0, "fallback surface flags");
        }
    }

    #[test]
    fn load_rejects_malformed_headers_and_lumps() {
        let valid = minimal_bsp();

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(ClipMap::load(&bad_magic).is_err(), "bad magic accepted");

        let mut bad_version = valid.clone();
        bad_version[4..8].copy_from_slice(&45_i32.to_le_bytes());
        assert!(ClipMap::load(&bad_version).is_err(), "bad version accepted");

        assert!(
            ClipMap::load(&valid[..HEADER_SIZE - 1]).is_err(),
            "truncated header accepted"
        );
        assert!(
            ClipMap::load(&valid[..valid.len() - 1]).is_err(),
            "truncated lump accepted"
        );

        let mut misaligned_shaders = valid;
        let shader_len_offset = 8 + LUMP_SHADERS * 8 + 4;
        let misaligned_len = i32::try_from(SHADER_SIZE).unwrap() - 1;
        misaligned_shaders[shader_len_offset..shader_len_offset + 4]
            .copy_from_slice(&misaligned_len.to_le_bytes());
        assert!(
            ClipMap::load(&misaligned_shaders).is_err(),
            "misaligned shader lump accepted"
        );

        let mut bad_plane_ref = minimal_lumps();
        bad_plane_ref[LUMP_BRUSHSIDES][..4].copy_from_slice(&99_i32.to_le_bytes());
        assert!(
            ClipMap::load(&build_bsp(&bad_plane_ref)).is_err(),
            "bad brush side plane accepted"
        );

        let mut bad_node_plane = minimal_lumps();
        bad_node_plane[LUMP_NODES][..4].copy_from_slice(&(-1_i32).to_le_bytes());
        assert!(
            ClipMap::load(&build_bsp(&bad_node_plane)).is_err(),
            "negative node plane accepted"
        );

        let mut bad_brush_shader = minimal_lumps();
        bad_brush_shader[LUMP_BRUSHES][8..12].copy_from_slice(&99_i32.to_le_bytes());
        assert!(
            ClipMap::load(&build_bsp(&bad_brush_shader)).is_err(),
            "bad brush shader accepted"
        );

        let mut bad_leaf_range = minimal_lumps();
        bad_leaf_range[LUMP_LEAFS][40..44].copy_from_slice(&50_i32.to_le_bytes());
        assert!(
            ClipMap::load(&build_bsp(&bad_leaf_range)).is_err(),
            "bad leaf brush range accepted"
        );

        let mut short_visibility = minimal_lumps();
        short_visibility[LUMP_VISIBILITY].clear();
        short_visibility[LUMP_VISIBILITY].extend_from_slice(&[0_u8; 4]);
        assert!(
            ClipMap::load(&build_bsp(&short_visibility)).is_err(),
            "short visibility lump accepted"
        );
    }

    #[test]
    fn asset_q3dm1_loads_brush_collision() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping asset_q3dm1_loads_brush_collision: {DEFAULT_BASEDIR} missing");
            return;
        }
        let paks = PakSet::open(basedir).expect("open baseq3 paks");
        let bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let cm = ClipMap::load(&bytes).expect("parse q3dm1 collision map");

        assert_eq!(cm.shaders.len(), 94, "q3dm1 shader count");
        assert_eq!(cm.planes.len(), 2276, "q3dm1 plane count");
        assert_eq!(cm.nodes.len(), 2107, "q3dm1 node count");
        assert_eq!(cm.leafs.len(), 2109, "q3dm1 leaf count");
        assert_eq!(cm.leaf_brushes.len(), 6687, "q3dm1 leaf brush count");
        assert_eq!(cm.leaf_surfaces.len(), 4569, "q3dm1 leaf surface count");
        assert_eq!(cm.brushes.len(), 987, "q3dm1 brush count");
        let total_brush_sides: usize = cm.brushes.iter().map(|b| b.sides.len()).sum();
        assert_eq!(total_brush_sides, 6443, "q3dm1 brush side count");
        assert_eq!(cm.inline_model_count(), 1, "q3dm1 inline model count");
        assert!(cm.entity_string.contains("worldspawn"), "q3dm1 worldspawn");
        assert!(cm.vised, "q3dm1 visibility present");
        assert_eq!(cm.num_clusters, 942, "q3dm1 cluster count");
        assert_eq!(cm.cluster_bytes, 120, "q3dm1 cluster bytes");
        assert_eq!(cm.num_areas, 2, "q3dm1 area count");
        assert_eq!(cm.area_portals.len(), 4, "q3dm1 area portal count");
        let patch_count = cm.patches.iter().flatten().count();
        assert!(
            patch_count > 0,
            "q3dm1 should load collision patches, got {patch_count}"
        );

        let spawn = [936.0, 824.0, -16.0];
        let leaf = cm.point_leaf(spawn, 0).expect("spawn leaf");
        assert!(
            cm.leaf_cluster(leaf).is_some_and(|cluster| cluster >= 0),
            "spawn cluster"
        );
        assert!(
            cm.cluster_pvs(739).is_some_and(|row| row.len() == 120),
            "q3dm1 cluster 739 PVS row"
        );
        assert_eq!(cm.point_contents(spawn, 0), 0, "spawn not solid");

        // Center of brush 0 (a solid box around x=256..544, y=1392..1408,
        // z=128..216) lies in a leaf whose brush list also includes a clip
        // brush, so the OR'd contents are solid | playerclip.
        let solid_point = [400.0, 1400.0, 172.0];
        assert_eq!(
            cm.point_contents(solid_point, 0),
            CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
            "solid point contents"
        );

        let (mins, maxs) = cm.model_bounds(0).expect("q3dm1 world bounds");
        assert!((mins[0] - -9.000_488).abs() < 0.001, "q3dm1 mins x");
        assert!((mins[1] - -221.0).abs() < 0.001, "q3dm1 mins y");
        assert!((mins[2] - -141.0).abs() < 0.001, "q3dm1 mins z");
        assert!((maxs[0] - 1_353.000_5).abs() < 0.001, "q3dm1 maxs x");
        assert!((maxs[1] - 2501.0).abs() < 0.001, "q3dm1 maxs y");
        assert!((maxs[2] - 961.0).abs() < 0.001, "q3dm1 maxs z");
    }
}
