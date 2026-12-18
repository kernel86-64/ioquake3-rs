//! Server world sector tree, entity linking, and collision queries
//! ported from `code/server/sv_world.c`.

use ioq3_qcommon::cm_load::{CONTENTS_SOLID, ClipMap, SURFACE_CLIP_EPSILON};
use ioq3_qcommon::cm_test::{box_leafnums, transformed_point_contents};
use ioq3_qcommon::cm_trace::{TraceResult, box_trace, transformed_box_trace};
use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, MAX_GENTITIES};
use ioq3_qcommon::q_math::radius_from_bounds;

/// Depth of the uniform BSP world sector tree (`AREA_DEPTH`).
pub const AREA_DEPTH: usize = 4;
/// Total number of preallocated world sector nodes (`AREA_NODES`).
pub const AREA_NODES: usize = 64;
/// Maximum explicit PVS clusters stored per linked entity (`MAX_ENT_CLUSTERS`).
pub const MAX_ENT_CLUSTERS: usize = 16;
/// Maximum leaves collected per entity during `link_entity` (`MAX_TOTAL_ENT_LEAFS`).
pub const MAX_TOTAL_ENT_LEAFS: usize = 128;

/// World entity index (`ENTITYNUM_WORLD`).
pub const ENTITYNUM_WORLD: i32 = MAX_GENTITIES - 2;
/// `CONTENTS_BODY` flag from `surfaceflags.h`.
pub const CONTENTS_BODY: i32 = 0x0200_0000;
/// Special `EntityState::solid` value indicating an inline BSP model (`SOLID_BMODEL`).
pub const SOLID_BMODEL: i32 = 0x00ff_ffff;

const MAX_GENTITIES_USIZE: usize = 1024;

/// Server-side entity spatial, visibility, and collision metadata (`svEntity_t` + `entityShared_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct SvEntity {
    /// Local bounding box minimum.
    pub mins: [f32; 3],
    /// Local bounding box maximum.
    pub maxs: [f32; 3],
    /// World-space expanded bounding box minimum.
    pub absmin: [f32; 3],
    /// World-space expanded bounding box maximum.
    pub absmax: [f32; 3],
    /// Current world origin.
    pub origin: [f32; 3],
    /// Current world angles (degrees).
    pub angles: [f32; 3],
    /// Brush/entity contents mask.
    pub contents: i32,
    /// Whether this entity uses an inline BSP submodel.
    pub bmodel: bool,
    /// Inline BSP submodel index when `bmodel` is true.
    pub model_index: i32,
    /// Server flags (`SVF_*`).
    pub sv_flags: i32,
    /// Primary BSP area index (`-1` if none).
    pub areanum: i32,
    /// Secondary BSP area index when straddling a portal (`-1` if none).
    pub areanum2: i32,
    /// Index of the [`WorldSector`] this entity is linked into, if linked.
    pub world_sector: Option<usize>,
    /// Whether this entity is currently linked into the world.
    pub linked: bool,
    /// Whether this entity is solid.
    pub solid: bool,
    /// Entity number of this entity's owner (`ENTITYNUM_NONE` if none).
    pub owner_num: i32,
    /// Number of PVS clusters recorded in `clusternums`.
    pub num_clusters: usize,
    /// Explicit PVS cluster indices touched by this entity.
    pub clusternums: [i32; MAX_ENT_CLUSTERS],
    /// Overflow cluster index when more than `MAX_ENT_CLUSTERS` are touched.
    pub last_cluster: i32,
    /// Incremented each time the entity is linked.
    pub link_count: i32,
    /// Encoded `EntityState::solid` value computed during linking.
    pub encoded_solid: i32,
    /// Baseline state used for snapshot delta compression.
    pub baseline: EntityState,
}

impl Default for SvEntity {
    fn default() -> Self {
        Self {
            mins: [0.0; 3],
            maxs: [0.0; 3],
            absmin: [0.0; 3],
            absmax: [0.0; 3],
            origin: [0.0; 3],
            angles: [0.0; 3],
            contents: 0,
            bmodel: false,
            model_index: 0,
            sv_flags: 0,
            areanum: -1,
            areanum2: -1,
            world_sector: None,
            linked: false,
            solid: false,
            owner_num: ENTITYNUM_NONE,
            num_clusters: 0,
            clusternums: [0; MAX_ENT_CLUSTERS],
            last_cluster: 0,
            link_count: 0,
            encoded_solid: 0,
            baseline: EntityState::default(),
        }
    }
}

/// Node in the uniform 2D BSP world sector tree (`worldSector_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct WorldSector {
    /// Split axis (`0` = X, `1` = Y, `-1` = leaf node).
    pub axis: i32,
    /// Split plane distance along `axis`.
    pub dist: f32,
    /// Child sector indices (`[0]` = positive side, `[1]` = negative side).
    pub children: [Option<usize>; 2],
    /// Entity indices linked directly at this sector node.
    pub entities: Vec<usize>,
}

impl Default for WorldSector {
    fn default() -> Self {
        Self {
            axis: -1,
            dist: 0.0,
            children: [None, None],
            entities: Vec::new(),
        }
    }
}

/// Server world spatial index and collision query state (`sv_worldSectors` + `sv.svEntities`).
#[derive(Clone, Debug)]
pub struct ServerWorld {
    /// Preallocated sector tree nodes.
    pub world_sectors: Vec<WorldSector>,
    /// Number of active sector nodes in `world_sectors`.
    pub num_world_sectors: usize,
    /// Per-entity server spatial/collision records.
    pub entities: Vec<SvEntity>,
}

impl Default for ServerWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerWorld {
    /// Create a new, empty `ServerWorld` with `MAX_GENTITIES` entity slots.
    pub fn new() -> Self {
        Self {
            world_sectors: vec![WorldSector::default(); AREA_NODES],
            num_world_sectors: 0,
            entities: vec![SvEntity::default(); MAX_GENTITIES_USIZE],
        }
    }

    /// Reset the world sector tree and subdivide `world_mins..world_maxs` (`SV_ClearWorld`).
    pub fn clear_world(&mut self, world_mins: [f32; 3], world_maxs: [f32; 3]) {
        for sector in &mut self.world_sectors {
            *sector = WorldSector::default();
        }
        if self.world_sectors.len() < AREA_NODES {
            self.world_sectors
                .resize(AREA_NODES, WorldSector::default());
        }
        self.num_world_sectors = 0;

        for ent in &mut self.entities {
            ent.linked = false;
            ent.world_sector = None;
        }

        self.create_world_sector(0, world_mins, world_maxs);
    }

    fn create_world_sector(
        &mut self,
        depth: usize,
        mins: [f32; 3],
        maxs: [f32; 3],
    ) -> Option<usize> {
        let node_idx = self.num_world_sectors;
        if node_idx >= self.world_sectors.len() {
            return None;
        }
        self.num_world_sectors += 1;

        if depth == AREA_DEPTH {
            self.world_sectors[node_idx].axis = -1;
            self.world_sectors[node_idx].children = [None, None];
            return Some(node_idx);
        }

        let size_x = maxs[0] - mins[0];
        let size_y = maxs[1] - mins[1];
        let axis = usize::from(size_x <= size_y);
        let axis_i32 = i32::try_from(axis).unwrap_or(0);
        let dist = f32::midpoint(maxs[axis], mins[axis]);

        let mins1 = mins;
        let mut maxs1 = maxs;
        let mut mins2 = mins;
        let maxs2 = maxs;
        maxs1[axis] = dist;
        mins2[axis] = dist;

        self.world_sectors[node_idx].axis = axis_i32;
        self.world_sectors[node_idx].dist = dist;

        let child0 = self.create_world_sector(depth + 1, mins2, maxs2);
        let child1 = self.create_world_sector(depth + 1, mins1, maxs1);
        self.world_sectors[node_idx].children = [child0, child1];

        Some(node_idx)
    }

    /// Unlink an entity from its current world sector (`SV_UnlinkEntity`).
    pub fn unlink_entity(&mut self, ent_num: usize) {
        let Some(ent) = self.entities.get_mut(ent_num) else {
            return;
        };
        ent.linked = false;
        let Some(ws_idx) = ent.world_sector.take() else {
            return;
        };
        if let Some(sector) = self.world_sectors.get_mut(ws_idx) {
            sector.entities.retain(|&id| id != ent_num);
        }
    }

    /// Link an entity into the world sector tree and update its PVS/area data (`SV_LinkEntity`).
    pub fn link_entity(&mut self, cm: &ClipMap, ent_num: usize) {
        if ent_num >= self.entities.len() {
            return;
        }
        if self.entities[ent_num].world_sector.is_some() {
            self.unlink_entity(ent_num);
        }

        let (encoded_solid, absmin, absmax) =
            compute_entity_bounds_and_solid(&self.entities[ent_num]);

        {
            let ent = &mut self.entities[ent_num];
            ent.encoded_solid = encoded_solid;
            ent.absmin = absmin;
            ent.absmax = absmax;
            ent.num_clusters = 0;
            ent.last_cluster = 0;
            ent.areanum = -1;
            ent.areanum2 = -1;
        }

        let leaf_list = box_leafnums(cm, absmin, absmax, MAX_TOTAL_ENT_LEAFS);
        if leaf_list.leafs.is_empty() {
            return;
        }

        let ent = &mut self.entities[ent_num];
        populate_entity_areas_and_clusters(cm, ent, &leaf_list);
        ent.link_count += 1;

        if self.num_world_sectors == 0 {
            return;
        }

        let node_idx = self.find_world_sector_for_bounds(absmin, absmax);
        if let Some(sector) = self.world_sectors.get_mut(node_idx) {
            sector.entities.push(ent_num);
            self.entities[ent_num].world_sector = Some(node_idx);
            self.entities[ent_num].linked = true;
        }
    }

    fn find_world_sector_for_bounds(&self, absmin: [f32; 3], absmax: [f32; 3]) -> usize {
        let mut node_idx = 0_usize;
        while let Some(node) = self.world_sectors.get(node_idx) {
            if node.axis == -1 {
                break;
            }
            let Ok(axis) = usize::try_from(node.axis) else {
                break;
            };
            if axis >= 3 {
                break;
            }
            if absmin[axis] > node.dist {
                let Some(child) = node.children[0] else {
                    break;
                };
                node_idx = child;
            } else if absmax[axis] < node.dist {
                let Some(child) = node.children[1] else {
                    break;
                };
                node_idx = child;
            } else {
                break;
            }
        }
        node_idx
    }

    /// Return entity indices whose `absmin..absmax` intersects `mins..maxs` (`SV_AreaEntities`).
    pub fn area_entities(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<usize> {
        let mut list = Vec::new();
        if self.num_world_sectors == 0 || max_count == 0 {
            return list;
        }
        self.area_entities_recursive(0, mins, maxs, max_count, &mut list);
        list
    }

    fn area_entities_recursive(
        &self,
        node_idx: usize,
        mins: [f32; 3],
        maxs: [f32; 3],
        max_count: usize,
        list: &mut Vec<usize>,
    ) {
        let Some(node) = self.world_sectors.get(node_idx) else {
            return;
        };

        for &ent_num in &node.entities {
            let Some(ent) = self.entities.get(ent_num) else {
                continue;
            };
            if ent.absmin[0] > maxs[0]
                || ent.absmin[1] > maxs[1]
                || ent.absmin[2] > maxs[2]
                || ent.absmax[0] < mins[0]
                || ent.absmax[1] < mins[1]
                || ent.absmax[2] < mins[2]
            {
                continue;
            }
            if list.len() >= max_count {
                return;
            }
            list.push(ent_num);
        }

        if node.axis == -1 {
            return;
        }
        let Ok(axis) = usize::try_from(node.axis) else {
            return;
        };
        if axis >= 3 {
            return;
        }

        if maxs[axis] > node.dist
            && let Some(child0) = node.children[0]
        {
            self.area_entities_recursive(child0, mins, maxs, max_count, list);
        }
        if mins[axis] < node.dist
            && let Some(child1) = node.children[1]
        {
            self.area_entities_recursive(child1, mins, maxs, max_count, list);
        }
    }

    /// Query combined world and entity contents at `point` (`SV_PointContents`).
    pub fn point_contents(&self, cm: &ClipMap, point: [f32; 3], pass_entity_num: i32) -> i32 {
        let mut contents = cm.point_contents(point, 0);
        let touch = self.area_entities(point, point, MAX_GENTITIES_USIZE);

        for ent_num in touch {
            if i32::try_from(ent_num).ok() == Some(pass_entity_num) {
                continue;
            }
            let Some(hit) = self.entities.get(ent_num) else {
                continue;
            };
            if hit.bmodel {
                let Ok(model) = usize::try_from(hit.model_index) else {
                    continue;
                };
                contents |= transformed_point_contents(cm, point, model, hit.origin, hit.angles);
            } else if point_in_entity_box(point, hit.origin, hit.mins, hit.maxs) {
                contents |= hit.contents;
            }
        }

        contents
    }

    /// Sweep `mins..maxs` from `start` to `end` against world and entities (`SV_Trace`).
    ///
    /// Returns `(TraceResult, hit_entity_num)` where `hit_entity_num` is `ENTITYNUM_WORLD`,
    /// `ENTITYNUM_NONE`, or the hit entity index.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors ioq3 SV_Trace signature without bool parameters"
    )]
    #[expect(
        clippy::float_cmp,
        reason = "mirrors C exact fraction == 0.0 / != 1.0 checks"
    )]
    pub fn trace(
        &self,
        cm: &ClipMap,
        start: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        end: [f32; 3],
        pass_entity_num: i32,
        content_mask: i32,
    ) -> (TraceResult, i32) {
        let mut best_trace = box_trace(cm, start, end, mins, maxs, 0, content_mask, false);
        let mut best_entity = if best_trace.fraction == 1.0 {
            ENTITYNUM_NONE
        } else {
            ENTITYNUM_WORLD
        };
        if best_trace.fraction == 0.0 {
            return (best_trace, best_entity);
        }

        let mut boxmins = [0.0_f32; 3];
        let mut boxmaxs = [0.0_f32; 3];
        for axis in 0..3 {
            if end[axis] > start[axis] {
                boxmins[axis] = start[axis] + mins[axis] - 1.0_f32;
                boxmaxs[axis] = end[axis] + maxs[axis] + 1.0_f32;
            } else {
                boxmins[axis] = end[axis] + mins[axis] - 1.0_f32;
                boxmaxs[axis] = start[axis] + maxs[axis] + 1.0_f32;
            }
        }

        let touch_list = self.area_entities(boxmins, boxmaxs, MAX_GENTITIES_USIZE);
        let pass_owner_num = if pass_entity_num == ENTITYNUM_NONE {
            -1
        } else {
            usize::try_from(pass_entity_num)
                .ok()
                .and_then(|idx| self.entities.get(idx))
                .map_or(-1, |ent| {
                    if ent.owner_num == ENTITYNUM_NONE {
                        -1
                    } else {
                        ent.owner_num
                    }
                })
        };

        for ent_num in touch_list {
            if best_trace.allsolid {
                break;
            }
            let Some(touch) = self.entities.get(ent_num) else {
                continue;
            };
            let Ok(ent_num_i32) = i32::try_from(ent_num) else {
                continue;
            };

            if pass_entity_num != ENTITYNUM_NONE
                && (ent_num_i32 == pass_entity_num
                    || touch.owner_num == pass_entity_num
                    || touch.owner_num == pass_owner_num)
            {
                continue;
            }

            if (content_mask & touch.contents) == 0 {
                continue;
            }

            let ent_trace = if touch.bmodel {
                let Ok(model) = usize::try_from(touch.model_index) else {
                    continue;
                };
                transformed_box_trace(
                    cm,
                    start,
                    end,
                    mins,
                    maxs,
                    model,
                    content_mask,
                    touch.origin,
                    touch.angles,
                    false,
                )
            } else {
                trace_box_against_aabb(
                    start,
                    end,
                    mins,
                    maxs,
                    touch.origin,
                    touch.mins,
                    touch.maxs,
                    touch.contents,
                )
            };

            if ent_trace.allsolid {
                best_trace.allsolid = true;
            } else if ent_trace.startsolid {
                best_trace.startsolid = true;
            }

            if ent_trace.fraction < best_trace.fraction {
                let old_start_solid = best_trace.startsolid;
                best_trace = ent_trace;
                best_trace.startsolid |= old_start_solid;
                best_entity = ent_num_i32;
            }
        }

        (best_trace, best_entity)
    }
}

fn compute_entity_bounds_and_solid(ent: &SvEntity) -> (i32, [f32; 3], [f32; 3]) {
    let encoded_solid = if ent.bmodel {
        SOLID_BMODEL
    } else if (ent.contents & (CONTENTS_SOLID | CONTENTS_BODY)) != 0 {
        let i = clamp_solid_dim(ent.maxs[0]);
        let j = clamp_solid_dim(-ent.mins[2]);
        let k = clamp_solid_dim(ent.maxs[2] + 32.0_f32);
        (k << 16) | (j << 8) | i
    } else {
        0
    };

    let (mut absmin, mut absmax) = if ent.bmodel && has_non_zero_angles(ent.angles) {
        let max_radius = radius_from_bounds(&ent.mins, &ent.maxs);
        (
            [
                ent.origin[0] - max_radius,
                ent.origin[1] - max_radius,
                ent.origin[2] - max_radius,
            ],
            [
                ent.origin[0] + max_radius,
                ent.origin[1] + max_radius,
                ent.origin[2] + max_radius,
            ],
        )
    } else {
        (
            [
                ent.origin[0] + ent.mins[0],
                ent.origin[1] + ent.mins[1],
                ent.origin[2] + ent.mins[2],
            ],
            [
                ent.origin[0] + ent.maxs[0],
                ent.origin[1] + ent.maxs[1],
                ent.origin[2] + ent.maxs[2],
            ],
        )
    };

    for axis in 0..3 {
        absmin[axis] -= 1.0_f32;
        absmax[axis] += 1.0_f32;
    }

    (encoded_solid, absmin, absmax)
}

fn populate_entity_areas_and_clusters(
    cm: &ClipMap,
    ent: &mut SvEntity,
    leaf_list: &ioq3_qcommon::cm_test::LeafList,
) {
    for &leaf_idx in &leaf_list.leafs {
        let area = cm.leafs.get(leaf_idx).map_or(-1, |leaf| leaf.area);
        if area != -1 {
            if ent.areanum != -1 && ent.areanum != area {
                ent.areanum2 = area;
            } else {
                ent.areanum = area;
            }
        }
    }

    let mut broke_early = false;
    for &leaf_idx in &leaf_list.leafs {
        if let Some(cluster) = cm.leaf_cluster(leaf_idx)
            && cluster != -1
        {
            ent.clusternums[ent.num_clusters] = cluster;
            ent.num_clusters += 1;
            if ent.num_clusters == MAX_ENT_CLUSTERS {
                broke_early = true;
                break;
            }
        }
    }

    if broke_early {
        ent.last_cluster = leaf_list
            .last_leaf
            .and_then(|leaf_idx| cm.leaf_cluster(leaf_idx))
            .unwrap_or(0);
    }
}

fn has_non_zero_angles(angles: [f32; 3]) -> bool {
    angles[0] != 0.0 || angles[1] != 0.0 || angles[2] != 0.0
}

fn clamp_solid_dim(val: f32) -> i32 {
    if !val.is_finite() || val <= 1.0_f32 {
        return 1;
    }
    if val >= 255.0_f32 {
        return 255;
    }
    let bits = val.to_bits();
    let exp = ((bits >> 23) & 0xff).saturating_sub(127);
    let mantissa = (bits & 0x007f_ffff) | 0x0080_0000;
    let shift = 23_u32.saturating_sub(exp);
    i32::try_from(mantissa >> shift).unwrap_or(1).clamp(1, 255)
}

fn point_in_entity_box(point: [f32; 3], origin: [f32; 3], mins: [f32; 3], maxs: [f32; 3]) -> bool {
    (0..3).all(|axis| {
        point[axis] >= origin[axis] + mins[axis] && point[axis] <= origin[axis] + maxs[axis]
    })
}

/// Sweep a moving AABB `(start..end, mins..maxs)` against a stationary entity AABB
/// `(ent_origin + ent_mins .. ent_origin + ent_maxs)` using Quake III's `CM_TraceThroughBrush`
/// axial-plane algorithm with `SURFACE_CLIP_EPSILON`.
#[expect(
    clippy::too_many_arguments,
    reason = "box sweep helper over explicit start/end/bounds"
)]
fn trace_box_against_aabb(
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    ent_origin: [f32; 3],
    ent_mins: [f32; 3],
    ent_maxs: [f32; 3],
    contents: i32,
) -> TraceResult {
    let mut result = TraceResult {
        endpos: end,
        ..TraceResult::default()
    };

    let mut enter_frac = -1.0_f32;
    let mut leave_frac = 1.0_f32;
    let mut startout = false;
    let mut endout = false;
    let mut hit_normal = [0.0_f32; 3];
    let mut hit_dist = 0.0_f32;
    let mut has_hit_plane = false;

    for axis in 0..3 {
        let bmin = ent_origin[axis] + ent_mins[axis];
        let bmax = ent_origin[axis] + ent_maxs[axis];

        // Positive face (+axis) and negative face (-axis)
        let faces = [
            (1.0_f32, bmax - mins[axis], start[axis], end[axis]),
            (-1.0_f32, -(bmin - maxs[axis]), -start[axis], -end[axis]),
        ];

        for (sign, dist, s_proj, e_proj) in faces {
            let d1 = s_proj - dist;
            let d2 = e_proj - dist;

            if d2 > 0.0_f32 {
                endout = true;
            }
            if d1 > 0.0_f32 {
                startout = true;
            }

            if d1 > 0.0_f32 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
                return result;
            }
            if d1 <= 0.0_f32 && d2 <= 0.0_f32 {
                continue;
            }

            if d1 > d2 {
                let f = ((d1 - SURFACE_CLIP_EPSILON) / (d1 - d2)).max(0.0_f32);
                if f > enter_frac {
                    enter_frac = f;
                    hit_normal = [0.0; 3];
                    hit_normal[axis] = sign;
                    hit_dist = if sign > 0.0_f32 { bmax } else { -bmin };
                    has_hit_plane = true;
                }
            } else {
                let f = ((d1 + SURFACE_CLIP_EPSILON) / (d1 - d2)).min(1.0_f32);
                if f < leave_frac {
                    leave_frac = f;
                }
            }
        }
    }

    if !startout {
        result.startsolid = true;
        result.contents = contents;
        if !endout {
            result.allsolid = true;
            result.fraction = 0.0_f32;
            result.endpos = start;
        }
        return result;
    }

    if enter_frac < leave_frac && enter_frac > -1.0_f32 && enter_frac < result.fraction {
        let frac = enter_frac.max(0.0_f32);
        result.fraction = frac;
        result.endpos = [
            start[0] + frac * (end[0] - start[0]),
            start[1] + frac * (end[1] - start[1]),
            start[2] + frac * (end[2] - start[2]),
        ];
        result.contents = contents;
        if has_hit_plane {
            result.plane.normal = hit_normal;
            result.plane.dist = hit_dist;
            result.plane.signbits = u8::from(hit_normal[0] < 0.0)
                | (u8::from(hit_normal[1] < 0.0) << 1)
                | (u8::from(hit_normal[2] < 0.0) << 2);
        }
    }

    result
}
