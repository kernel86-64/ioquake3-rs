//! IBSP v46 renderer world loader, fogs, brush submodels, and PVS/frustum traversal
//! (`tr_bsp.c`, `tr_world.c`).

use std::fmt;

use ioq3_qcommon::q_math::{
    add_point_to_bounds, clear_bounds, dot_product, vector_add, vector_length, vector_scale,
    vector_subtract,
};
use ioq3_qcommon::q_shared::Parser;

use crate::curve::{
    DrawVert, MAX_GRID_SIZE, MAX_PATCH_SIZE, SurfaceGridMesh, grid_insert_column, grid_insert_row,
    subdivide_patch_to_grid,
};
use crate::frustum::{
    CullResult, Orientationr, ViewParms, cull_local_box, cull_local_point_and_radius,
};
use crate::image_proc::RgbaImageData;
use crate::light::{DLight, LightGrid, color_shift_lighting_bytes, dlight_surface_mask};
use crate::shader::{
    CullType, LIGHTMAP_BY_VERTEX, LIGHTMAP_NONE, MipMode, SURF_NODRAW, ShaderRegistry,
};
use crate::types::{EntityLight, MAX_DLIGHTS, MAX_MAP_AREA_BYTES, QHandle, REFENTITYNUM_WORLD};

/// IBSP file magic (`"IBSP"`, little-endian).
pub const BSP_IDENT: u32 = 0x5053_4249;

/// Supported Quake III BSP format version (`BSP_VERSION`).
pub const BSP_VERSION: i32 = 46;

/// Width and height in pixels of each on-disk lightmap (`LIGHTMAP_WIDTH` / `LIGHTMAP_HEIGHT`).
pub const LIGHTMAP_SIZE: usize = 128;

/// Default volumetric lightgrid cell dimensions (`R_LoadEntities`).
pub const DEFAULT_LIGHTGRID_SIZE: [f32; 3] = [64.0, 64.0, 128.0];

const HEADER_LUMPS: usize = 17;
const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;

const LUMP_ENTITIES: usize = 0;
const LUMP_SHADERS: usize = 1;
const LUMP_PLANES: usize = 2;
const LUMP_NODES: usize = 3;
const LUMP_LEAFS: usize = 4;
const LUMP_LEAFSURFACES: usize = 5;
const LUMP_MODELS: usize = 7;
const LUMP_BRUSHES: usize = 8;
const LUMP_BRUSHSIDES: usize = 9;
const LUMP_DRAWVERTS: usize = 10;
const LUMP_DRAWINDEXES: usize = 11;
const LUMP_FOGS: usize = 12;
const LUMP_SURFACES: usize = 13;
const LUMP_LIGHTMAPS: usize = 14;
const LUMP_LIGHTGRID: usize = 15;
const LUMP_VISIBILITY: usize = 16;

const DSHADER_SIZE: usize = 72;
const DPLANE_SIZE: usize = 16;
const DNODE_SIZE: usize = 36;
const DLEAF_SIZE: usize = 48;
const DLEAFSURFACE_SIZE: usize = 4;
const DMODEL_SIZE: usize = 40;
const DBRUSH_SIZE: usize = 12;
const DBRUSHSIDE_SIZE: usize = 8;
const DDRAWVERT_SIZE: usize = 44;
const DDRAWINDEX_SIZE: usize = 4;
const DFOG_SIZE: usize = 72;
const DSURFACE_SIZE: usize = 104;
const LIGHTMAP_DISK_BYTES: usize = LIGHTMAP_SIZE * LIGHTMAP_SIZE * 3;
const VIS_HEADER_SIZE: usize = 8;

const MST_PLANAR: i32 = 1;
const MST_PATCH: i32 = 2;
const MST_TRIANGLE_SOUP: i32 = 3;
const MST_FLARE: i32 = 4;

const MAX_OVERBRIGHT_SHIFT: u8 = 8;
const IDENTITY_AXIS: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

const LUMP_NAMES: [&str; HEADER_LUMPS] = [
    "entities",
    "shaders",
    "planes",
    "nodes",
    "leafs",
    "leafsurfaces",
    "leafbrushes",
    "models",
    "brushes",
    "brushsides",
    "drawverts",
    "drawindexes",
    "fogs",
    "surfaces",
    "lightmaps",
    "lightgrid",
    "visibility",
];

/// Error returned while loading an IBSP v46 renderer world.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorldError {
    /// Input buffer is shorter than the 144-byte IBSP header.
    TruncatedHeader { actual: usize, expected: usize },
    /// Header magic does not equal `"IBSP"`.
    BadMagic { actual: [u8; 4] },
    /// Header BSP version does not equal `46`.
    BadVersion { actual: i32, expected: i32 },
    /// A lump's `[offset, offset + length)` falls outside the input buffer.
    LumpOutOfBounds {
        lump: &'static str,
        offset: i32,
        length: i32,
        file_len: usize,
    },
    /// A lump's byte length is not a multiple of its element record size.
    MisalignedLump {
        lump: &'static str,
        length: usize,
        element_size: usize,
    },
    /// A cross-lump index or range is negative or out of bounds.
    InvalidIndex {
        kind: &'static str,
        index: i32,
        limit: usize,
    },
    /// A surface record has an unknown `surfaceType` discriminant.
    InvalidSurfaceType {
        surface_index: usize,
        surface_type: i32,
    },
    /// A Bezier patch has dimensions outside `1..=MAX_PATCH_SIZE`.
    InvalidPatch {
        surface_index: usize,
        width: i32,
        height: i32,
    },
    /// The visibility lump header or payload is malformed.
    InvalidVisibility { reason: &'static str },
}

impl fmt::Display for WorldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader { actual, expected } => {
                write!(
                    f,
                    "BSP header too short: {actual} bytes (expected at least {expected})"
                )
            }
            Self::BadMagic { actual } => {
                write!(f, "invalid BSP magic {actual:?} (expected b\"IBSP\")")
            }
            Self::BadVersion { actual, expected } => {
                write!(f, "unsupported BSP version {actual} (expected {expected})")
            }
            Self::LumpOutOfBounds {
                lump,
                offset,
                length,
                file_len,
            } => write!(
                f,
                "BSP lump '{lump}' out of bounds (offset={offset}, length={length}, file_len={file_len})"
            ),
            Self::MisalignedLump {
                lump,
                length,
                element_size,
            } => write!(
                f,
                "BSP lump '{lump}' length {length} is not a multiple of {element_size}"
            ),
            Self::InvalidIndex { kind, index, limit } => {
                write!(f, "invalid {kind} index {index} (limit {limit})")
            }
            Self::InvalidSurfaceType {
                surface_index,
                surface_type,
            } => write!(
                f,
                "surface {surface_index} has unknown surfaceType {surface_type}"
            ),
            Self::InvalidPatch {
                surface_index,
                width,
                height,
            } => write!(
                f,
                "patch surface {surface_index} has invalid dimensions {width}x{height}"
            ),
            Self::InvalidVisibility { reason } => write!(f, "invalid visibility lump: {reason}"),
        }
    }
}

impl std::error::Error for WorldError {}

/// BSP splitting plane (`cplane_t` / `dplane_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldPlane {
    pub normal: [f32; 3],
    pub dist: f32,
    pub plane_type: u8,
    pub signbits: u8,
}

/// Internal BSP decision node (`dnode_t` / `mnode_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldNode {
    pub plane_index: usize,
    /// Non-negative entries index `nodes`; negative entries encode leaf `-1 - child`.
    pub children: [i32; 2],
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub parent: Option<usize>,
}

/// BSP leaf node (`dleaf_t` / leaf `mnode_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldLeaf {
    pub cluster: i32,
    pub area: i32,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub first_mark_surface: usize,
    pub num_mark_surfaces: usize,
    pub parent: Option<usize>,
}

/// Fog volume loaded from `LUMP_FOGS` (`fog_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldFog {
    pub original_brush_number: i32,
    pub bounds: [[f32; 3]; 2],
    pub color: [f32; 3],
    pub tc_scale: f32,
    pub surface_plane: Option<([f32; 3], f32)>,
    pub has_surface: bool,
}

/// Inline brush model (`*0..*N`, `bmodel_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BrushModel {
    pub bounds: [[f32; 3]; 2],
    pub first_surface: usize,
    pub num_surfaces: usize,
}

/// Renderable world surface (`msurface_t` + `srf*`).
#[derive(Clone, Debug, PartialEq)]
pub enum WorldSurface {
    /// Planar polygon face (`MST_PLANAR` / `srfSurfaceFace_t`).
    Face {
        shader_handle: QHandle,
        fog_index: usize,
        lightmap_index: i32,
        plane_normal: [f32; 3],
        plane_dist: f32,
        bounds: [[f32; 3]; 2],
        verts: Vec<DrawVert>,
        indices: Vec<u32>,
    },
    /// Arbitrary triangle soup (`MST_TRIANGLE_SOUP` / `srfTriangles_t`).
    Triangles {
        shader_handle: QHandle,
        fog_index: usize,
        lightmap_index: i32,
        bounds: [[f32; 3]; 2],
        verts: Vec<DrawVert>,
        indices: Vec<u32>,
    },
    /// Pre-subdivided Bezier patch grid (`MST_PATCH` / `srfGridMesh_t`).
    Grid {
        shader_handle: QHandle,
        fog_index: usize,
        lightmap_index: i32,
        mesh: SurfaceGridMesh,
    },
    /// Point light flare (`MST_FLARE` / `srfFlare_t`).
    Flare {
        shader_handle: QHandle,
        fog_index: usize,
        origin: [f32; 3],
        normal: [f32; 3],
        color: [f32; 3],
    },
}

impl WorldSurface {
    /// Handle to this surface's resolved shader in [`ShaderRegistry`].
    #[must_use]
    pub const fn shader_handle(&self) -> QHandle {
        match self {
            Self::Face { shader_handle, .. }
            | Self::Triangles { shader_handle, .. }
            | Self::Grid { shader_handle, .. }
            | Self::Flare { shader_handle, .. } => *shader_handle,
        }
    }

    /// Fog volume index (`0` = unfogged, `1..` indexes [`RenderWorld::fogs`]).
    #[must_use]
    pub const fn fog_index(&self) -> usize {
        match self {
            Self::Face { fog_index, .. }
            | Self::Triangles { fog_index, .. }
            | Self::Grid { fog_index, .. }
            | Self::Flare { fog_index, .. } => *fog_index,
        }
    }
}

/// Surface emitted by world or brush-model visibility collection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisibleSurface {
    pub surface_index: usize,
    pub entity_num: usize,
    pub dlight_bits: u32,
}

#[derive(Clone, Debug)]
struct BspShader {
    name: String,
    surface_flags: u32,
}

#[derive(Clone, Copy, Debug)]
struct SurfaceMeta {
    cull_type: CullType,
    skip: bool,
    bounds: [[f32; 3]; 2],
    local_origin: [f32; 3],
    mesh_radius: f32,
}

impl SurfaceMeta {
    const fn new(cull_type: CullType, bounds: [[f32; 3]; 2]) -> Self {
        Self {
            cull_type,
            skip: false,
            bounds,
            local_origin: [0.0; 3],
            mesh_radius: 0.0,
        }
    }

    const fn skipped(cull_type: CullType) -> Self {
        Self {
            cull_type,
            skip: true,
            bounds: [[0.0; 3]; 2],
            local_origin: [0.0; 3],
            mesh_radius: 0.0,
        }
    }
}

/// Loaded Quake III Arena renderer world (`world_t` in `tr_bsp.c` / `tr_world.c`).
#[derive(Clone, Debug)]
pub struct RenderWorld {
    planes: Vec<WorldPlane>,
    nodes: Vec<WorldNode>,
    leafs: Vec<WorldLeaf>,
    mark_surfaces: Vec<usize>,
    surfaces: Vec<WorldSurface>,
    surface_meta: Vec<SurfaceMeta>,
    models: Vec<BrushModel>,
    lightmaps: Vec<RgbaImageData>,
    fogs: Vec<WorldFog>,
    light_grid: Option<LightGrid>,
    light_grid_size: [f32; 3],
    num_clusters: usize,
    cluster_bytes: usize,
    vis_data: Option<Vec<u8>>,
    entity_string: String,
}

impl RenderWorld {
    /// Parse an IBSP v46 map buffer into a [`RenderWorld`] (`RE_LoadWorldMap`).
    ///
    /// # Errors
    ///
    /// Returns [`WorldError`] if the header, magic, version, lump ranges,
    /// lump alignments, or cross-lump indices are invalid.
    pub fn load(
        bsp_bytes: &[u8],
        shaders: &mut ShaderRegistry,
        map_overbright_bits: u8,
    ) -> Result<Self, WorldError> {
        Self::load_with_images(bsp_bytes, shaders, map_overbright_bits, &|_| false)
    }

    /// Parse an IBSP v46 buffer into a [`RenderWorld`], using `image_exists` to
    /// instantiate implicit image-backed shaders when no explicit `.shader` script exists.
    ///
    /// # Errors
    ///
    /// Returns [`WorldError`] if the header, magic, version, lump ranges,
    /// lump alignments, or cross-lump indices are invalid.
    pub fn load_with_images(
        bsp_bytes: &[u8],
        shaders: &mut ShaderRegistry,
        map_overbright_bits: u8,
        image_exists: &dyn Fn(&str) -> bool,
    ) -> Result<Self, WorldError> {
        let lumps = parse_header(bsp_bytes)?;
        let overbright_shift = map_overbright_bits.min(MAX_OVERBRIGHT_SHIFT);

        let bsp_shaders = load_bsp_shaders(lump_slice(bsp_bytes, lumps[LUMP_SHADERS]))?;
        let lightmaps = load_lightmaps(
            lump_slice(bsp_bytes, lumps[LUMP_LIGHTMAPS]),
            overbright_shift,
        )?;
        let planes = load_planes(lump_slice(bsp_bytes, lumps[LUMP_PLANES]))?;
        let fogs = load_fogs(
            lump_slice(bsp_bytes, lumps[LUMP_FOGS]),
            lump_slice(bsp_bytes, lumps[LUMP_BRUSHES]),
            lump_slice(bsp_bytes, lumps[LUMP_BRUSHSIDES]),
            &planes,
            shaders,
        )?;

        let (mut surfaces, mut surface_meta) = load_surfaces(
            lump_slice(bsp_bytes, lumps[LUMP_SURFACES]),
            lump_slice(bsp_bytes, lumps[LUMP_DRAWVERTS]),
            lump_slice(bsp_bytes, lumps[LUMP_DRAWINDEXES]),
            &bsp_shaders,
            fogs.len(),
            overbright_shift,
            shaders,
            image_exists,
        )?;
        stitch_all_patches(&mut surfaces, &mut surface_meta);
        fix_shared_vertex_lod_error(&mut surfaces, &surface_meta);

        let mark_surfaces = load_mark_surfaces(
            lump_slice(bsp_bytes, lumps[LUMP_LEAFSURFACES]),
            surfaces.len(),
        )?;
        let (nodes, leafs, leaf_num_clusters) = load_nodes_and_leafs(
            lump_slice(bsp_bytes, lumps[LUMP_NODES]),
            lump_slice(bsp_bytes, lumps[LUMP_LEAFS]),
            planes.len(),
            mark_surfaces.len(),
        )?;
        let models = load_submodels(lump_slice(bsp_bytes, lumps[LUMP_MODELS]), surfaces.len())?;
        let (vis_num_clusters, cluster_bytes, vis_data) =
            load_visibility(lump_slice(bsp_bytes, lumps[LUMP_VISIBILITY]))?;
        let num_clusters = if vis_data.is_some() {
            vis_num_clusters
        } else {
            leaf_num_clusters
        };

        let (entity_string, light_grid_size) =
            load_entities(lump_slice(bsp_bytes, lumps[LUMP_ENTITIES]), shaders);

        let light_grid = models.first().and_then(|world_model| {
            let lg_lump = lump_slice(bsp_bytes, lumps[LUMP_LIGHTGRID]);
            if overbright_shift == 0 {
                LightGrid::from_lump(
                    lg_lump,
                    world_model.bounds[0],
                    world_model.bounds[1],
                    light_grid_size,
                )
            } else {
                LightGrid::from_lump_with_overbright(
                    lg_lump,
                    world_model.bounds[0],
                    world_model.bounds[1],
                    light_grid_size,
                    overbright_shift,
                )
            }
        });

        Ok(Self {
            planes,
            nodes,
            leafs,
            mark_surfaces,
            surfaces,
            surface_meta,
            models,
            lightmaps,
            fogs,
            light_grid,
            light_grid_size,
            num_clusters,
            cluster_bytes,
            vis_data,
            entity_string,
        })
    }

    /// Locate the BSP leaf index containing `point` (`R_PointInLeaf`).
    #[must_use]
    pub fn point_leaf(&self, point: [f32; 3]) -> usize {
        if self.nodes.is_empty() || self.leafs.is_empty() {
            return 0;
        }

        let mut node_idx = 0_usize;
        for _ in 0..=self.nodes.len() {
            let Some(node) = self.nodes.get(node_idx) else {
                return 0;
            };
            let Some(plane) = self.planes.get(node.plane_index) else {
                return 0;
            };
            let dist = dot_product(&point, &plane.normal) - plane.dist;
            let child = if dist > 0.0 {
                node.children[0]
            } else {
                node.children[1]
            };
            if child < 0 {
                return leaf_index_from_child(child)
                    .filter(|&idx| idx < self.leafs.len())
                    .unwrap_or(0);
            }
            let Some(next) = usize::try_from(child).ok() else {
                return 0;
            };
            node_idx = next;
        }

        0
    }

    /// Return whether cluster `cluster_b` is potentially visible from `cluster_a`
    /// (`R_ClusterPVS` bit test).
    #[must_use]
    pub fn cluster_visible(&self, cluster_a: i32, cluster_b: i32) -> bool {
        let (Ok(a), Ok(b)) = (usize::try_from(cluster_a), usize::try_from(cluster_b)) else {
            return false;
        };
        if a >= self.num_clusters || b >= self.num_clusters {
            return false;
        }
        let Some(vis) = self.vis_data.as_deref() else {
            return true;
        };
        let Some(row_start) = a.checked_mul(self.cluster_bytes) else {
            return false;
        };
        let byte_offset = b >> 3;
        let bit = 1_u8 << (b & 7);
        row_start
            .checked_add(byte_offset)
            .and_then(|idx| vis.get(idx))
            .is_some_and(|&byte| (byte & bit) != 0)
    }

    /// Return whether `p2` lies in the PVS of `p1` (`R_inPVS`).
    #[must_use]
    pub fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        let Some(leaf1) = self.leafs.get(self.point_leaf(p1)) else {
            return false;
        };
        let Some(leaf2) = self.leafs.get(self.point_leaf(p2)) else {
            return false;
        };
        self.cluster_visible(leaf1.cluster, leaf2.cluster)
    }

    /// Sample ambient/directed light and light direction from the world lightgrid
    /// (`R_LightForPoint`).
    #[must_use]
    pub fn light_for_point(&self, point: [f32; 3]) -> Option<EntityLight> {
        let sample = self.light_grid.as_ref()?.light_for_point(point);
        Some(EntityLight {
            ambient: sample.ambient_light,
            directed: sample.directed_light,
            light_dir: sample.light_dir,
        })
    }

    /// Traverse the BSP tree using PVS, `areamask`, frustum culling, and dlight
    /// propagation to collect visible world surfaces (`R_AddWorldSurfaces` +
    /// `R_RecursiveWorldNode`).
    ///
    /// `view.frustum` should be initialized via [`crate::frustum::setup_frustum`]
    /// or [`crate::frustum::setup_projection`] prior to calling this method.
    #[must_use]
    pub fn collect_visible_surfaces(
        &self,
        view: &ViewParms,
        areamask: &[u8; MAX_MAP_AREA_BYTES],
        dlights: &[DLight],
    ) -> Vec<VisibleSurface> {
        if self.leafs.is_empty() || self.surfaces.is_empty() {
            return Vec::new();
        }

        let (visible_nodes, visible_leafs) = self.mark_leaves(view.pvs_origin, areamask);
        let world_view = world_space_view(view);
        let world_dlights: Vec<DLight> = dlights
            .iter()
            .take(MAX_DLIGHTS)
            .map(|dl| DLight {
                transformed: dl.origin,
                ..*dl
            })
            .collect();
        let initial_dlight_bits = full_dlight_mask(world_dlights.len());

        let mut seen_surfaces = vec![false; self.surfaces.len()];
        let mut out = Vec::new();
        let mut stack: Vec<(i32, CullResult, u32)> = Vec::with_capacity(64);
        let root = if self.nodes.is_empty() { -1_i32 } else { 0_i32 };
        stack.push((root, CullResult::Clip, initial_dlight_bits));

        while let Some((entry, parent_cull, dlight_bits)) = stack.pop() {
            if entry >= 0 {
                let Ok(node_idx) = usize::try_from(entry) else {
                    continue;
                };
                if !visible_nodes.get(node_idx).copied().unwrap_or(false) {
                    continue;
                }
                let Some(node) = self.nodes.get(node_idx) else {
                    continue;
                };
                let next_cull = if parent_cull == CullResult::In {
                    CullResult::In
                } else {
                    let cull = cull_local_box(&world_view, [node.mins, node.maxs]);
                    if cull == CullResult::Out {
                        continue;
                    }
                    cull
                };
                let child_dlights =
                    self.split_dlights_by_plane(node.plane_index, dlight_bits, &world_dlights);
                // Push back child first so front child (children[0]) is traversed first.
                stack.push((node.children[1], next_cull, child_dlights[1]));
                stack.push((node.children[0], next_cull, child_dlights[0]));
            } else {
                let Some(leaf_idx) = leaf_index_from_child(entry) else {
                    continue;
                };
                if !visible_leafs.get(leaf_idx).copied().unwrap_or(false) {
                    continue;
                }
                let Some(leaf) = self.leafs.get(leaf_idx) else {
                    continue;
                };
                if parent_cull != CullResult::In
                    && cull_local_box(&world_view, [leaf.mins, leaf.maxs]) == CullResult::Out
                {
                    continue;
                }
                self.collect_leaf_surfaces(
                    leaf,
                    &world_view,
                    view.or.origin,
                    dlight_bits,
                    &world_dlights,
                    &mut seen_surfaces,
                    &mut out,
                );
            }
        }

        out
    }

    /// Collect all surfaces belonging to inline brush submodel `model_index`
    /// (`R_AddBrushModelSurfaces`), computing per-surface dynamic-light masks via
    /// [`dlight_surface_mask`] against `dlights` (whose `transformed` positions
    /// should be in the brush model's local space).
    #[must_use]
    pub fn collect_brush_model_surfaces(
        &self,
        model_index: usize,
        entity_num: usize,
        dlights: &[DLight],
    ) -> Vec<VisibleSurface> {
        let Some(model) = self.models.get(model_index) else {
            return Vec::new();
        };
        let Some(end) = model.first_surface.checked_add(model.num_surfaces) else {
            return Vec::new();
        };
        if end > self.surfaces.len() {
            return Vec::new();
        }

        let bmodel_mask = dlight_surface_mask(dlights, &model.bounds);
        let mut out = Vec::with_capacity(model.num_surfaces);
        for surface_index in model.first_surface..end {
            if self.surface_meta[surface_index].skip {
                continue;
            }
            let dlight_bits = if bmodel_mask == 0 {
                0
            } else {
                self.filter_surface_dlights(surface_index, bmodel_mask, dlights)
            };
            out.push(VisibleSurface {
                surface_index,
                entity_num,
                dlight_bits,
            });
        }
        out
    }

    /// All loaded world and submodel surfaces indexed identically to `LUMP_SURFACES`.
    #[must_use]
    pub fn surfaces(&self) -> &[WorldSurface] {
        &self.surfaces
    }

    /// Inline brush models (`*0` = world, `*1..` = submodels).
    #[must_use]
    pub fn models(&self) -> &[BrushModel] {
        &self.models
    }

    /// Expanded 128x128 RGBA lightmap images from `LUMP_LIGHTMAPS`.
    #[must_use]
    pub fn lightmaps(&self) -> &[RgbaImageData] {
        &self.lightmaps
    }

    /// Fog volumes (`fogs[0]` is the sentinel unfogged entry; `LUMP_FOGS` entries
    /// start at index `1`, matching [`WorldSurface::fog_index`]).
    #[must_use]
    pub fn fogs(&self) -> &[WorldFog] {
        &self.fogs
    }

    /// Volumetric lightgrid loaded from `LUMP_LIGHTGRID`, if present and valid.
    #[must_use]
    pub fn light_grid(&self) -> Option<&LightGrid> {
        self.light_grid.as_ref()
    }

    /// Raw entity text from `LUMP_ENTITIES`.
    #[must_use]
    pub fn entity_string(&self) -> &str {
        &self.entity_string
    }

    /// Axis-aligned bounding box of model `*0` (the world model).
    #[must_use]
    pub fn world_bounds(&self) -> [[f32; 3]; 2] {
        self.models.first().map_or([[0.0; 3]; 2], |m| m.bounds)
    }

    /// BSP splitting planes from `LUMP_PLANES`.
    #[must_use]
    pub fn planes(&self) -> &[WorldPlane] {
        &self.planes
    }

    /// BSP decision nodes from `LUMP_NODES`.
    #[must_use]
    pub fn nodes(&self) -> &[WorldNode] {
        &self.nodes
    }

    /// BSP leaf nodes from `LUMP_LEAFS`.
    #[must_use]
    pub fn leafs(&self) -> &[WorldLeaf] {
        &self.leafs
    }

    /// Leaf-to-surface indirection table from `LUMP_LEAFSURFACES`.
    #[must_use]
    pub fn mark_surfaces(&self) -> &[usize] {
        &self.mark_surfaces
    }

    /// Number of visibility clusters in the map.
    #[must_use]
    pub const fn num_clusters(&self) -> usize {
        self.num_clusters
    }

    /// Number of bytes per cluster row in the PVS bit matrix.
    #[must_use]
    pub const fn cluster_bytes(&self) -> usize {
        self.cluster_bytes
    }

    /// Effective lightgrid cell size (`gridsize` worldspawn key or `[64, 64, 128]`).
    #[must_use]
    pub const fn light_grid_size(&self) -> [f32; 3] {
        self.light_grid_size
    }

    fn mark_leaves(
        &self,
        pvs_origin: [f32; 3],
        areamask: &[u8; MAX_MAP_AREA_BYTES],
    ) -> (Vec<bool>, Vec<bool>) {
        let mut visible_nodes = vec![false; self.nodes.len()];
        let mut visible_leafs = vec![false; self.leafs.len()];

        let view_leaf_idx = self.point_leaf(pvs_origin);
        let view_cluster = self.leafs.get(view_leaf_idx).map_or(-1, |l| l.cluster);

        if view_cluster < 0 {
            visible_nodes.fill(true);
            visible_leafs.fill(true);
            return (visible_nodes, visible_leafs);
        }

        for (leaf_idx, leaf) in self.leafs.iter().enumerate() {
            if !self.cluster_visible(view_cluster, leaf.cluster) {
                continue;
            }
            if is_area_masked(areamask, leaf.area) {
                continue;
            }
            visible_leafs[leaf_idx] = true;
            let mut parent = leaf.parent;
            while let Some(node_idx) = parent {
                if visible_nodes[node_idx] {
                    break;
                }
                visible_nodes[node_idx] = true;
                parent = self.nodes[node_idx].parent;
            }
        }

        (visible_nodes, visible_leafs)
    }

    fn split_dlights_by_plane(
        &self,
        plane_index: usize,
        dlight_bits: u32,
        dlights: &[DLight],
    ) -> [u32; 2] {
        if dlight_bits == 0 {
            return [0, 0];
        }
        let Some(plane) = self.planes.get(plane_index) else {
            return [dlight_bits, dlight_bits];
        };
        let mut out = [0_u32; 2];
        for (idx, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
            let bit = 1_u32 << u32::try_from(idx).unwrap_or(0);
            if (dlight_bits & bit) != 0 {
                let dist = dot_product(&dl.origin, &plane.normal) - plane.dist;
                if dist > -dl.radius {
                    out[0] |= bit;
                }
                if dist < dl.radius {
                    out[1] |= bit;
                }
            }
        }
        out
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal traversal helper threading view, dlights, and deduplication state"
    )]
    fn collect_leaf_surfaces(
        &self,
        leaf: &WorldLeaf,
        world_view: &ViewParms,
        view_origin: [f32; 3],
        dlight_bits: u32,
        world_dlights: &[DLight],
        seen_surfaces: &mut [bool],
        out: &mut Vec<VisibleSurface>,
    ) {
        let Some(end) = leaf.first_mark_surface.checked_add(leaf.num_mark_surfaces) else {
            return;
        };
        let Some(marks) = self.mark_surfaces.get(leaf.first_mark_surface..end) else {
            return;
        };

        for &surface_index in marks {
            let Some(seen) = seen_surfaces.get_mut(surface_index) else {
                continue;
            };
            if *seen {
                continue;
            }
            *seen = true;

            if self.cull_world_surface(surface_index, world_view, view_origin) {
                continue;
            }

            let surf_dlights = if dlight_bits == 0 {
                0
            } else {
                self.filter_surface_dlights(surface_index, dlight_bits, world_dlights)
            };

            out.push(VisibleSurface {
                surface_index,
                entity_num: REFENTITYNUM_WORLD,
                dlight_bits: surf_dlights,
            });
        }
    }

    fn cull_world_surface(
        &self,
        surface_index: usize,
        world_view: &ViewParms,
        view_origin: [f32; 3],
    ) -> bool {
        let Some(meta) = self.surface_meta.get(surface_index) else {
            return true;
        };
        if meta.skip {
            return true;
        }
        let Some(surface) = self.surfaces.get(surface_index) else {
            return true;
        };

        match surface {
            WorldSurface::Face {
                plane_normal,
                plane_dist,
                ..
            } => {
                if meta.cull_type == CullType::TwoSided {
                    return false;
                }
                let d = dot_product(&view_origin, plane_normal);
                match meta.cull_type {
                    CullType::FrontSided => d < *plane_dist - 8.0,
                    CullType::BackSided => d > *plane_dist + 8.0,
                    CullType::TwoSided => false,
                }
            }
            WorldSurface::Triangles { bounds, .. } => {
                cull_local_box(world_view, *bounds) == CullResult::Out
            }
            WorldSurface::Grid { .. } => {
                match cull_local_point_and_radius(world_view, meta.local_origin, meta.mesh_radius) {
                    CullResult::Out => true,
                    CullResult::Clip => cull_local_box(world_view, meta.bounds) == CullResult::Out,
                    CullResult::In => false,
                }
            }
            WorldSurface::Flare { .. } => false,
        }
    }

    fn filter_surface_dlights(
        &self,
        surface_index: usize,
        mut dlight_bits: u32,
        dlights: &[DLight],
    ) -> u32 {
        let Some(surface) = self.surfaces.get(surface_index) else {
            return 0;
        };
        let Some(meta) = self.surface_meta.get(surface_index) else {
            return 0;
        };

        match surface {
            WorldSurface::Face {
                plane_normal,
                plane_dist,
                bounds,
                ..
            } => {
                dlight_bits &= dlight_surface_mask(dlights, bounds);
                for (idx, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
                    let bit = 1_u32 << u32::try_from(idx).unwrap_or(0);
                    if (dlight_bits & bit) == 0 {
                        continue;
                    }
                    let dist = dot_product(&dl.transformed, plane_normal) - *plane_dist;
                    if dist < -dl.radius || dist > dl.radius {
                        dlight_bits &= !bit;
                    }
                }
                dlight_bits
            }
            WorldSurface::Triangles { bounds, .. } => {
                dlight_bits & dlight_surface_mask(dlights, bounds)
            }
            WorldSurface::Grid { .. } => dlight_bits & dlight_surface_mask(dlights, &meta.bounds),
            WorldSurface::Flare { .. } => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct LumpDir {
    offset: usize,
    len: usize,
}

fn lump_slice(data: &[u8], lump: LumpDir) -> &[u8] {
    data.get(lump.offset..lump.offset + lump.len).unwrap_or(&[])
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

fn read_vec3(data: &[u8], offset: usize) -> Option<[f32; 3]> {
    Some([
        read_f32(data, offset)?,
        read_f32(data, offset + 4)?,
        read_f32(data, offset + 8)?,
    ])
}

fn read_c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Convert any `i32` to the exact IEEE-754 `f32` value without `as` casts.
fn i32_to_f32(value: i32) -> f32 {
    let hi = i16::try_from(value >> 16).unwrap_or(0);
    let lo = u16::try_from(value & 0xffff).unwrap_or(0);
    f32::from(hi) * 65536.0 + f32::from(lo)
}

fn leaf_index_from_child(child: i32) -> Option<usize> {
    if child >= 0 {
        return None;
    }
    usize::try_from(-1_i64 - i64::from(child)).ok()
}

fn is_area_masked(areamask: &[u8; MAX_MAP_AREA_BYTES], area: i32) -> bool {
    let Ok(area_idx) = usize::try_from(area) else {
        return false;
    };
    let byte_idx = area_idx >> 3;
    let bit = 1_u8 << (area_idx & 7);
    areamask
        .get(byte_idx)
        .is_some_and(|&mask_byte| (mask_byte & bit) != 0)
}

fn full_dlight_mask(count: usize) -> u32 {
    let clamped = count.min(MAX_DLIGHTS);
    if clamped == 32 {
        u32::MAX
    } else {
        (1_u32 << u32::try_from(clamped).unwrap_or(0)) - 1
    }
}

fn world_space_view(view: &ViewParms) -> ViewParms {
    let mut world_view = *view;
    world_view.or = Orientationr {
        origin: [0.0; 3],
        axis: IDENTITY_AXIS,
        view_origin: view.or.origin,
        model_matrix: view.world.model_matrix,
    };
    world_view
}

fn plane_type_for_normal(normal: [f32; 3]) -> u8 {
    let one_bits = 1.0_f32.to_bits();
    if normal[0].to_bits() == one_bits {
        0
    } else if normal[1].to_bits() == one_bits {
        1
    } else if normal[2].to_bits() == one_bits {
        2
    } else {
        3
    }
}

fn signbits_for_normal(normal: [f32; 3]) -> u8 {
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

fn parse_header(bsp_bytes: &[u8]) -> Result<[LumpDir; HEADER_LUMPS], WorldError> {
    if bsp_bytes.len() < HEADER_SIZE {
        return Err(WorldError::TruncatedHeader {
            actual: bsp_bytes.len(),
            expected: HEADER_SIZE,
        });
    }

    let magic = bytes_at::<4>(bsp_bytes, 0).ok_or(WorldError::TruncatedHeader {
        actual: bsp_bytes.len(),
        expected: HEADER_SIZE,
    })?;
    if u32::from_le_bytes(magic) != BSP_IDENT {
        return Err(WorldError::BadMagic { actual: magic });
    }

    let version = read_i32(bsp_bytes, 4).ok_or(WorldError::TruncatedHeader {
        actual: bsp_bytes.len(),
        expected: HEADER_SIZE,
    })?;
    if version != BSP_VERSION {
        return Err(WorldError::BadVersion {
            actual: version,
            expected: BSP_VERSION,
        });
    }

    let mut lumps = [LumpDir::default(); HEADER_LUMPS];
    for (idx, slot) in lumps.iter_mut().enumerate() {
        let entry_offset = 8 + idx * 8;
        let raw_ofs = read_i32(bsp_bytes, entry_offset).ok_or(WorldError::TruncatedHeader {
            actual: bsp_bytes.len(),
            expected: HEADER_SIZE,
        })?;
        let raw_len = read_i32(bsp_bytes, entry_offset + 4).ok_or(WorldError::TruncatedHeader {
            actual: bsp_bytes.len(),
            expected: HEADER_SIZE,
        })?;

        let (Ok(offset), Ok(len)) = (usize::try_from(raw_ofs), usize::try_from(raw_len)) else {
            return Err(WorldError::LumpOutOfBounds {
                lump: LUMP_NAMES[idx],
                offset: raw_ofs,
                length: raw_len,
                file_len: bsp_bytes.len(),
            });
        };

        let Some(end) = offset.checked_add(len) else {
            return Err(WorldError::LumpOutOfBounds {
                lump: LUMP_NAMES[idx],
                offset: raw_ofs,
                length: raw_len,
                file_len: bsp_bytes.len(),
            });
        };

        if end > bsp_bytes.len() {
            return Err(WorldError::LumpOutOfBounds {
                lump: LUMP_NAMES[idx],
                offset: raw_ofs,
                length: raw_len,
                file_len: bsp_bytes.len(),
            });
        }

        *slot = LumpDir { offset, len };
    }

    Ok(lumps)
}

fn check_aligned(lump: &'static str, len: usize, element_size: usize) -> Result<usize, WorldError> {
    if !len.is_multiple_of(element_size) {
        return Err(WorldError::MisalignedLump {
            lump,
            length: len,
            element_size,
        });
    }
    Ok(len / element_size)
}

fn load_bsp_shaders(lump: &[u8]) -> Result<Vec<BspShader>, WorldError> {
    let count = check_aligned("shaders", lump.len(), DSHADER_SIZE)?;
    let mut out = Vec::with_capacity(count);
    for chunk in lump.as_chunks::<DSHADER_SIZE>().0 {
        let name = read_c_string(&chunk[..64]);
        let surface_flags = read_u32(chunk, 64).unwrap_or(0);
        out.push(BspShader {
            name,
            surface_flags,
        });
    }
    Ok(out)
}

fn load_lightmaps(lump: &[u8], overbright_shift: u8) -> Result<Vec<RgbaImageData>, WorldError> {
    if lump.is_empty() {
        return Ok(Vec::new());
    }
    let count = check_aligned("lightmaps", lump.len(), LIGHTMAP_DISK_BYTES)?;
    let width_u32 = u32::try_from(LIGHTMAP_SIZE).unwrap_or(128);
    let mut out = Vec::with_capacity(count);

    for page in lump.as_chunks::<LIGHTMAP_DISK_BYTES>().0 {
        let mut rgba = Vec::with_capacity(LIGHTMAP_SIZE * LIGHTMAP_SIZE * 4);
        for rgb in page.as_chunks::<3>().0 {
            let shifted = color_shift_lighting_bytes(*rgb, overbright_shift);
            rgba.extend_from_slice(&[shifted[0], shifted[1], shifted[2], 255]);
        }
        out.push(RgbaImageData {
            width: width_u32,
            height: width_u32,
            rgba,
        });
    }

    Ok(out)
}

fn load_planes(lump: &[u8]) -> Result<Vec<WorldPlane>, WorldError> {
    let count = check_aligned("planes", lump.len(), DPLANE_SIZE)?;
    let mut out = Vec::with_capacity(count);
    for chunk in lump.as_chunks::<DPLANE_SIZE>().0 {
        let normal = read_vec3(chunk, 0).unwrap_or([0.0; 3]);
        let dist = read_f32(chunk, 12).unwrap_or(0.0);
        out.push(WorldPlane {
            normal,
            dist,
            plane_type: plane_type_for_normal(normal),
            signbits: signbits_for_normal(normal),
        });
    }
    Ok(out)
}

struct FogBrushContext<'a> {
    brushes_lump: &'a [u8],
    brushes_count: usize,
    sides_lump: &'a [u8],
    sides_count: usize,
    planes: &'a [WorldPlane],
}

impl FogBrushContext<'_> {
    fn side_plane(&self, side_index: usize) -> Result<WorldPlane, WorldError> {
        let side_ofs = side_index * DBRUSHSIDE_SIZE;
        let plane_num = read_i32(self.sides_lump, side_ofs).ok_or(WorldError::InvalidIndex {
            kind: "fog brush side",
            index: i32::try_from(side_index).unwrap_or(i32::MAX),
            limit: self.sides_count,
        })?;
        let Ok(plane_idx) = usize::try_from(plane_num) else {
            return Err(WorldError::InvalidIndex {
                kind: "fog plane",
                index: plane_num,
                limit: self.planes.len(),
            });
        };
        self.planes
            .get(plane_idx)
            .copied()
            .ok_or(WorldError::InvalidIndex {
                kind: "fog plane",
                index: plane_num,
                limit: self.planes.len(),
            })
    }

    fn parse_fog_entry(
        &self,
        chunk: &[u8; DFOG_SIZE],
        shaders: &mut ShaderRegistry,
    ) -> Result<WorldFog, WorldError> {
        let shader_name = read_c_string(&chunk[..64]);
        let brush_num = read_i32(chunk, 64).unwrap_or(-1);
        let visible_side = read_i32(chunk, 68).unwrap_or(-1);

        let Ok(brush_idx) = usize::try_from(brush_num) else {
            return Err(WorldError::InvalidIndex {
                kind: "fog brush",
                index: brush_num,
                limit: self.brushes_count,
            });
        };
        if brush_idx >= self.brushes_count {
            return Err(WorldError::InvalidIndex {
                kind: "fog brush",
                index: brush_num,
                limit: self.brushes_count,
            });
        }

        let first_side_i32 = read_i32(self.brushes_lump, brush_idx * DBRUSH_SIZE).unwrap_or(-1);
        let Ok(first_side) = usize::try_from(first_side_i32) else {
            return Err(WorldError::InvalidIndex {
                kind: "fog brush side",
                index: first_side_i32,
                limit: self.sides_count,
            });
        };
        if first_side
            .checked_add(6)
            .is_none_or(|end| end > self.sides_count)
        {
            return Err(WorldError::InvalidIndex {
                kind: "fog brush side",
                index: first_side_i32,
                limit: self.sides_count,
            });
        }

        // Axial brush sides always come first: -X, +X, -Y, +Y, -Z, +Z.
        let bounds = [
            [
                -self.side_plane(first_side)?.dist,
                -self.side_plane(first_side + 2)?.dist,
                -self.side_plane(first_side + 4)?.dist,
            ],
            [
                self.side_plane(first_side + 1)?.dist,
                self.side_plane(first_side + 3)?.dist,
                self.side_plane(first_side + 5)?.dist,
            ],
        ];

        let shader_idx = shaders.find_shader(&shader_name, LIGHTMAP_NONE, MipMode::MipMap);
        let fog_parms = shaders.get(shader_idx).fog_parms;
        let depth = if fog_parms.depth_for_opaque < 1.0 {
            1.0
        } else {
            fog_parms.depth_for_opaque
        };
        let tc_scale = 1.0 / (depth * 8.0);

        let surface_plane = self.parse_fog_surface_plane(first_side, visible_side)?;
        let has_surface = surface_plane.is_some();

        Ok(WorldFog {
            original_brush_number: brush_num,
            bounds,
            color: fog_parms.color,
            tc_scale,
            surface_plane,
            has_surface,
        })
    }

    fn parse_fog_surface_plane(
        &self,
        first_side: usize,
        visible_side: i32,
    ) -> Result<Option<([f32; 3], f32)>, WorldError> {
        if visible_side == -1 {
            return Ok(None);
        }
        let Ok(vis_side_usize) = usize::try_from(visible_side) else {
            return Err(WorldError::InvalidIndex {
                kind: "fog visible side",
                index: visible_side,
                limit: self.sides_count,
            });
        };
        let Some(side_idx) = first_side.checked_add(vis_side_usize) else {
            return Err(WorldError::InvalidIndex {
                kind: "fog visible side",
                index: visible_side,
                limit: self.sides_count,
            });
        };
        if side_idx >= self.sides_count {
            return Err(WorldError::InvalidIndex {
                kind: "fog visible side",
                index: visible_side,
                limit: self.sides_count,
            });
        }
        let plane = self.side_plane(side_idx)?;
        Ok(Some((
            [-plane.normal[0], -plane.normal[1], -plane.normal[2]],
            -plane.dist,
        )))
    }
}

fn load_fogs(
    fogs_lump: &[u8],
    brushes_lump: &[u8],
    sides_lump: &[u8],
    planes: &[WorldPlane],
    shaders: &mut ShaderRegistry,
) -> Result<Vec<WorldFog>, WorldError> {
    let count = check_aligned("fogs", fogs_lump.len(), DFOG_SIZE)?;
    let mut out = Vec::with_capacity(count + 1);
    // Index 0 is the unfogged sentinel matching `s_worldData.fogs[0]` in `tr_bsp.c`.
    out.push(WorldFog::default());
    if count == 0 {
        return Ok(out);
    }

    let ctx = FogBrushContext {
        brushes_lump,
        brushes_count: check_aligned("brushes", brushes_lump.len(), DBRUSH_SIZE)?,
        sides_lump,
        sides_count: check_aligned("brushsides", sides_lump.len(), DBRUSHSIDE_SIZE)?,
        planes,
    };

    for chunk in fogs_lump.as_chunks::<DFOG_SIZE>().0 {
        out.push(ctx.parse_fog_entry(chunk, shaders)?);
    }

    Ok(out)
}

#[derive(Clone, Copy, Debug)]
struct RawSurface {
    shader_num: i32,
    fog_num: i32,
    surface_type: i32,
    first_vert: i32,
    num_verts: i32,
    first_index: i32,
    num_indexes: i32,
    lightmap_num: i32,
    lightmap_origin: [f32; 3],
    lightmap_vecs: [[f32; 3]; 3],
    patch_width: i32,
    patch_height: i32,
}

fn parse_raw_surface(chunk: &[u8]) -> RawSurface {
    RawSurface {
        shader_num: read_i32(chunk, 0).unwrap_or(0),
        fog_num: read_i32(chunk, 4).unwrap_or(-1),
        surface_type: read_i32(chunk, 8).unwrap_or(0),
        first_vert: read_i32(chunk, 12).unwrap_or(0),
        num_verts: read_i32(chunk, 16).unwrap_or(0),
        first_index: read_i32(chunk, 20).unwrap_or(0),
        num_indexes: read_i32(chunk, 24).unwrap_or(0),
        lightmap_num: read_i32(chunk, 28).unwrap_or(LIGHTMAP_NONE),
        lightmap_origin: read_vec3(chunk, 48).unwrap_or([0.0; 3]),
        lightmap_vecs: [
            read_vec3(chunk, 60).unwrap_or([0.0; 3]),
            read_vec3(chunk, 72).unwrap_or([0.0; 3]),
            read_vec3(chunk, 84).unwrap_or([0.0; 3]),
        ],
        patch_width: read_i32(chunk, 96).unwrap_or(0),
        patch_height: read_i32(chunk, 100).unwrap_or(0),
    }
}

fn read_draw_vert(chunk: &[u8], overbright_shift: u8) -> DrawVert {
    let xyz = read_vec3(chunk, 0).unwrap_or([0.0; 3]);
    let st = [
        read_f32(chunk, 12).unwrap_or(0.0),
        read_f32(chunk, 16).unwrap_or(0.0),
    ];
    let lightmap = [
        read_f32(chunk, 20).unwrap_or(0.0),
        read_f32(chunk, 24).unwrap_or(0.0),
    ];
    let normal = read_vec3(chunk, 28).unwrap_or([0.0; 3]);
    let raw_color = bytes_at::<4>(chunk, 40).unwrap_or([255, 255, 255, 255]);
    let shifted =
        color_shift_lighting_bytes([raw_color[0], raw_color[1], raw_color[2]], overbright_shift);
    DrawVert {
        xyz,
        st,
        lightmap,
        normal,
        color: [shifted[0], shifted[1], shifted[2], raw_color[3]],
    }
}

fn read_verts_range(
    verts_lump: &[u8],
    total_verts: usize,
    first_vert: i32,
    num_verts: i32,
    overbright_shift: u8,
) -> Result<Vec<DrawVert>, WorldError> {
    let Ok(first) = usize::try_from(first_vert) else {
        return Err(WorldError::InvalidIndex {
            kind: "drawvert",
            index: first_vert,
            limit: total_verts,
        });
    };
    let Ok(count) = usize::try_from(num_verts) else {
        return Err(WorldError::InvalidIndex {
            kind: "drawvert count",
            index: num_verts,
            limit: total_verts,
        });
    };
    let Some(end) = first.checked_add(count) else {
        return Err(WorldError::InvalidIndex {
            kind: "drawvert range",
            index: first_vert,
            limit: total_verts,
        });
    };
    if end > total_verts {
        return Err(WorldError::InvalidIndex {
            kind: "drawvert range",
            index: i32::try_from(end).unwrap_or(i32::MAX),
            limit: total_verts,
        });
    }

    let mut out = Vec::with_capacity(count);
    let byte_start = first * DDRAWVERT_SIZE;
    let byte_end = end * DDRAWVERT_SIZE;
    for chunk in verts_lump[byte_start..byte_end]
        .as_chunks::<DDRAWVERT_SIZE>()
        .0
    {
        out.push(read_draw_vert(chunk, overbright_shift));
    }
    Ok(out)
}

fn read_indices_range(
    indexes_lump: &[u8],
    total_indexes: usize,
    first_index: i32,
    num_indexes: i32,
    num_verts: usize,
) -> Result<Vec<u32>, WorldError> {
    let Ok(first) = usize::try_from(first_index) else {
        return Err(WorldError::InvalidIndex {
            kind: "drawindex",
            index: first_index,
            limit: total_indexes,
        });
    };
    let Ok(count) = usize::try_from(num_indexes) else {
        return Err(WorldError::InvalidIndex {
            kind: "drawindex count",
            index: num_indexes,
            limit: total_indexes,
        });
    };
    let Some(end) = first.checked_add(count) else {
        return Err(WorldError::InvalidIndex {
            kind: "drawindex range",
            index: first_index,
            limit: total_indexes,
        });
    };
    if end > total_indexes {
        return Err(WorldError::InvalidIndex {
            kind: "drawindex range",
            index: i32::try_from(end).unwrap_or(i32::MAX),
            limit: total_indexes,
        });
    }

    let mut out = Vec::with_capacity(count);
    let byte_start = first * DDRAWINDEX_SIZE;
    let byte_end = end * DDRAWINDEX_SIZE;
    for chunk in indexes_lump[byte_start..byte_end]
        .as_chunks::<DDRAWINDEX_SIZE>()
        .0
    {
        let idx = read_i32(chunk, 0).unwrap_or(-1);
        let (Ok(idx_usize), Ok(idx_u32)) = (usize::try_from(idx), u32::try_from(idx)) else {
            return Err(WorldError::InvalidIndex {
                kind: "surface vertex index",
                index: idx,
                limit: num_verts,
            });
        };
        if idx_usize >= num_verts {
            return Err(WorldError::InvalidIndex {
                kind: "surface vertex index",
                index: idx,
                limit: num_verts,
            });
        }
        out.push(idx_u32);
    }
    Ok(out)
}

fn bounds_from_verts(verts: &[DrawVert]) -> [[f32; 3]; 2] {
    if verts.is_empty() {
        return [[0.0; 3]; 2];
    }
    let (mut mins, mut maxs) = clear_bounds();
    for vert in verts {
        add_point_to_bounds(&vert.xyz, &mut mins, &mut maxs);
    }
    [mins, maxs]
}

fn grid_cull_meta(cull_type: CullType, mesh: &SurfaceGridMesh) -> SurfaceMeta {
    let bounds = bounds_from_verts(&mesh.verts);
    let local_origin = vector_scale(&vector_add(&bounds[0], &bounds[1]), 0.5);
    let mesh_radius = vector_length(&vector_subtract(&bounds[0], &local_origin));
    SurfaceMeta {
        cull_type,
        skip: false,
        bounds,
        local_origin,
        mesh_radius,
    }
}

fn resolve_shader(
    bsp_shaders: &[BspShader],
    shader_num: i32,
    lightmap_num: i32,
    shaders: &mut ShaderRegistry,
    image_exists: &dyn Fn(&str) -> bool,
) -> Result<(QHandle, CullType, u32), WorldError> {
    let Ok(idx) = usize::try_from(shader_num) else {
        return Err(WorldError::InvalidIndex {
            kind: "shader",
            index: shader_num,
            limit: bsp_shaders.len(),
        });
    };
    let bsp_shader = bsp_shaders.get(idx).ok_or(WorldError::InvalidIndex {
        kind: "shader",
        index: shader_num,
        limit: bsp_shaders.len(),
    })?;
    let shader_idx = shaders.find_shader_with_images(
        &bsp_shader.name,
        lightmap_num,
        MipMode::MipMap,
        image_exists,
    );
    let cull_type = shaders.get(shader_idx).cull_type;
    let handle_raw = i32::try_from(shader_idx).map_err(|_err| WorldError::InvalidIndex {
        kind: "shader handle",
        index: i32::MAX,
        limit: usize::try_from(i32::MAX).unwrap_or(0),
    })?;
    Ok((
        QHandle::new(handle_raw),
        cull_type,
        bsp_shader.surface_flags,
    ))
}

fn resolve_fog_index(fog_num: i32, fog_table_len: usize) -> usize {
    if fog_num < 0 {
        return 0;
    }
    let Some(fog_index) = usize::try_from(fog_num)
        .ok()
        .and_then(|raw_idx| raw_idx.checked_add(1))
    else {
        return 0;
    };
    if fog_index >= fog_table_len {
        return 0;
    }
    fog_index
}

struct SurfaceLoadCtx<'a> {
    verts_lump: &'a [u8],
    total_verts: usize,
    indexes_lump: &'a [u8],
    total_indexes: usize,
    bsp_shaders: &'a [BspShader],
    fog_table_len: usize,
    overbright_shift: u8,
    image_exists: &'a dyn Fn(&str) -> bool,
}

impl SurfaceLoadCtx<'_> {
    fn parse_face(
        &self,
        ds: &RawSurface,
        fog_index: usize,
        shaders: &mut ShaderRegistry,
    ) -> Result<(WorldSurface, SurfaceMeta), WorldError> {
        let (shader_handle, cull_type, _) = resolve_shader(
            self.bsp_shaders,
            ds.shader_num,
            ds.lightmap_num,
            shaders,
            self.image_exists,
        )?;
        let verts = read_verts_range(
            self.verts_lump,
            self.total_verts,
            ds.first_vert,
            ds.num_verts,
            self.overbright_shift,
        )?;
        let indices = read_indices_range(
            self.indexes_lump,
            self.total_indexes,
            ds.first_index,
            ds.num_indexes,
            verts.len(),
        )?;
        let bounds = bounds_from_verts(&verts);
        let plane_normal = ds.lightmap_vecs[2];
        let plane_dist = verts
            .first()
            .map_or(0.0, |v| dot_product(&v.xyz, &plane_normal));
        Ok((
            WorldSurface::Face {
                shader_handle,
                fog_index,
                lightmap_index: ds.lightmap_num,
                plane_normal,
                plane_dist,
                bounds,
                verts,
                indices,
            },
            SurfaceMeta::new(cull_type, bounds),
        ))
    }

    fn parse_patch(
        &self,
        surface_index: usize,
        ds: &RawSurface,
        fog_index: usize,
        shaders: &mut ShaderRegistry,
    ) -> Result<(WorldSurface, SurfaceMeta), WorldError> {
        let (shader_handle, cull_type, surface_flags) = resolve_shader(
            self.bsp_shaders,
            ds.shader_num,
            ds.lightmap_num,
            shaders,
            self.image_exists,
        )?;
        if (surface_flags & SURF_NODRAW) != 0 {
            return Ok((
                WorldSurface::Grid {
                    shader_handle,
                    fog_index,
                    lightmap_index: ds.lightmap_num,
                    mesh: SurfaceGridMesh::default(),
                },
                SurfaceMeta::skipped(cull_type),
            ));
        }

        let (Ok(width), Ok(height)) = (
            usize::try_from(ds.patch_width),
            usize::try_from(ds.patch_height),
        ) else {
            return Err(WorldError::InvalidPatch {
                surface_index,
                width: ds.patch_width,
                height: ds.patch_height,
            });
        };
        if width == 0 || height == 0 || width > MAX_PATCH_SIZE || height > MAX_PATCH_SIZE {
            return Err(WorldError::InvalidPatch {
                surface_index,
                width: ds.patch_width,
                height: ds.patch_height,
            });
        }

        let num_points = i32::try_from(width * height).unwrap_or(i32::MAX);
        let points = read_verts_range(
            self.verts_lump,
            self.total_verts,
            ds.first_vert,
            num_points,
            self.overbright_shift,
        )?;
        let mut mesh = subdivide_patch_to_grid(width, height, &points);
        let meta = grid_cull_meta(cull_type, &mesh);

        // Copy LOD group origin/radius from `ds->lightmapVecs[0..2]` (`ParseMesh`).
        let lod_mins = ds.lightmap_vecs[0];
        let lod_maxs = ds.lightmap_vecs[1];
        let lod_origin = vector_scale(&vector_add(&lod_mins, &lod_maxs), 0.5);
        let lod_radius = vector_length(&vector_subtract(&lod_mins, &lod_origin));
        mesh.lod_origin = lod_origin;
        mesh.lod_radius = lod_radius;

        Ok((
            WorldSurface::Grid {
                shader_handle,
                fog_index,
                lightmap_index: ds.lightmap_num,
                mesh,
            },
            meta,
        ))
    }

    fn parse_trisurf(
        &self,
        ds: &RawSurface,
        fog_index: usize,
        shaders: &mut ShaderRegistry,
    ) -> Result<(WorldSurface, SurfaceMeta), WorldError> {
        let (shader_handle, cull_type, _) = resolve_shader(
            self.bsp_shaders,
            ds.shader_num,
            LIGHTMAP_BY_VERTEX,
            shaders,
            self.image_exists,
        )?;
        let verts = read_verts_range(
            self.verts_lump,
            self.total_verts,
            ds.first_vert,
            ds.num_verts,
            self.overbright_shift,
        )?;
        let indices = read_indices_range(
            self.indexes_lump,
            self.total_indexes,
            ds.first_index,
            ds.num_indexes,
            verts.len(),
        )?;
        let bounds = bounds_from_verts(&verts);
        Ok((
            WorldSurface::Triangles {
                shader_handle,
                fog_index,
                lightmap_index: LIGHTMAP_BY_VERTEX,
                bounds,
                verts,
                indices,
            },
            SurfaceMeta::new(cull_type, bounds),
        ))
    }

    fn parse_flare(
        &self,
        ds: &RawSurface,
        fog_index: usize,
        shaders: &mut ShaderRegistry,
    ) -> Result<(WorldSurface, SurfaceMeta), WorldError> {
        let (shader_handle, cull_type, _) = resolve_shader(
            self.bsp_shaders,
            ds.shader_num,
            LIGHTMAP_BY_VERTEX,
            shaders,
            self.image_exists,
        )?;
        Ok((
            WorldSurface::Flare {
                shader_handle,
                fog_index,
                origin: ds.lightmap_origin,
                normal: ds.lightmap_vecs[2],
                color: ds.lightmap_vecs[0],
            },
            SurfaceMeta::new(cull_type, [[0.0; 3]; 2]),
        ))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "surface lump loader threads borrowed BSP lump slices, shader registry, and image lookup callback"
)]
fn load_surfaces(
    surfs_lump: &[u8],
    verts_lump: &[u8],
    indexes_lump: &[u8],
    bsp_shaders: &[BspShader],
    fog_table_len: usize,
    overbright_shift: u8,
    shaders: &mut ShaderRegistry,
    image_exists: &dyn Fn(&str) -> bool,
) -> Result<(Vec<WorldSurface>, Vec<SurfaceMeta>), WorldError> {
    let count = check_aligned("surfaces", surfs_lump.len(), DSURFACE_SIZE)?;
    let ctx = SurfaceLoadCtx {
        verts_lump,
        total_verts: check_aligned("drawverts", verts_lump.len(), DDRAWVERT_SIZE)?,
        indexes_lump,
        total_indexes: check_aligned("drawindexes", indexes_lump.len(), DDRAWINDEX_SIZE)?,
        bsp_shaders,
        fog_table_len,
        overbright_shift,
        image_exists,
    };

    let mut surfaces = Vec::with_capacity(count);
    let mut metas = Vec::with_capacity(count);

    for (surface_index, chunk) in surfs_lump.as_chunks::<DSURFACE_SIZE>().0.iter().enumerate() {
        let ds = parse_raw_surface(chunk);
        let fog_index = resolve_fog_index(ds.fog_num, ctx.fog_table_len);
        let (surf, meta) = match ds.surface_type {
            MST_PLANAR => ctx.parse_face(&ds, fog_index, shaders)?,
            MST_PATCH => ctx.parse_patch(surface_index, &ds, fog_index, shaders)?,
            MST_TRIANGLE_SOUP => ctx.parse_trisurf(&ds, fog_index, shaders)?,
            MST_FLARE => ctx.parse_flare(&ds, fog_index, shaders)?,
            other => {
                return Err(WorldError::InvalidSurfaceType {
                    surface_index,
                    surface_type: other,
                });
            }
        };
        surfaces.push(surf);
        metas.push(meta);
    }

    Ok((surfaces, metas))
}

#[derive(Clone, Copy)]
enum GridEdge {
    Top,
    Bottom,
    Left,
    Right,
}

impl GridEdge {
    const ALL: [Self; 4] = [Self::Top, Self::Bottom, Self::Left, Self::Right];

    const fn len(self, grid: &SurfaceGridMesh) -> usize {
        match self {
            Self::Top | Self::Bottom => grid.width,
            Self::Left | Self::Right => grid.height,
        }
    }

    fn xyz(self, grid: &SurfaceGridMesh, idx: usize) -> [f32; 3] {
        let vert_idx = match self {
            Self::Top => idx,
            Self::Bottom => (grid.height - 1) * grid.width + idx,
            Self::Left => grid.width * idx,
            Self::Right => grid.width * idx + (grid.width - 1),
        };
        grid.verts[vert_idx].xyz
    }

    fn lod_error(self, grid: &SurfaceGridMesh, idx: usize) -> f32 {
        match self {
            Self::Top | Self::Bottom => grid.width_lod_error[idx],
            Self::Left | Self::Right => grid.height_lod_error[idx],
        }
    }

    fn set_lod_error(self, grid: &mut SurfaceGridMesh, idx: usize, err: f32) {
        match self {
            Self::Top | Self::Bottom => grid.width_lod_error[idx] = err,
            Self::Left | Self::Right => grid.height_lod_error[idx] = err,
        }
    }

    fn has_merged_points(self, grid: &SurfaceGridMesh) -> bool {
        let n = self.len(grid);
        if n <= 2 {
            return false;
        }
        for i in 1..(n - 1) {
            let p1 = self.xyz(grid, i);
            for j in (i + 1)..(n - 1) {
                let p2 = self.xyz(grid, j);
                if coords_close(p1, p2, 0.1) {
                    return true;
                }
            }
        }
        false
    }
}

fn coords_close(a: [f32; 3], b: [f32; 3], tol: f32) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

fn coords_distinct(a: [f32; 3], b: [f32; 3], min_sep: f32) -> bool {
    (a[0] - b[0]).abs() >= min_sep
        || (a[1] - b[1]).abs() >= min_sep
        || (a[2] - b[2]).abs() >= min_sep
}

#[expect(
    clippy::float_cmp,
    reason = "matches C exact LOD group origin/radius comparison in tr_bsp.c"
)]
fn same_lod_group(a: &SurfaceGridMesh, b: &SurfaceGridMesh) -> bool {
    a.lod_radius == b.lod_radius
        && a.lod_origin[0] == b.lod_origin[0]
        && a.lod_origin[1] == b.lod_origin[1]
        && a.lod_origin[2] == b.lod_origin[2]
}

enum StitchAction {
    InsertColumn {
        column: usize,
        row: usize,
        point: [f32; 3],
        lod_error: f32,
    },
    InsertRow {
        row: usize,
        column: usize,
        point: [f32; 3],
        lod_error: f32,
    },
}

fn match_triple_on_grid2(
    grid2: &SurfaceGridMesh,
    p_start: [f32; 3],
    p_mid: [f32; 3],
    p_end: [f32; 3],
    lod_error: f32,
) -> Option<StitchAction> {
    if grid2.width < MAX_GRID_SIZE && grid2.width >= 2 {
        for (edge, row) in [(GridEdge::Top, 0), (GridEdge::Bottom, grid2.height - 1)] {
            for l in 0..(grid2.width - 1) {
                let q0 = edge.xyz(grid2, l);
                let q1 = edge.xyz(grid2, l + 1);
                if coords_close(p_start, q0, 0.1)
                    && coords_close(p_end, q1, 0.1)
                    && coords_distinct(q0, q1, 0.01)
                {
                    return Some(StitchAction::InsertColumn {
                        column: l + 1,
                        row,
                        point: p_mid,
                        lod_error,
                    });
                }
            }
        }
    }

    if grid2.height < MAX_GRID_SIZE && grid2.height >= 2 {
        for (edge, column) in [(GridEdge::Left, 0), (GridEdge::Right, grid2.width - 1)] {
            for l in 0..(grid2.height - 1) {
                let q0 = edge.xyz(grid2, l);
                let q1 = edge.xyz(grid2, l + 1);
                if coords_close(p_start, q0, 0.1)
                    && coords_close(p_end, q1, 0.1)
                    && coords_distinct(q0, q1, 0.01)
                {
                    return Some(StitchAction::InsertRow {
                        row: l + 1,
                        column,
                        point: p_mid,
                        lod_error,
                    });
                }
            }
        }
    }

    None
}

fn find_stitch_action(grid1: &SurfaceGridMesh, grid2: &SurfaceGridMesh) -> Option<StitchAction> {
    // Forward passes along width and height edges of `grid1`.
    for edge in GridEdge::ALL {
        let n = edge.len(grid1);
        if n < 3 || edge.has_merged_points(grid1) {
            continue;
        }
        let mut k = 0;
        while k + 2 < n {
            if let Some(action) = match_triple_on_grid2(
                grid2,
                edge.xyz(grid1, k),
                edge.xyz(grid1, k + 1),
                edge.xyz(grid1, k + 2),
                edge.lod_error(grid1, k + 1),
            ) {
                return Some(action);
            }
            k += 2;
        }
    }

    // Reverse passes along width and height edges of `grid1` (using midpoint `k - 1`).
    for edge in GridEdge::ALL {
        let n = edge.len(grid1);
        if n < 3 || edge.has_merged_points(grid1) {
            continue;
        }
        let mut k = n - 1;
        while k > 1 {
            if let Some(action) = match_triple_on_grid2(
                grid2,
                edge.xyz(grid1, k),
                edge.xyz(grid1, k - 1),
                edge.xyz(grid1, k - 2),
                edge.lod_error(grid1, k - 1),
            ) {
                return Some(action);
            }
            k -= 2;
        }
    }

    None
}

fn grid_ref(surfaces: &[WorldSurface], idx: usize) -> Option<&SurfaceGridMesh> {
    match surfaces.get(idx)? {
        WorldSurface::Grid { mesh, .. } if mesh.width >= 2 && mesh.height >= 2 => Some(mesh),
        _ => None,
    }
}

fn stitch_all_patches(surfaces: &mut [WorldSurface], metas: &mut [SurfaceMeta]) {
    let grid_indices: Vec<usize> = surfaces
        .iter()
        .enumerate()
        .filter_map(|(idx, surf)| match surf {
            WorldSurface::Grid { mesh, .. }
                if !metas[idx].skip && mesh.width >= 2 && mesh.height >= 2 =>
            {
                Some(idx)
            }
            _ => None,
        })
        .collect();

    if grid_indices.is_empty() {
        return;
    }

    let mut stitched_flags = vec![false; grid_indices.len()];
    let mut dirty = vec![false; grid_indices.len()];

    loop {
        let mut any_processed = false;
        for pos1 in 0..grid_indices.len() {
            if stitched_flags[pos1] {
                continue;
            }
            stitched_flags[pos1] = true;
            any_processed = true;
            let idx1 = grid_indices[pos1];

            for pos2 in 0..grid_indices.len() {
                let idx2 = grid_indices[pos2];
                loop {
                    let action = {
                        let (Some(g1), Some(g2)) =
                            (grid_ref(surfaces, idx1), grid_ref(surfaces, idx2))
                        else {
                            break;
                        };
                        if !same_lod_group(g1, g2) {
                            break;
                        }
                        find_stitch_action(g1, g2)
                    };
                    let Some(action) = action else {
                        break;
                    };
                    let updated = match surfaces.get(idx2) {
                        Some(WorldSurface::Grid { mesh, .. }) => match action {
                            StitchAction::InsertColumn {
                                column,
                                row,
                                point,
                                lod_error,
                            } => grid_insert_column(mesh, column, row, point, lod_error),
                            StitchAction::InsertRow {
                                row,
                                column,
                                point,
                                lod_error,
                            } => grid_insert_row(mesh, row, column, point, lod_error),
                        },
                        _ => None,
                    };
                    let Some(new_mesh) = updated else {
                        break;
                    };
                    if let Some(WorldSurface::Grid { mesh, .. }) = surfaces.get_mut(idx2) {
                        *mesh = new_mesh;
                    }
                    stitched_flags[pos2] = false;
                    dirty[pos2] = true;
                }
            }
        }
        if !any_processed {
            break;
        }
    }

    for (pos, &was_stitched) in dirty.iter().enumerate() {
        if was_stitched {
            let surf_idx = grid_indices[pos];
            if let Some(WorldSurface::Grid { mesh, .. }) = surfaces.get(surf_idx) {
                let cull_type = metas[surf_idx].cull_type;
                metas[surf_idx] = grid_cull_meta(cull_type, mesh);
            }
        }
    }
}

fn collect_lod_error_sync(
    grid1: &SurfaceGridMesh,
    grid2: &SurfaceGridMesh,
) -> Vec<(GridEdge, usize, f32)> {
    let mut updates = Vec::new();
    for edge1 in GridEdge::ALL {
        let len1 = edge1.len(grid1);
        if len1 <= 2 || edge1.has_merged_points(grid1) {
            continue;
        }
        for k in 1..(len1 - 1) {
            let p1 = edge1.xyz(grid1, k);
            let err1 = edge1.lod_error(grid1, k);
            for edge2 in GridEdge::ALL {
                let len2 = edge2.len(grid2);
                if len2 <= 2 || edge2.has_merged_points(grid2) {
                    continue;
                }
                for l in 1..(len2 - 1) {
                    if coords_close(p1, edge2.xyz(grid2, l), 0.1) {
                        updates.push((edge2, l, err1));
                    }
                }
            }
        }
    }
    updates
}

fn fix_shared_vertex_lod_error(surfaces: &mut [WorldSurface], metas: &[SurfaceMeta]) {
    let grid_indices: Vec<usize> = surfaces
        .iter()
        .enumerate()
        .filter_map(|(idx, surf)| match surf {
            WorldSurface::Grid { mesh, .. }
                if !metas[idx].skip && mesh.width >= 2 && mesh.height >= 2 =>
            {
                Some(idx)
            }
            _ => None,
        })
        .collect();

    if grid_indices.len() < 2 {
        return;
    }

    let mut fixed = vec![false; grid_indices.len()];
    let mut stack = Vec::new();

    for start_pos in 0..grid_indices.len() {
        if fixed[start_pos] {
            continue;
        }
        fixed[start_pos] = true;
        stack.push((start_pos + 1, start_pos));

        while let Some((scan_from, src_pos)) = stack.pop() {
            let src_idx = grid_indices[src_pos];
            for dst_pos in scan_from..grid_indices.len() {
                if fixed[dst_pos] {
                    continue;
                }
                let dst_idx = grid_indices[dst_pos];
                let updates = {
                    let (Some(g1), Some(g2)) =
                        (grid_ref(surfaces, src_idx), grid_ref(surfaces, dst_idx))
                    else {
                        continue;
                    };
                    if !same_lod_group(g1, g2) {
                        continue;
                    }
                    collect_lod_error_sync(g1, g2)
                };
                if !updates.is_empty() {
                    if let Some(WorldSurface::Grid { mesh, .. }) = surfaces.get_mut(dst_idx) {
                        for (edge, idx, err) in updates {
                            edge.set_lod_error(mesh, idx, err);
                        }
                    }
                    fixed[dst_pos] = true;
                    stack.push((scan_from, dst_pos));
                }
            }
        }
    }
}

fn load_mark_surfaces(lump: &[u8], num_surfaces: usize) -> Result<Vec<usize>, WorldError> {
    let count = check_aligned("leafsurfaces", lump.len(), DLEAFSURFACE_SIZE)?;
    let mut out = Vec::with_capacity(count);
    for chunk in lump.as_chunks::<DLEAFSURFACE_SIZE>().0 {
        let raw = read_i32(chunk, 0).unwrap_or(-1);
        let Ok(idx) = usize::try_from(raw) else {
            return Err(WorldError::InvalidIndex {
                kind: "leafsurface",
                index: raw,
                limit: num_surfaces,
            });
        };
        if idx >= num_surfaces {
            return Err(WorldError::InvalidIndex {
                kind: "leafsurface",
                index: raw,
                limit: num_surfaces,
            });
        }
        out.push(idx);
    }
    Ok(out)
}

fn load_nodes(
    nodes_lump: &[u8],
    num_planes: usize,
    num_leafs: usize,
) -> Result<Vec<WorldNode>, WorldError> {
    let num_nodes = check_aligned("nodes", nodes_lump.len(), DNODE_SIZE)?;
    let mut nodes = Vec::with_capacity(num_nodes);
    for chunk in nodes_lump.as_chunks::<DNODE_SIZE>().0 {
        let plane_num = read_i32(chunk, 0).unwrap_or(-1);
        let Ok(plane_index) = usize::try_from(plane_num) else {
            return Err(WorldError::InvalidIndex {
                kind: "node plane",
                index: plane_num,
                limit: num_planes,
            });
        };
        if plane_index >= num_planes {
            return Err(WorldError::InvalidIndex {
                kind: "node plane",
                index: plane_num,
                limit: num_planes,
            });
        }

        let children = [
            read_i32(chunk, 4).unwrap_or(-1),
            read_i32(chunk, 8).unwrap_or(-1),
        ];
        for child in children {
            if child >= 0 {
                let Ok(child_idx) = usize::try_from(child) else {
                    return Err(WorldError::InvalidIndex {
                        kind: "child node",
                        index: child,
                        limit: num_nodes,
                    });
                };
                if child_idx >= num_nodes {
                    return Err(WorldError::InvalidIndex {
                        kind: "child node",
                        index: child,
                        limit: num_nodes,
                    });
                }
            } else {
                let Some(leaf_idx) = leaf_index_from_child(child) else {
                    return Err(WorldError::InvalidIndex {
                        kind: "child leaf",
                        index: child,
                        limit: num_leafs,
                    });
                };
                if leaf_idx >= num_leafs {
                    return Err(WorldError::InvalidIndex {
                        kind: "child leaf",
                        index: child,
                        limit: num_leafs,
                    });
                }
            }
        }

        let mins = [
            i32_to_f32(read_i32(chunk, 12).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 16).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 20).unwrap_or(0)),
        ];
        let maxs = [
            i32_to_f32(read_i32(chunk, 24).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 28).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 32).unwrap_or(0)),
        ];

        nodes.push(WorldNode {
            plane_index,
            children,
            mins,
            maxs,
            parent: None,
        });
    }
    Ok(nodes)
}

fn load_leafs(
    leafs_lump: &[u8],
    total_mark_surfaces: usize,
) -> Result<(Vec<WorldLeaf>, usize), WorldError> {
    let num_leafs = check_aligned("leafs", leafs_lump.len(), DLEAF_SIZE)?;
    let mut leafs = Vec::with_capacity(num_leafs);
    let mut num_clusters = 0_usize;
    for chunk in leafs_lump.as_chunks::<DLEAF_SIZE>().0 {
        let cluster = read_i32(chunk, 0).unwrap_or(-1);
        let area = read_i32(chunk, 4).unwrap_or(-1);
        let mins = [
            i32_to_f32(read_i32(chunk, 8).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 12).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 16).unwrap_or(0)),
        ];
        let maxs = [
            i32_to_f32(read_i32(chunk, 20).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 24).unwrap_or(0)),
            i32_to_f32(read_i32(chunk, 28).unwrap_or(0)),
        ];
        let first_raw = read_i32(chunk, 32).unwrap_or(0);
        let num_raw = read_i32(chunk, 36).unwrap_or(0);

        let Ok(first_mark_surface) = usize::try_from(first_raw) else {
            return Err(WorldError::InvalidIndex {
                kind: "leaf first_mark_surface",
                index: first_raw,
                limit: total_mark_surfaces,
            });
        };
        let Ok(num_mark_surfaces) = usize::try_from(num_raw) else {
            return Err(WorldError::InvalidIndex {
                kind: "leaf num_mark_surfaces",
                index: num_raw,
                limit: total_mark_surfaces,
            });
        };
        if first_mark_surface
            .checked_add(num_mark_surfaces)
            .is_none_or(|end| end > total_mark_surfaces)
        {
            return Err(WorldError::InvalidIndex {
                kind: "leaf marksurface range",
                index: first_raw,
                limit: total_mark_surfaces,
            });
        }

        if let Ok(cluster_usize) = usize::try_from(cluster) {
            num_clusters = num_clusters.max(cluster_usize.saturating_add(1));
        }

        leafs.push(WorldLeaf {
            cluster,
            area,
            mins,
            maxs,
            first_mark_surface,
            num_mark_surfaces,
            parent: None,
        });
    }
    Ok((leafs, num_clusters))
}

fn assign_parent_links(nodes: &mut [WorldNode], leafs: &mut [WorldLeaf]) {
    if nodes.is_empty() {
        return;
    }
    let mut visited = vec![false; nodes.len()];
    let mut stack = vec![0_usize];
    visited[0] = true;
    while let Some(node_idx) = stack.pop() {
        let children = nodes[node_idx].children;
        for child in children {
            if child >= 0 {
                if let Ok(child_idx) = usize::try_from(child)
                    && child_idx < nodes.len()
                    && !visited[child_idx]
                {
                    visited[child_idx] = true;
                    nodes[child_idx].parent = Some(node_idx);
                    stack.push(child_idx);
                }
            } else if let Some(leaf_idx) = leaf_index_from_child(child)
                && leaf_idx < leafs.len()
            {
                leafs[leaf_idx].parent = Some(node_idx);
            }
        }
    }
}

fn load_nodes_and_leafs(
    nodes_lump: &[u8],
    leafs_lump: &[u8],
    num_planes: usize,
    total_mark_surfaces: usize,
) -> Result<(Vec<WorldNode>, Vec<WorldLeaf>, usize), WorldError> {
    let (mut leafs, num_clusters) = load_leafs(leafs_lump, total_mark_surfaces)?;
    let mut nodes = load_nodes(nodes_lump, num_planes, leafs.len())?;
    assign_parent_links(&mut nodes, &mut leafs);
    Ok((nodes, leafs, num_clusters))
}

fn load_submodels(lump: &[u8], num_surfaces: usize) -> Result<Vec<BrushModel>, WorldError> {
    let count = check_aligned("models", lump.len(), DMODEL_SIZE)?;
    let mut out = Vec::with_capacity(count);
    for chunk in lump.as_chunks::<DMODEL_SIZE>().0 {
        let mins = read_vec3(chunk, 0).unwrap_or([0.0; 3]);
        let maxs = read_vec3(chunk, 12).unwrap_or([0.0; 3]);
        let first_raw = read_i32(chunk, 24).unwrap_or(0);
        let num_raw = read_i32(chunk, 28).unwrap_or(0);

        let Ok(first_surface) = usize::try_from(first_raw) else {
            return Err(WorldError::InvalidIndex {
                kind: "submodel first_surface",
                index: first_raw,
                limit: num_surfaces,
            });
        };
        let Ok(num_surfaces_model) = usize::try_from(num_raw) else {
            return Err(WorldError::InvalidIndex {
                kind: "submodel num_surfaces",
                index: num_raw,
                limit: num_surfaces,
            });
        };
        if first_surface
            .checked_add(num_surfaces_model)
            .is_none_or(|end| end > num_surfaces)
        {
            return Err(WorldError::InvalidIndex {
                kind: "submodel surface range",
                index: first_raw,
                limit: num_surfaces,
            });
        }

        out.push(BrushModel {
            bounds: [mins, maxs],
            first_surface,
            num_surfaces: num_surfaces_model,
        });
    }
    Ok(out)
}

fn load_visibility(lump: &[u8]) -> Result<(usize, usize, Option<Vec<u8>>), WorldError> {
    if lump.is_empty() {
        return Ok((0, 0, None));
    }
    if lump.len() < VIS_HEADER_SIZE {
        return Err(WorldError::InvalidVisibility {
            reason: "lump shorter than 8-byte header",
        });
    }
    let raw_clusters = read_i32(lump, 0).unwrap_or(-1);
    let raw_bytes = read_i32(lump, 4).unwrap_or(-1);
    let (Ok(num_clusters), Ok(cluster_bytes)) =
        (usize::try_from(raw_clusters), usize::try_from(raw_bytes))
    else {
        return Err(WorldError::InvalidVisibility {
            reason: "negative cluster count or row width",
        });
    };
    let payload_len = lump.len() - VIS_HEADER_SIZE;
    let Some(required) = num_clusters.checked_mul(cluster_bytes) else {
        return Err(WorldError::InvalidVisibility {
            reason: "visibility table size overflow",
        });
    };
    if required > payload_len {
        return Err(WorldError::InvalidVisibility {
            reason: "visibility payload truncated",
        });
    }
    Ok((
        num_clusters,
        cluster_bytes,
        Some(lump[VIS_HEADER_SIZE..].to_vec()),
    ))
}

fn load_entities(lump: &[u8], shaders: &mut ShaderRegistry) -> (String, [f32; 3]) {
    let entity_string = read_c_string(lump);
    let mut grid_size = DEFAULT_LIGHTGRID_SIZE;

    let mut parser = Parser::new();
    parser.begin_parse_session(b"entities");
    let mut cursor = Some(entity_string.as_bytes());

    let opening = parser.parse(&mut cursor);
    if opening.as_slice() != b"{" {
        return (entity_string, grid_size);
    }

    loop {
        let key_bytes = parser.parse(&mut cursor);
        if key_bytes.is_empty() || key_bytes.as_slice() == b"}" {
            break;
        }
        let val_bytes = parser.parse(&mut cursor);
        if val_bytes.is_empty() || val_bytes.as_slice() == b"}" {
            break;
        }

        let key = String::from_utf8_lossy(&key_bytes);
        let val = String::from_utf8_lossy(&val_bytes);

        if key.starts_with("vertexremapshader") {
            if !val.contains(';') {
                break;
            }
            continue;
        }

        if key.starts_with("remapshader") {
            let Some((old_name, new_name)) = val.split_once(';') else {
                break;
            };
            shaders.remap_shader(old_name, new_name, Some(0.0));
            continue;
        }

        if key.eq_ignore_ascii_case("gridsize") {
            let mut parts = val.split_whitespace();
            for slot in &mut grid_size {
                if let Some(tok) = parts.next()
                    && let Ok(parsed) = tok.parse::<f32>()
                    && parsed.is_finite()
                {
                    *slot = parsed;
                }
            }
        }
    }

    (entity_string, grid_size)
}

#[cfg(test)]
mod tests {
    use super::{i32_to_f32, plane_type_for_normal, signbits_for_normal};

    #[test]
    fn i32_to_f32_matches_exact_ieee754() {
        let cases: [(i32, f32); 15] = [
            (i32::MIN, -2_147_483_648.0),
            (-16_777_217, -16_777_216.0),
            (-16_777_216, -16_777_216.0),
            (-131_072, -131_072.0),
            (-65_536, -65_536.0),
            (-32_769, -32_769.0),
            (-32_768, -32_768.0),
            (-1, -1.0),
            (0, 0.0),
            (1, 1.0),
            (32_767, 32_767.0),
            (65_536, 65_536.0),
            (131_072, 131_072.0),
            (16_777_216, 16_777_216.0),
            (i32::MAX, 2_147_483_648.0),
        ];
        for (input, expected) in cases {
            assert_eq!(
                i32_to_f32(input).to_bits(),
                expected.to_bits(),
                "mismatch for i32 {input}"
            );
        }
    }

    #[test]
    fn plane_classification_and_signbits() {
        assert_eq!(plane_type_for_normal([1.0, 0.0, 0.0]), 0, "X plane");
        assert_eq!(plane_type_for_normal([0.0, 1.0, 0.0]), 1, "Y plane");
        assert_eq!(plane_type_for_normal([0.0, 0.0, 1.0]), 2, "Z plane");
        assert_eq!(
            plane_type_for_normal([-1.0, 0.0, 0.0]),
            3,
            "-X is non-axial"
        );
        assert_eq!(
            signbits_for_normal([-1.0, 0.5, -0.25]),
            0b101,
            "negative X and Z"
        );
    }
}
