//! Standalone Quake III Arena BSP PVS cluster culling, recursive world node/leaf
//! frustum culling, dynamic-light brush marking, and entity `LightGrid` lighting
//! (`code/renderergl1/tr_world.c`, `code/renderergl1/tr_light.c`).

use ioq3_qcommon::q_math::{
    CPlane, add_point_to_bounds, bounds_intersect_sphere, box_on_plane_side, clear_bounds,
    dot_product, vector_add, vector_length, vector_ma, vector_normalize, vector_scale,
    vector_subtract,
};

use crate::frustum::{CullResult, FrustumPlane, Orientationr, ViewParms, setup_frustum};
use crate::light::{
    DEFAULT_AMBIENT_SCALE, DEFAULT_DIRECTED_SCALE, DLIGHT_AT_RADIUS, DLIGHT_MINIMUM_RADIUS, DLight,
};
use crate::types::MAX_DLIGHTS;
use crate::world::{RenderWorld, WorldLeaf, WorldSurface};

/// Default identity light scale (`tr.identityLight` with `overbrightBits == 0`).
const IDENTITY_LIGHT: f32 = 1.0;

/// Maximum ambient light channel value (`tr.identityLightByte`).
const IDENTITY_LIGHT_BYTE: f32 = 255.0;

/// Fallback ambient/directed light intensity when a map lacks a `LightGrid`
/// (`R_SetupEntityLighting` in `tr_light.c`).
const FALLBACK_LIGHT_LEVEL: f32 = 150.0;

/// Minimum ambient light added to every entity (`RF_MINLIGHT` unconditional add in `tr_light.c`).
const MINLIGHT_ADD: f32 = 32.0;

/// Default world-space sun direction used when a map lacks a `LightGrid`.
const DEFAULT_SUN_DIRECTION: [f32; 3] = [0.0, 0.0, 1.0];

/// Initial 4-plane bitmask passed to `R_RecursiveWorldNode` (`0b1111 == 15`).
const ALL_FRUSTUM_PLANES_MASK: u8 = 0b1111;

/// Non-axial plane type tag (`PLANE_NON_AXIAL`) used by `R_SetupFrustum`.
const PLANE_NON_AXIAL: u8 = 3;

/// Four-plane view frustum matching Quake III Arena's `viewParms_t::frustum[4]`
/// (`R_SetupFrustum` in `tr_main.c`).
///
/// Each plane normal points inward into the visible view pyramid (`dot(p, normal) >= dist`
/// is inside the frustum).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frustum {
    /// The four side clipping planes (left, right, bottom, top).
    pub planes: [FrustumPlane; 4],
}

impl Frustum {
    /// Construct a [`Frustum`] directly from four inward-facing clipping planes.
    #[must_use]
    pub const fn from_planes(planes: [FrustumPlane; 4]) -> Self {
        Self { planes }
    }

    /// Extract the four clipping planes from an initialized [`ViewParms`].
    #[must_use]
    pub const fn from_view_parms(view: &ViewParms) -> Self {
        Self {
            planes: view.frustum,
        }
    }

    /// Build a [`Frustum`] from a camera origin, orthonormal axis (`[forward, left, up]`),
    /// and horizontal/vertical field-of-view angles in degrees (`R_SetupFrustum`).
    #[must_use]
    pub fn from_camera(origin: [f32; 3], axis: [[f32; 3]; 3], fov_x: f32, fov_y: f32) -> Self {
        let mut view = ViewParms {
            or: Orientationr {
                origin,
                axis,
                view_origin: origin,
                model_matrix: [0.0; 16],
            },
            fov_x,
            fov_y,
            ..ViewParms::default()
        };
        setup_frustum(&mut view);
        Self {
            planes: view.frustum,
        }
    }

    /// Test an axis-aligned bounding box against all four frustum planes (`BoxOnPlaneSide`).
    #[must_use]
    pub fn cull_aabb(&self, mins: [f32; 3], maxs: [f32; 3]) -> CullResult {
        self.cull_aabb_with_mask(mins, maxs, ALL_FRUSTUM_PLANES_MASK)
            .0
    }

    /// Test an axis-aligned bounding box against the subset of frustum planes enabled in
    /// `plane_bits`, returning both the [`CullResult`] and the updated `plane_bits` mask
    /// with any completely-inside planes cleared (`R_RecursiveWorldNode` early-out).
    #[must_use]
    pub fn cull_aabb_with_mask(
        &self,
        mins: [f32; 3],
        maxs: [f32; 3],
        mut plane_bits: u8,
    ) -> (CullResult, u8) {
        for (plane_idx, plane) in self.planes.iter().enumerate() {
            let bit = 1_u8 << u8::try_from(plane_idx).unwrap_or(0);
            if (plane_bits & bit) == 0 {
                continue;
            }
            let cplane = frustum_to_cplane(plane);
            let side = box_on_plane_side(&mins, &maxs, &cplane);
            if side == 2 {
                return (CullResult::Out, plane_bits);
            }
            if side == 1 {
                plane_bits &= !bit;
            }
        }
        if plane_bits == 0 {
            (CullResult::In, 0)
        } else {
            (CullResult::Clip, plane_bits)
        }
    }

    /// Test a world-space sphere against all four frustum planes (`R_CullPointAndRadius`).
    #[must_use]
    pub fn cull_sphere(&self, center: [f32; 3], radius: f32) -> CullResult {
        let mut might_be_clipped = false;
        for plane in &self.planes {
            let dist = dot_product(&center, &plane.normal) - plane.dist;
            let scaled_radius = radius * vector_length(&plane.normal);
            if dist < -scaled_radius {
                return CullResult::Out;
            }
            if dist <= scaled_radius {
                might_be_clipped = true;
            }
        }
        if might_be_clipped {
            CullResult::Clip
        } else {
            CullResult::In
        }
    }

    /// Test a local-space bounding box placed at `(origin, axis)` against all four frustum
    /// planes (`R_CullLocalBox`).
    #[must_use]
    pub fn cull_oriented_box(
        &self,
        bounds: [[f32; 3]; 2],
        origin: [f32; 3],
        axis: [[f32; 3]; 3],
    ) -> CullResult {
        let corners = transform_box_corners(bounds, origin, axis);
        let mut any_back = false;

        for plane in &self.planes {
            let mut front = false;
            let mut back = false;
            for corner in &corners {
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
}

impl From<[FrustumPlane; 4]> for Frustum {
    fn from(planes: [FrustumPlane; 4]) -> Self {
        Self::from_planes(planes)
    }
}

impl From<&ViewParms> for Frustum {
    fn from(view: &ViewParms) -> Self {
        Self::from_view_parms(view)
    }
}

/// Culling mode applied during BSP world visibility traversal (`r_novis` / `r_nocull`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum VisCullMode {
    /// Apply both PVS cluster / area-portal marking and frustum plane culling (normal Q3 mode).
    #[default]
    UsePvsAndFrustum,
    /// Skip PVS cluster culling (`r_novis 1`) while still applying frustum plane culling.
    FrustumOnly,
    /// Skip both PVS cluster culling and frustum culling (`r_novis 1; r_nocull 1`).
    NoCull,
}

/// Reusable BSP world visibility query descriptor (`R_AddWorldSurfaces`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisQuery<'a> {
    /// World-space view / PVS origin (`tr.viewParms.pvsOrigin`).
    pub view_origin: [f32; 3],
    /// View frustum planes tested during BSP traversal.
    pub frustum: &'a Frustum,
    /// Optional portal-blocking area mask (`refdef_t::areamask`), where a set bit marks
    /// the corresponding area as blocked (not visible).
    pub areamask: Option<&'a [u8]>,
    /// Active dynamic lights in world space (at most [`MAX_DLIGHTS`] are tracked in bitmasks).
    pub dlights: &'a [DLight],
    /// Visibility culling strategy (`UsePvsAndFrustum`, `FrustumOnly`, or `NoCull`).
    pub mode: VisCullMode,
}

impl<'a> VisQuery<'a> {
    /// Construct a default visibility query using [`VisCullMode::UsePvsAndFrustum`] with
    /// no area mask and no dynamic lights.
    #[must_use]
    pub const fn new(view_origin: [f32; 3], frustum: &'a Frustum) -> Self {
        Self {
            view_origin,
            frustum,
            areamask: None,
            dlights: &[],
            mode: VisCullMode::UsePvsAndFrustum,
        }
    }

    /// Attach a portal-blocking `areamask` slice to the query.
    #[must_use]
    pub const fn with_areamask(mut self, areamask: &'a [u8]) -> Self {
        self.areamask = Some(areamask);
        self
    }

    /// Attach active world-space dynamic lights to the query.
    #[must_use]
    pub const fn with_dlights(mut self, dlights: &'a [DLight]) -> Self {
        self.dlights = dlights;
        self
    }

    /// Select the [`VisCullMode`] used during BSP traversal.
    #[must_use]
    pub const fn with_mode(mut self, mode: VisCullMode) -> Self {
        self.mode = mode;
        self
    }

    /// Execute this visibility query against `world`.
    #[must_use]
    pub fn collect(&self, world: &RenderWorld) -> VisibleWorldResult {
        collect_visible_world(
            world,
            self.view_origin,
            self.frustum,
            self.areamask,
            self.dlights,
            self.mode,
        )
    }
}

/// Output of a BSP world visibility traversal (`R_MarkLeaves` + `R_RecursiveWorldNode`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VisibleWorldResult {
    /// BSP leaf index containing `view_origin` (`R_PointInLeaf`).
    pub view_leaf: usize,
    /// Visibility cluster of `view_leaf` (`-1` if outside the world / in a solid leaf).
    pub view_cluster: i32,
    /// Indices of BSP leaves that survived PVS, area-portal, and frustum culling.
    pub visible_leaves: Vec<usize>,
    /// Deduplicated indices into [`RenderWorld::surfaces`] for visible world surfaces.
    pub visible_surfaces: Vec<usize>,
    /// Parallel dynamic-light bitmasks (one `u32` per entry in `visible_surfaces`).
    pub surface_dlight_bits: Vec<u32>,
    /// Number of BSP decision nodes and leaves entered during traversal.
    pub nodes_visited: usize,
    /// Number of BSP decision nodes and leaves rejected by PVS, area mask, or frustum culling.
    pub nodes_culled: usize,
}

/// Visibility and dynamic-light marking result for an inline brush submodel
/// (`R_AddBrushModelSurfaces` / `R_DlightBmodel`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BrushModelVis {
    /// Index into [`RenderWorld::models`] (`*0` = world, `*1..` = inline brush submodels).
    pub model_index: usize,
    /// Whether the transformed brush model survived frustum culling.
    pub visible: bool,
    /// Surface indices belonging to this submodel (empty when culled).
    pub surface_indices: Vec<usize>,
    /// 32-bit bitmask of dynamic lights whose spheres intersect the brush model's bounds.
    pub dlight_bits: u32,
}

/// Computed entity or world-point lighting from the BSP `LightGrid` and dynamic lights
/// (`R_SetupEntityLighting` / `R_LightForPoint` in `tr_light.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityLightingResult {
    /// Ambient RGB light contribution (clamped to `[0, 255]` in [`setup_entity_lighting`]).
    pub ambient_light: [f32; 3],
    /// Directed RGB light contribution (from `LightGrid` plus dynamic lights).
    pub directed_light: [f32; 3],
    /// Normalized incoming light direction (entity-local space in [`setup_entity_lighting`],
    /// world space in [`light_for_point`]).
    pub light_dir: [f32; 3],
    /// World-space sample position used for `LightGrid` lookup and dlight falloff.
    pub lighting_origin: [f32; 3],
}

/// Perform Quake III Arena's `R_MarkLeaves` + `R_RecursiveWorldNode` BSP traversal with
/// frustum `plane_bits` early-out, PVS cluster bit checks, portal `areamask` culling, and
/// per-surface dynamic-light bitmask propagation.
#[must_use]
pub fn collect_visible_world(
    world: &RenderWorld,
    view_origin: [f32; 3],
    frustum: &Frustum,
    areamask: Option<&[u8]>,
    dlights: &[DLight],
    mode: VisCullMode,
) -> VisibleWorldResult {
    let leafs = world.leafs();
    if leafs.is_empty() {
        return VisibleWorldResult {
            view_leaf: 0,
            view_cluster: -1,
            ..VisibleWorldResult::default()
        };
    }

    let view_leaf = world.point_leaf(view_origin);
    let view_cluster = leafs.get(view_leaf).map_or(-1, |leaf| leaf.cluster);
    let (visible_nodes, visible_leafs) = mark_leaves(world, view_cluster, areamask, mode);

    let active_dlights = &dlights[..dlights.len().min(MAX_DLIGHTS)];
    let initial_dlight_bits = initial_dlight_mask(active_dlights);
    let initial_plane_bits = match mode {
        VisCullMode::NoCull => 0,
        VisCullMode::UsePvsAndFrustum | VisCullMode::FrustumOnly => ALL_FRUSTUM_PLANES_MASK,
    };

    let ctx = TraversalContext {
        world,
        frustum,
        active_dlights,
        mode,
    };
    let mut state = TraversalState::new(world.surfaces().len());

    let root_entry = if world.nodes().is_empty() {
        -1_i32
    } else {
        0_i32
    };
    let mut stack: Vec<(i32, u8, u32)> = Vec::with_capacity(64);
    stack.push((root_entry, initial_plane_bits, initial_dlight_bits));

    while let Some((entry, mut plane_bits, dlight_bits)) = stack.pop() {
        if entry >= 0 {
            let Ok(node_idx) = usize::try_from(entry) else {
                continue;
            };
            if !visible_nodes.get(node_idx).copied().unwrap_or(false) {
                state.nodes_culled += 1;
                continue;
            }
            let Some(node) = world.nodes().get(node_idx) else {
                continue;
            };
            state.nodes_visited += 1;

            if plane_bits != 0 {
                let (cull, next_bits) =
                    frustum.cull_aabb_with_mask(node.mins, node.maxs, plane_bits);
                if cull == CullResult::Out {
                    state.nodes_culled += 1;
                    continue;
                }
                plane_bits = next_bits;
            }

            let [front_dlights, back_dlights] =
                split_dlights_by_plane(world, node.plane_index, dlight_bits, active_dlights);
            // Push back child first so front child (`children[0]`) pops first, matching
            // `R_RecursiveWorldNode`.
            stack.push((node.children[1], plane_bits, back_dlights));
            stack.push((node.children[0], plane_bits, front_dlights));
        } else {
            let Some(leaf_idx) = leaf_index_from_child(entry) else {
                continue;
            };
            if !visible_leafs.get(leaf_idx).copied().unwrap_or(false) {
                state.nodes_culled += 1;
                continue;
            }
            let Some(leaf) = leafs.get(leaf_idx) else {
                continue;
            };
            state.nodes_visited += 1;

            if plane_bits != 0 {
                let (cull, next_bits) =
                    frustum.cull_aabb_with_mask(leaf.mins, leaf.maxs, plane_bits);
                if cull == CullResult::Out {
                    state.nodes_culled += 1;
                    continue;
                }
                plane_bits = next_bits;
            }

            state.visible_leaves.push(leaf_idx);
            collect_leaf_surfaces(&ctx, leaf, plane_bits, dlight_bits, &mut state);
        }
    }

    VisibleWorldResult {
        view_leaf,
        view_cluster,
        visible_leaves: state.visible_leaves,
        visible_surfaces: state.visible_surfaces,
        surface_dlight_bits: state.surface_dlight_bits,
        nodes_visited: state.nodes_visited,
        nodes_culled: state.nodes_culled,
    }
}

/// Transform inline brush submodel `model_index` into world space at `(origin, axis)`,
/// frustum-cull it via its bounding sphere and oriented bounding box (`R_AddBrushModelSurfaces`),
/// and compute the bitmask of dynamic lights intersecting its local bounds (`R_DlightBmodel`).
///
/// Returns `None` if `model_index` is out of range or references invalid surfaces.
#[must_use]
pub fn cull_brush_model(
    world: &RenderWorld,
    model_index: usize,
    origin: [f32; 3],
    axis: [[f32; 3]; 3],
    frustum: &Frustum,
    dlights: &[DLight],
) -> Option<BrushModelVis> {
    let model = world.models().get(model_index)?;
    let end = model.first_surface.checked_add(model.num_surfaces)?;
    if end > world.surfaces().len() {
        return None;
    }

    let corners = transform_box_corners(model.bounds, origin, axis);
    let local_center = vector_scale(&vector_add(&model.bounds[0], &model.bounds[1]), 0.5);
    let world_center = local_point_to_world(local_center, origin, axis);
    let mut world_radius = 0.0_f32;
    for corner in &corners {
        let delta = vector_subtract(corner, &world_center);
        let dist = vector_length(&delta);
        if dist > world_radius {
            world_radius = dist;
        }
    }

    let visible = match frustum.cull_sphere(world_center, world_radius) {
        CullResult::Out => false,
        CullResult::In => true,
        CullResult::Clip => {
            frustum.cull_oriented_box(model.bounds, origin, axis) != CullResult::Out
        }
    };

    if !visible {
        return Some(BrushModelVis {
            model_index,
            visible: false,
            surface_indices: Vec::new(),
            dlight_bits: 0,
        });
    }

    let active_dlights = &dlights[..dlights.len().min(MAX_DLIGHTS)];
    let transformed_origins = transform_dlights(active_dlights, origin, axis);
    let mut dlight_bits = 0_u32;
    for (idx, (dl, &local_origin)) in active_dlights
        .iter()
        .zip(transformed_origins.iter())
        .enumerate()
    {
        if sphere_intersects_aabb(local_origin, dl.radius, model.bounds[0], model.bounds[1]) {
            let shift = u32::try_from(idx).unwrap_or(0);
            dlight_bits |= 1_u32 << shift;
        }
    }

    let surfaces = world.surfaces();
    let mut surface_indices = Vec::with_capacity(model.num_surfaces);
    for surf_idx in model.first_surface..end {
        if let Some(surface) = surfaces.get(surf_idx)
            && !is_empty_nodraw_grid(surface)
        {
            surface_indices.push(surf_idx);
        }
    }

    Some(BrushModelVis {
        model_index,
        visible: true,
        surface_indices,
        dlight_bits,
    })
}

/// Compute entity ambient light, directed light, and entity-local incoming light direction
/// from `world`'s BSP `LightGrid` and active dynamic lights (`R_SetupEntityLighting` in
/// `tr_light.c`).
///
/// When `world` has a `LightGrid`, this trilinearly interpolates the 8 surrounding grid cells
/// (skipping empty wall cells, renormalizing partial weights below `0.99`, decoding `lat`/`lng`
/// light directions, and applying `ambient_scale` / `directed_scale`). When a map has no
/// `LightGrid`, it falls back to Q3's constant `150` ambient/directed lighting and `+Z` sun
/// direction. In all cases, Q3's `32` minimum ambient add is applied, `dlights` contribute to
/// `directed_light` and bias `light_dir` using `DLIGHT_AT_RADIUS` / `DLIGHT_MINIMUM_RADIUS`,
/// `ambient_light` is clamped to `[0, 255]`, and the normalized `light_dir` is rotated into
/// entity-local space via `entity_axis`.
#[must_use]
pub fn setup_entity_lighting(
    world: &RenderWorld,
    entity_origin: [f32; 3],
    entity_axis: [[f32; 3]; 3],
    dlights: &[DLight],
    ambient_scale: f32,
    directed_scale: f32,
) -> EntityLightingResult {
    let (mut ambient_light, mut directed_light, light_dir) = if let Some(grid) = world.light_grid()
    {
        let sample = grid.light_for_point_scaled(entity_origin, ambient_scale, directed_scale);
        (
            sample.ambient_light,
            sample.directed_light,
            sample.light_dir,
        )
    } else {
        let base = IDENTITY_LIGHT * FALLBACK_LIGHT_LEVEL;
        ([base; 3], [base; 3], DEFAULT_SUN_DIRECTION)
    };

    // Q3 `tr_light.c` unconditionally adds `tr.identityLight * 32` to ambient light.
    let minlight = IDENTITY_LIGHT * MINLIGHT_ADD;
    for channel in &mut ambient_light {
        *channel += minlight;
    }

    let mut world_light_dir =
        accumulate_dlights(entity_origin, dlights, &mut directed_light, light_dir);

    for channel in &mut ambient_light {
        *channel = channel.clamp(0.0, IDENTITY_LIGHT_BYTE);
    }

    let _ = vector_normalize(&mut world_light_dir);
    let local_light_dir = [
        dot_product(&world_light_dir, &entity_axis[0]),
        dot_product(&world_light_dir, &entity_axis[1]),
        dot_product(&world_light_dir, &entity_axis[2]),
    ];

    EntityLightingResult {
        ambient_light,
        directed_light,
        light_dir: local_light_dir,
        lighting_origin: entity_origin,
    }
}

/// Sample world-space lighting at `point` from `world`'s BSP `LightGrid` and optional
/// dynamic lights (`R_LightForPoint` in `tr_light.c`).
///
/// Returns `None` if `world` does not contain a `LightGrid`. When `dlights` is empty, the
/// returned values match `R_LightForPoint` using Q3's default `r_ambientScale` (`0.6`) and
/// `r_directedScale` (`1.0`); when `dlights` is non-empty, each dynamic light adds to
/// `directed_light` and biases world-space `light_dir`.
#[must_use]
pub fn light_for_point(
    world: &RenderWorld,
    point: [f32; 3],
    dlights: &[DLight],
) -> Option<EntityLightingResult> {
    let grid = world.light_grid()?;
    let sample = grid.light_for_point_scaled(point, DEFAULT_AMBIENT_SCALE, DEFAULT_DIRECTED_SCALE);

    let ambient_light = sample.ambient_light;
    let mut directed_light = sample.directed_light;
    let mut light_dir = sample.light_dir;

    if !dlights.is_empty() {
        let mut combined_dir = accumulate_dlights(point, dlights, &mut directed_light, light_dir);
        if vector_normalize(&mut combined_dir) > 0.0 {
            light_dir = combined_dir;
        }
    }

    Some(EntityLightingResult {
        ambient_light,
        directed_light,
        light_dir,
        lighting_origin: point,
    })
}

/// Transform dynamic-light world origins into an entity's local coordinate frame
/// (`R_TransformDlights` in `tr_light.c`).
#[must_use]
pub fn transform_dlights(
    dlights: &[DLight],
    origin: [f32; 3],
    axis: [[f32; 3]; 3],
) -> Vec<[f32; 3]> {
    dlights
        .iter()
        .map(|dl| {
            let delta = vector_subtract(&dl.origin, &origin);
            [
                dot_product(&delta, &axis[0]),
                dot_product(&delta, &axis[1]),
                dot_product(&delta, &axis[2]),
            ]
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SurfaceVisitState {
    Unvisited,
    Culled,
    Visible(usize),
}

struct TraversalContext<'a> {
    world: &'a RenderWorld,
    frustum: &'a Frustum,
    active_dlights: &'a [DLight],
    mode: VisCullMode,
}

struct TraversalState {
    visible_leaves: Vec<usize>,
    visible_surfaces: Vec<usize>,
    surface_dlight_bits: Vec<u32>,
    visit_state: Vec<SurfaceVisitState>,
    nodes_visited: usize,
    nodes_culled: usize,
}

impl TraversalState {
    fn new(num_surfaces: usize) -> Self {
        Self {
            visible_leaves: Vec::new(),
            visible_surfaces: Vec::new(),
            surface_dlight_bits: Vec::new(),
            visit_state: vec![SurfaceVisitState::Unvisited; num_surfaces],
            nodes_visited: 0,
            nodes_culled: 0,
        }
    }
}

fn mark_leaves(
    world: &RenderWorld,
    view_cluster: i32,
    areamask: Option<&[u8]>,
    mode: VisCullMode,
) -> (Vec<bool>, Vec<bool>) {
    let nodes = world.nodes();
    let leafs = world.leafs();
    let mut visible_nodes = vec![false; nodes.len()];
    let mut visible_leafs = vec![false; leafs.len()];

    match mode {
        VisCullMode::NoCull => {
            visible_nodes.fill(true);
            visible_leafs.fill(true);
            return (visible_nodes, visible_leafs);
        }
        VisCullMode::FrustumOnly => {
            let Some(mask) = areamask else {
                visible_nodes.fill(true);
                visible_leafs.fill(true);
                return (visible_nodes, visible_leafs);
            };
            for (leaf_idx, leaf) in leafs.iter().enumerate() {
                if is_area_masked(mask, leaf.area) {
                    continue;
                }
                mark_leaf_and_ancestors(
                    leaf_idx,
                    leaf,
                    nodes,
                    &mut visible_nodes,
                    &mut visible_leafs,
                );
            }
            return (visible_nodes, visible_leafs);
        }
        VisCullMode::UsePvsAndFrustum => {}
    }

    // Matches `tr_world.c`: when `viewCluster == -1` (camera outside world / in solid leaf),
    // mark all nodes and leaves visible so the world still renders.
    if view_cluster < 0 {
        visible_nodes.fill(true);
        visible_leafs.fill(true);
        return (visible_nodes, visible_leafs);
    }

    for (leaf_idx, leaf) in leafs.iter().enumerate() {
        if !world.cluster_visible(view_cluster, leaf.cluster) {
            continue;
        }
        if let Some(mask) = areamask
            && is_area_masked(mask, leaf.area)
        {
            continue;
        }
        mark_leaf_and_ancestors(
            leaf_idx,
            leaf,
            nodes,
            &mut visible_nodes,
            &mut visible_leafs,
        );
    }

    (visible_nodes, visible_leafs)
}

fn mark_leaf_and_ancestors(
    leaf_idx: usize,
    leaf: &WorldLeaf,
    nodes: &[crate::world::WorldNode],
    visible_nodes: &mut [bool],
    visible_leafs: &mut [bool],
) {
    visible_leafs[leaf_idx] = true;
    let mut parent = leaf.parent;
    while let Some(node_idx) = parent {
        let Some(flag) = visible_nodes.get_mut(node_idx) else {
            break;
        };
        if *flag {
            break;
        }
        *flag = true;
        parent = nodes.get(node_idx).and_then(|node| node.parent);
    }
}

fn collect_leaf_surfaces(
    ctx: &TraversalContext<'_>,
    leaf: &WorldLeaf,
    plane_bits: u8,
    dlight_bits: u32,
    state: &mut TraversalState,
) {
    let Some(end) = leaf.first_mark_surface.checked_add(leaf.num_mark_surfaces) else {
        return;
    };
    let Some(marks) = ctx.world.mark_surfaces().get(leaf.first_mark_surface..end) else {
        return;
    };
    let surfaces = ctx.world.surfaces();

    for &surf_idx in marks {
        let Some(visit) = state.visit_state.get(surf_idx).copied() else {
            continue;
        };
        let Some(surface) = surfaces.get(surf_idx) else {
            continue;
        };

        match visit {
            SurfaceVisitState::Culled => {}
            SurfaceVisitState::Visible(slot) => {
                if let Some(existing) = state.surface_dlight_bits.get_mut(slot) {
                    let candidate_bits = dlight_bits & !*existing;
                    if candidate_bits != 0 {
                        *existing |=
                            filter_surface_dlights(surface, candidate_bits, ctx.active_dlights);
                    }
                }
            }
            SurfaceVisitState::Unvisited => {
                if is_empty_nodraw_grid(surface)
                    || (ctx.mode != VisCullMode::NoCull
                        && is_surface_frustum_culled(surface, ctx.frustum, plane_bits))
                {
                    state.visit_state[surf_idx] = SurfaceVisitState::Culled;
                    continue;
                }

                let surf_dlights = if dlight_bits == 0 {
                    0
                } else {
                    filter_surface_dlights(surface, dlight_bits, ctx.active_dlights)
                };

                let slot = state.visible_surfaces.len();
                state.visible_surfaces.push(surf_idx);
                state.surface_dlight_bits.push(surf_dlights);
                state.visit_state[surf_idx] = SurfaceVisitState::Visible(slot);
            }
        }
    }
}

fn is_empty_nodraw_grid(surface: &WorldSurface) -> bool {
    matches!(surface, WorldSurface::Grid { mesh, .. } if mesh.verts.is_empty())
}

fn is_surface_frustum_culled(surface: &WorldSurface, frustum: &Frustum, plane_bits: u8) -> bool {
    if plane_bits == 0 {
        return false;
    }
    match surface {
        WorldSurface::Face { bounds, verts, .. }
        | WorldSurface::Triangles { bounds, verts, .. } => {
            !verts.is_empty()
                && frustum
                    .cull_aabb_with_mask(bounds[0], bounds[1], plane_bits)
                    .0
                    == CullResult::Out
        }
        WorldSurface::Grid { mesh, .. } => {
            let Some([mins, maxs]) = grid_bounds(mesh) else {
                return true;
            };
            let center = vector_scale(&vector_add(&mins, &maxs), 0.5);
            let radius = vector_length(&vector_subtract(&mins, &center));
            match frustum.cull_sphere(center, radius) {
                CullResult::Out => true,
                CullResult::In => false,
                CullResult::Clip => {
                    frustum.cull_aabb_with_mask(mins, maxs, plane_bits).0 == CullResult::Out
                }
            }
        }
        WorldSurface::Flare { .. } => false,
    }
}

fn split_dlights_by_plane(
    world: &RenderWorld,
    plane_index: usize,
    dlight_bits: u32,
    dlights: &[DLight],
) -> [u32; 2] {
    if dlight_bits == 0 {
        return [0, 0];
    }
    let Some(plane) = world.planes().get(plane_index) else {
        return [dlight_bits, dlight_bits];
    };
    let mut split = [0_u32; 2];
    for (idx, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
        let bit = 1_u32 << u32::try_from(idx).unwrap_or(0);
        if (dlight_bits & bit) == 0 {
            continue;
        }
        let dist = dot_product(&dl.origin, &plane.normal) - plane.dist;
        if dist > -dl.radius {
            split[0] |= bit;
        }
        if dist < dl.radius {
            split[1] |= bit;
        }
    }
    split
}

fn filter_surface_dlights(surface: &WorldSurface, dlight_bits: u32, dlights: &[DLight]) -> u32 {
    if dlight_bits == 0 {
        return 0;
    }
    match surface {
        WorldSurface::Face {
            plane_normal,
            plane_dist,
            bounds,
            ..
        } => {
            let mut mask = 0_u32;
            for (idx, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
                let bit = 1_u32 << u32::try_from(idx).unwrap_or(0);
                if (dlight_bits & bit) == 0 {
                    continue;
                }
                if !sphere_intersects_aabb(dl.origin, dl.radius, bounds[0], bounds[1]) {
                    continue;
                }
                let plane_offset = dot_product(&dl.origin, plane_normal) - *plane_dist;
                if plane_offset >= -dl.radius && plane_offset <= dl.radius {
                    mask |= bit;
                }
            }
            mask
        }
        WorldSurface::Triangles { bounds, .. } => {
            filter_dlights_by_aabb(dlight_bits, dlights, bounds[0], bounds[1])
        }
        WorldSurface::Grid { mesh, .. } => grid_bounds(mesh).map_or(0, |[mins, maxs]| {
            filter_dlights_by_aabb(dlight_bits, dlights, mins, maxs)
        }),
        WorldSurface::Flare { .. } => 0,
    }
}

fn filter_dlights_by_aabb(
    dlight_bits: u32,
    dlights: &[DLight],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> u32 {
    let mut mask = 0_u32;
    for (idx, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
        let bit = 1_u32 << u32::try_from(idx).unwrap_or(0);
        if (dlight_bits & bit) != 0 && sphere_intersects_aabb(dl.origin, dl.radius, mins, maxs) {
            mask |= bit;
        }
    }
    mask
}

fn accumulate_dlights(
    sample_origin: [f32; 3],
    dlights: &[DLight],
    directed_light: &mut [f32; 3],
    initial_light_dir: [f32; 3],
) -> [f32; 3] {
    let directed_len = vector_length(directed_light);
    let mut light_dir_acc = vector_scale(&initial_light_dir, directed_len);

    for dl in dlights {
        if dl.radius <= 0.0 || !dl.radius.is_finite() {
            continue;
        }
        let mut dir = vector_subtract(&dl.origin, &sample_origin);
        let mut dist = vector_normalize(&mut dir);
        let power = DLIGHT_AT_RADIUS * (dl.radius * dl.radius);
        if dist < DLIGHT_MINIMUM_RADIUS {
            dist = DLIGHT_MINIMUM_RADIUS;
        }
        let attenuation = power / (dist * dist);
        *directed_light = vector_ma(directed_light, attenuation, &dl.color);
        light_dir_acc = vector_ma(&light_dir_acc, attenuation, &dir);
    }

    light_dir_acc
}

fn grid_bounds(mesh: &crate::curve::SurfaceGridMesh) -> Option<[[f32; 3]; 2]> {
    if mesh.verts.is_empty() {
        return None;
    }
    let (mut mins, mut maxs) = clear_bounds();
    for vert in &mesh.verts {
        add_point_to_bounds(&vert.xyz, &mut mins, &mut maxs);
    }
    Some([mins, maxs])
}

fn initial_dlight_mask(dlights: &[DLight]) -> u32 {
    let mut mask = 0_u32;
    for (idx, dl) in dlights.iter().enumerate().take(MAX_DLIGHTS) {
        if dl.radius > 0.0 && dl.radius.is_finite() {
            let shift = u32::try_from(idx).unwrap_or(0);
            mask |= 1_u32 << shift;
        }
    }
    mask
}

fn sphere_intersects_aabb(origin: [f32; 3], radius: f32, mins: [f32; 3], maxs: [f32; 3]) -> bool {
    if radius <= 0.0 || !radius.is_finite() {
        return false;
    }
    bounds_intersect_sphere(&mins, &maxs, &origin, radius)
}

fn is_area_masked(areamask: &[u8], area: i32) -> bool {
    let Ok(area_idx) = usize::try_from(area) else {
        return false;
    };
    let byte_idx = area_idx >> 3;
    let bit = 1_u8 << u8::try_from(area_idx & 7).unwrap_or(0);
    areamask
        .get(byte_idx)
        .is_some_and(|&mask_byte| (mask_byte & bit) != 0)
}

fn leaf_index_from_child(child: i32) -> Option<usize> {
    if child >= 0 {
        return None;
    }
    usize::try_from(-1_i64 - i64::from(child)).ok()
}

fn frustum_to_cplane(plane: &FrustumPlane) -> CPlane {
    let mut signbits = 0_u8;
    if plane.normal[0] < 0.0 {
        signbits |= 1;
    }
    if plane.normal[1] < 0.0 {
        signbits |= 2;
    }
    if plane.normal[2] < 0.0 {
        signbits |= 4;
    }
    CPlane {
        normal: plane.normal,
        dist: plane.dist,
        plane_type: PLANE_NON_AXIAL,
        signbits,
        pad: [0, 0],
    }
}

fn local_point_to_world(local: [f32; 3], origin: [f32; 3], axis: [[f32; 3]; 3]) -> [f32; 3] {
    [
        local[0] * axis[0][0] + local[1] * axis[1][0] + local[2] * axis[2][0] + origin[0],
        local[0] * axis[0][1] + local[1] * axis[1][1] + local[2] * axis[2][1] + origin[1],
        local[0] * axis[0][2] + local[1] * axis[1][2] + local[2] * axis[2][2] + origin[2],
    ]
}

fn transform_box_corners(
    bounds: [[f32; 3]; 2],
    origin: [f32; 3],
    axis: [[f32; 3]; 3],
) -> [[f32; 3]; 8] {
    let mut corners = [[0.0_f32; 3]; 8];
    for (idx, slot) in corners.iter_mut().enumerate() {
        let local = [
            bounds[idx & 1][0],
            bounds[(idx >> 1) & 1][1],
            bounds[(idx >> 2) & 1][2],
        ];
        *slot = local_point_to_world(local, origin, axis);
    }
    corners
}
