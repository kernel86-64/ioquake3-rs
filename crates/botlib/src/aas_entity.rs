//! AAS entity tracking and area linking (`be_aas_entity.c`, `be_aas_sample.c`, `be_aas_reach.c`).
//!
//! Tracks per-entity state snapshots (`BotEntityState` -> `AasEntityInfo`),
//! manages frame invalidation and stale-entity unlinking, and maintains
//! bidirectional entity-to-area and area-to-entity links across an [`AasWorld`].

use std::fmt;

use ioq3_qcommon::q_math::{vector_add, vector_length, vector_subtract};

use crate::aas_world::{AasWorld, AreaId, PRESENCE_NORMAL};

/// Solid type: no interaction with other objects (`SOLID_NOT`).
pub const SOLID_NOT: i32 = 0;
/// Solid type: only touch when inside, after moving (`SOLID_TRIGGER`).
pub const SOLID_TRIGGER: i32 = 1;
/// Solid type: axis-aligned bounding box collision (`SOLID_BBOX`).
pub const SOLID_BBOX: i32 = 2;
/// Solid type: BSP inline brush model collision (`SOLID_BSP`).
pub const SOLID_BSP: i32 = 3;

/// Entity type: general entity (`ET_GENERAL`).
pub const ET_GENERAL: i32 = 0;
/// Entity type: player/client entity (`ET_PLAYER`).
pub const ET_PLAYER: i32 = 1;
/// Entity type: pickup item entity (`ET_ITEM`).
pub const ET_ITEM: i32 = 2;
/// Entity type: projectile/missile entity (`ET_MISSILE`).
pub const ET_MISSILE: i32 = 3;
/// Entity type: brush mover entity (`ET_MOVER`).
pub const ET_MOVER: i32 = 4;

/// Reserved world entity index (`ENTITYNUM_WORLD = MAX_GENTITIES - 2`).
///
/// The world entity updates its info fields like any other entity but is never
/// linked into AAS areas (`be_aas_entity.c`).
pub const ENTITYNUM_WORLD: usize = 1022;

const CROUCH_FALLBACK_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const CROUCH_FALLBACK_MAXS: [f32; 3] = [15.0, 15.0, 8.0];
const NEAREST_ENTITY_XY_LIMIT: f32 = 40.0;
const NEAREST_ENTITY_MAX_DIST: f32 = 99_999.0;

/// Entity state snapshot passed into [`AasEntityManager::update_entity`]
/// (`bot_entitystate_t` from `code/botlib/botlib.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotEntityState {
    /// Entity type (`ET_*`).
    pub entity_type: i32,
    /// Entity flags.
    pub flags: i32,
    /// Current entity origin.
    pub origin: [f32; 3],
    /// Current entity model angles.
    pub angles: [f32; 3],
    /// Previous/lerp origin.
    pub old_origin: [f32; 3],
    /// Local bounding box minimums.
    pub mins: [f32; 3],
    /// Local bounding box maximums.
    pub maxs: [f32; 3],
    /// Ground entity number.
    pub ground_ent: i32,
    /// Solid interaction type (`SOLID_*`).
    pub solid: i32,
    /// Primary model index.
    pub model_index: i32,
    /// Secondary model index (weapons, CTF flags, etc.).
    pub model_index2: i32,
    /// Model animation frame number.
    pub frame: i32,
    /// Impulse event number.
    pub event: i32,
    /// Impulse event parameter.
    pub event_parm: i32,
    /// Powerup bit flags.
    pub powerups: i32,
    /// Active weapon index.
    pub weapon: i32,
    /// Legs animation index.
    pub legs_anim: i32,
    /// Torso animation index.
    pub torso_anim: i32,
}

/// Stored per-entity AAS info (`aas_entityinfo_t` from `code/botlib/be_aas.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AasEntityInfo {
    /// `true` if updated during the current frame.
    pub valid: bool,
    /// Entity type (`ET_*`).
    pub entity_type: i32,
    /// Entity flags.
    pub flags: i32,
    /// AAS timestamp of the last update.
    pub ltime: f32,
    /// Elapsed time between the previous and current update.
    pub update_time: f32,
    /// Entity slot index.
    pub number: usize,
    /// Current entity origin.
    pub origin: [f32; 3],
    /// Current entity model angles.
    pub angles: [f32; 3],
    /// Previous/lerp origin from the last state snapshot.
    pub old_origin: [f32; 3],
    /// Entity origin from the prior update (`lastvisorigin`).
    pub last_vis_origin: [f32; 3],
    /// Local bounding box minimums.
    pub mins: [f32; 3],
    /// Local bounding box maximums.
    pub maxs: [f32; 3],
    /// Ground entity number.
    pub ground_ent: i32,
    /// Solid interaction type (`SOLID_*`).
    pub solid: i32,
    /// Primary model index.
    pub model_index: i32,
    /// Secondary model index.
    pub model_index2: i32,
    /// Model animation frame number.
    pub frame: i32,
    /// Impulse event number.
    pub event: i32,
    /// Impulse event parameter.
    pub event_parm: i32,
    /// Powerup bit flags.
    pub powerups: i32,
    /// Active weapon index.
    pub weapon: i32,
    /// Legs animation index.
    pub legs_anim: i32,
    /// Torso animation index.
    pub torso_anim: i32,
}

/// Collision snapshot derived from an entity (`bsp_entdata_t` from `be_aas_def.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BspEntData {
    /// Entity origin.
    pub origin: [f32; 3],
    /// Entity angles.
    pub angles: [f32; 3],
    /// World-space bounding box minimums (`origin + mins`).
    pub abs_mins: [f32; 3],
    /// World-space bounding box maximums (`origin + maxs`).
    pub abs_maxs: [f32; 3],
    /// Solid interaction type (`SOLID_*`).
    pub solid: i32,
    /// BSP inline model number (`model_index - 1`).
    pub model_num: i32,
}

/// Error returned by [`AasEntityManager`] update operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntityError {
    /// Entity index is outside `0..max_entities` (`BLERR_INVALIDENTITYNUMBER`).
    InvalidEntityNumber {
        /// Requested entity index.
        ent_num: usize,
        /// Configured entity table capacity.
        max_entities: usize,
    },
}

impl fmt::Display for EntityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidEntityNumber {
                ent_num,
                max_entities,
            } => write!(
                formatter,
                "invalid entity number {ent_num} (max_entities = {max_entities})"
            ),
        }
    }
}

impl std::error::Error for EntityError {}

#[derive(Clone, Debug)]
struct EntitySlot {
    info: AasEntityInfo,
    areas: Vec<AreaId>,
    linked: bool,
}

/// Manages AAS entity info slots and bidirectional entity <-> area links.
///
/// Mirrors the entity table (`aasworld.entities`) and link tables
/// (`aasworld.arealinkedentities` / `ent->areas`) from `be_aas_entity.c` and
/// `be_aas_sample.c`.
#[derive(Clone, Debug)]
pub struct AasEntityManager {
    entities: Vec<EntitySlot>,
    area_entities: Vec<Vec<usize>>,
}

impl AasEntityManager {
    /// Create a new entity manager with `max_entities` entity slots and
    /// `num_areas` area link buckets (including dummy area `0`).
    ///
    /// All entity slots start invalid with `info.number = index`, matching
    /// `AAS_Setup` + `AAS_InvalidateEntities`.
    #[must_use]
    pub fn new(max_entities: usize, num_areas: usize) -> Self {
        let entities = (0..max_entities)
            .map(|number| EntitySlot {
                info: AasEntityInfo {
                    valid: false,
                    number,
                    ..AasEntityInfo::default()
                },
                areas: Vec::new(),
                linked: false,
            })
            .collect();
        let area_entities = vec![Vec::new(); num_areas];
        Self {
            entities,
            area_entities,
        }
    }

    /// Return the configured entity slot capacity (`aasworld.maxentities`).
    #[must_use]
    pub fn max_entities(&self) -> usize {
        self.entities.len()
    }

    /// Return the number of allocated area link buckets.
    #[must_use]
    pub fn num_areas(&self) -> usize {
        self.area_entities.len()
    }

    /// Update entity `ent_num` from `state` at timestamp `aas_time`, relinking
    /// into `world` areas when newly linked, moved, resized, or (for
    /// `SOLID_BSP`) rotated (`AAS_UpdateEntity`).
    ///
    /// For `SOLID_BSP`, uses `(state.mins, state.maxs)` directly; callers with
    /// access to BSP inline model bounds can use
    /// [`Self::update_entity_with_bsp_bounds`].
    ///
    /// # Errors
    ///
    /// Returns [`EntityError::InvalidEntityNumber`] if `ent_num >= max_entities`.
    pub fn update_entity(
        &mut self,
        world: &AasWorld,
        ent_num: usize,
        state: &BotEntityState,
        aas_time: f32,
    ) -> Result<(), EntityError> {
        self.update_entity_with_bsp_bounds(world, ent_num, state, aas_time, |_, _| {
            (state.mins, state.maxs)
        })
    }

    /// Update entity `ent_num` with a caller-supplied BSP inline model bounds
    /// lookup for `SOLID_BSP` entities (`AAS_BSPModelMinsMaxsOrigin`).
    ///
    /// # Errors
    ///
    /// Returns [`EntityError::InvalidEntityNumber`] if `ent_num >= max_entities`.
    pub fn update_entity_with_bsp_bounds<F>(
        &mut self,
        world: &AasWorld,
        ent_num: usize,
        state: &BotEntityState,
        aas_time: f32,
        bsp_model_bounds: F,
    ) -> Result<(), EntityError>
    where
        F: FnOnce(i32, [f32; 3]) -> ([f32; 3], [f32; 3]),
    {
        let max_entities = self.entities.len();
        let Some(ent) = self.entities.get_mut(ent_num) else {
            return Err(EntityError::InvalidEntityNumber {
                ent_num,
                max_entities,
            });
        };

        ent.info.update_time = aas_time - ent.info.ltime;
        ent.info.entity_type = state.entity_type;
        ent.info.flags = state.flags;
        ent.info.ltime = aas_time;
        ent.info.last_vis_origin = ent.info.origin;
        ent.info.old_origin = state.old_origin;
        ent.info.solid = state.solid;
        ent.info.ground_ent = state.ground_ent;
        ent.info.model_index = state.model_index;
        ent.info.model_index2 = state.model_index2;
        ent.info.frame = state.frame;
        ent.info.event = state.event;
        ent.info.event_parm = state.event_parm;
        ent.info.powerups = state.powerups;
        ent.info.weapon = state.weapon;
        ent.info.legs_anim = state.legs_anim;
        ent.info.torso_anim = state.torso_anim;
        ent.info.number = ent_num;
        ent.info.valid = true;

        let mut relink = !ent.linked;

        if ent.info.solid == SOLID_BSP {
            if !vector_equal(state.angles, ent.info.angles) {
                ent.info.angles = state.angles;
                relink = true;
            }
            let (bsp_mins, bsp_maxs) = bsp_model_bounds(ent.info.model_index, ent.info.angles);
            if !vector_equal(bsp_mins, ent.info.mins) || !vector_equal(bsp_maxs, ent.info.maxs) {
                ent.info.mins = bsp_mins;
                ent.info.maxs = bsp_maxs;
                relink = true;
            }
        } else if ent.info.solid == SOLID_BBOX {
            if !vector_equal(state.mins, ent.info.mins) || !vector_equal(state.maxs, ent.info.maxs)
            {
                ent.info.mins = state.mins;
                ent.info.maxs = state.maxs;
                relink = true;
            }
            ent.info.angles = state.angles;
        }

        if !vector_equal(state.origin, ent.info.origin) {
            ent.info.origin = state.origin;
            relink = true;
        }

        if relink {
            if ent_num == ENTITYNUM_WORLD {
                ent.linked = true;
            } else {
                let abs_mins = vector_add(&ent.info.mins, &ent.info.origin);
                let abs_maxs = vector_add(&ent.info.maxs, &ent.info.origin);
                self.link_client_bbox_internal(world, ent_num, abs_mins, abs_maxs, PRESENCE_NORMAL);
            }
        }

        Ok(())
    }

    /// Return stored entity info for `ent_num` (`AAS_EntityInfo`).
    #[must_use]
    pub fn entity_info(&self, ent_num: usize) -> Option<&AasEntityInfo> {
        self.entities.get(ent_num).map(|ent| &ent.info)
    }

    /// Return the origin of `ent_num` (`AAS_EntityOrigin`).
    #[must_use]
    pub fn entity_origin(&self, ent_num: usize) -> Option<[f32; 3]> {
        self.entities.get(ent_num).map(|ent| ent.info.origin)
    }

    /// Return the model index of `ent_num`, or `0` if out of range (`AAS_EntityModelindex`).
    #[must_use]
    pub fn entity_model_index(&self, ent_num: usize) -> i32 {
        self.entities
            .get(ent_num)
            .map_or(0, |ent| ent.info.model_index)
    }

    /// Return the entity type of `ent_num`, or `0` if out of range (`AAS_EntityType`).
    #[must_use]
    pub fn entity_type(&self, ent_num: usize) -> i32 {
        self.entities
            .get(ent_num)
            .map_or(0, |ent| ent.info.entity_type)
    }

    /// Return the model number (`model_index`) of `ent_num`, or `0` if out of
    /// range (`AAS_EntityModelNum`).
    #[must_use]
    pub fn entity_model_num(&self, ent_num: usize) -> i32 {
        self.entities
            .get(ent_num)
            .map_or(0, |ent| ent.info.model_index)
    }

    /// Return the origin of the first `ET_MOVER` entity matching `model_num`
    /// (`AAS_OriginOfMoverWithModelNum`).
    #[must_use]
    pub fn origin_of_mover_with_model_num(&self, model_num: i32) -> Option<[f32; 3]> {
        self.entities
            .iter()
            .find(|ent| ent.info.entity_type == ET_MOVER && ent.info.model_index == model_num)
            .map(|ent| ent.info.origin)
    }

    /// Return `(mins, maxs)` for `ent_num` (`AAS_EntitySize`).
    #[must_use]
    pub fn entity_size(&self, ent_num: usize) -> Option<([f32; 3], [f32; 3])> {
        self.entities
            .get(ent_num)
            .map(|ent| (ent.info.mins, ent.info.maxs))
    }

    /// Return collision data for `ent_num` (`AAS_EntityBSPData`).
    #[must_use]
    pub fn entity_bsp_data(&self, ent_num: usize) -> Option<BspEntData> {
        self.entities.get(ent_num).map(|ent| BspEntData {
            origin: ent.info.origin,
            angles: ent.info.angles,
            abs_mins: vector_add(&ent.info.origin, &ent.info.mins),
            abs_maxs: vector_add(&ent.info.origin, &ent.info.maxs),
            solid: ent.info.solid,
            model_num: ent.info.model_index.wrapping_sub(1),
        })
    }

    /// Find the closest entity with `model_index` within 40 units on both X and
    /// Y and distance `< 99999` (`AAS_NearestEntity`).
    #[must_use]
    pub fn nearest_entity(&self, origin: [f32; 3], model_index: i32) -> Option<usize> {
        let mut best_ent = None;
        let mut best_dist = NEAREST_ENTITY_MAX_DIST;
        for (ent_num, ent) in self.entities.iter().enumerate() {
            if ent.info.model_index != model_index {
                continue;
            }
            let dir = vector_subtract(&ent.info.origin, &origin);
            if dir[0].abs() < NEAREST_ENTITY_XY_LIMIT && dir[1].abs() < NEAREST_ENTITY_XY_LIMIT {
                let dist = vector_length(&dir);
                if dist < best_dist {
                    best_dist = dist;
                    best_ent = Some(ent_num);
                }
            }
        }
        best_ent
    }

    /// Return the next valid entity index strictly greater than `ent_num`
    /// (`AAS_NextEntity`).
    ///
    /// Pass `0` to begin iterating at entity `1`, matching the C pattern
    /// `for (ent = AAS_NextEntity(0); ent; ent = AAS_NextEntity(ent))`.
    #[must_use]
    pub fn next_entity(&self, ent_num: usize) -> Option<usize> {
        let start = ent_num.checked_add(1)?;
        let tail = self.entities.get(start..)?;
        tail.iter()
            .position(|ent| ent.info.valid)
            .map(|offset| start + offset)
    }

    /// Mark all entities invalid and reset each entity's `number` to its slot
    /// index (`AAS_InvalidateEntities`).
    pub fn invalidate_entities(&mut self) {
        for (number, ent) in self.entities.iter_mut().enumerate() {
            ent.info.valid = false;
            ent.info.number = number;
        }
    }

    /// Unlink every entity currently marked invalid (`AAS_UnlinkInvalidEntities`).
    pub fn unlink_invalid_entities(&mut self) {
        for ent_num in 0..self.entities.len() {
            if !self.entities[ent_num].info.valid {
                self.unlink_entity(ent_num);
            }
        }
    }

    /// Clear all entity-to-area and area-to-entity links (`AAS_ResetEntityLinks`).
    pub fn reset_entity_links(&mut self) {
        for ent in &mut self.entities {
            ent.areas.clear();
            ent.linked = false;
        }
        for bucket in &mut self.area_entities {
            bucket.clear();
        }
    }

    /// Expand `[abs_mins, abs_maxs]` by the client presence bounding box and
    /// link `ent_num` into every overlapping area in `world`
    /// (`AAS_LinkEntityClientBBox`).
    ///
    /// Replaces any existing area links for `ent_num`. Unknown `presence_type`
    /// values fall back to `PRESENCE_CROUCH` bounds, matching C
    /// `AAS_PresenceTypeBoundingBox`. Returns an empty `Vec` if `ent_num` is
    /// out of range.
    pub fn link_entity_client_bbox(
        &mut self,
        world: &AasWorld,
        ent_num: usize,
        abs_mins: [f32; 3],
        abs_maxs: [f32; 3],
        presence_type: i32,
    ) -> Vec<AreaId> {
        if ent_num >= self.entities.len() {
            return Vec::new();
        }
        self.link_client_bbox_internal(world, ent_num, abs_mins, abs_maxs, presence_type);
        self.entity_areas(ent_num).to_vec()
    }

    /// Link `ent_num` directly into every area of `world` overlapping
    /// `[abs_mins, abs_maxs]` without presence-box expansion
    /// (`AAS_AASLinkEntity`).
    ///
    /// Replaces any existing area links for `ent_num`. Returns an empty `Vec`
    /// if `ent_num` is out of range.
    pub fn aas_link_entity(
        &mut self,
        world: &AasWorld,
        ent_num: usize,
        abs_mins: [f32; 3],
        abs_maxs: [f32; 3],
    ) -> Vec<AreaId> {
        if ent_num >= self.entities.len() {
            return Vec::new();
        }
        self.link_bbox_internal(world, ent_num, abs_mins, abs_maxs);
        self.entity_areas(ent_num).to_vec()
    }

    /// Remove `ent_num` from all AAS areas it is currently linked into
    /// (`AAS_UnlinkFromAreas`).
    ///
    /// Out-of-range or already-unlinked entities are safely ignored.
    pub fn unlink_entity(&mut self, ent_num: usize) {
        let Some(slot) = self.entities.get_mut(ent_num) else {
            return;
        };
        for area in slot.areas.drain(..) {
            if let Some(bucket) = self.area_entities.get_mut(area.index()) {
                bucket.retain(|&linked_ent| linked_ent != ent_num);
            }
        }
        slot.linked = false;
    }

    /// Return the slice of AAS areas that `ent_num` is currently linked into,
    /// in C linked-list traversal order.
    #[must_use]
    pub fn entity_areas(&self, ent_num: usize) -> &[AreaId] {
        self.entities
            .get(ent_num)
            .map_or(&[], |ent| ent.areas.as_slice())
    }

    /// Return the slice of entity indices currently linked into `area`.
    #[must_use]
    pub fn entities_in_area(&self, area: AreaId) -> &[usize] {
        self.area_entities
            .get(area.index())
            .map_or(&[], Vec::as_slice)
    }

    /// Choose the best reachable area from a linked area list
    /// (`AAS_BestReachableLinkArea`).
    ///
    /// Prefers the first grounded (`AREA_GROUNDED`) or liquid/swim
    /// (`AREA_LIQUID`) area, falling back to the first area in `areas` if none
    /// match.
    #[must_use]
    pub fn best_reachable_link_area(world: &AasWorld, areas: &[AreaId]) -> Option<AreaId> {
        best_reachable_link_area(world, areas)
    }

    /// Choose the best reachable area among the areas linked to `ent_num`
    /// (`AAS_BestReachableEntityArea`).
    #[must_use]
    pub fn best_reachable_entity_area(&self, world: &AasWorld, ent_num: usize) -> Option<AreaId> {
        best_reachable_link_area(world, self.entity_areas(ent_num))
    }

    fn link_client_bbox_internal(
        &mut self,
        world: &AasWorld,
        ent_num: usize,
        abs_mins: [f32; 3],
        abs_maxs: [f32; 3],
        presence_type: i32,
    ) {
        let (mins, maxs) = AasWorld::presence_type_bounding_box(presence_type)
            .unwrap_or((CROUCH_FALLBACK_MINS, CROUCH_FALLBACK_MAXS));
        let new_abs_mins = vector_subtract(&abs_mins, &maxs);
        let new_abs_maxs = vector_subtract(&abs_maxs, &mins);
        self.link_bbox_internal(world, ent_num, new_abs_mins, new_abs_maxs);
    }

    fn link_bbox_internal(
        &mut self,
        world: &AasWorld,
        ent_num: usize,
        abs_mins: [f32; 3],
        abs_maxs: [f32; 3],
    ) {
        if ent_num >= self.entities.len() {
            return;
        }
        self.unlink_entity(ent_num);

        let areas = world.bbox_areas(abs_mins, abs_maxs, usize::MAX);
        if self.area_entities.len() < world.num_areas() {
            self.area_entities.resize_with(world.num_areas(), Vec::new);
        }
        for &area in &areas {
            if let Some(bucket) = self.area_entities.get_mut(area.index()) {
                bucket.push(ent_num);
            }
        }
        if let Some(slot) = self.entities.get_mut(ent_num) {
            slot.areas = areas;
            slot.linked = true;
        }
    }
}

/// Choose the best reachable area from a slice of linked areas
/// (`AAS_BestReachableLinkArea` from `code/botlib/be_aas_reach.c`).
///
/// First returns the first area where `world.area_grounded(area)` or
/// `world.area_swim(area)` holds. If none match, falls back to the first area
/// in `areas` (matching C's `if (link->areanum) return link->areanum;`), or
/// `None` if `areas` is empty.
#[must_use]
pub fn best_reachable_link_area(world: &AasWorld, areas: &[AreaId]) -> Option<AreaId> {
    if let Some(&preferred) = areas
        .iter()
        .find(|&&area| world.area_grounded(area) || world.area_swim(area))
    {
        return Some(preferred);
    }
    areas.first().copied()
}

#[expect(
    clippy::float_cmp,
    reason = "matches C VectorCompare exact per-component IEEE-754 equality"
)]
fn vector_equal(a: [f32; 3], b: [f32; 3]) -> bool {
    a[0] == b[0] && a[1] == b[1] && a[2] == b[2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aas_data::{
        AasArea, AasAreaSettings, AasBBox, AasCluster, AasData, AasEdge, AasFace, AasNode,
        AasPlane, AasPortal, AasReachability,
    };
    use crate::aas_file::AAS_VERSION;
    use crate::aas_world::{AREA_GROUNDED, AREA_LIQUID, PRESENCE_CROUCH, PRESENCE_NONE};

    fn two_area_world() -> AasWorld {
        // Node 1: z > 0 -> Node 2, z <= 0 -> solid leaf 0
        // Node 2: x > 0 -> Area 1 (grounded), x <= 0 -> Area 2 (air/non-grounded)
        let data = AasData {
            version: AAS_VERSION,
            bsp_checksum: 0,
            bboxes: vec![AasBBox::default()],
            vertices: vec![[0.0, 0.0, 0.0]],
            planes: vec![
                AasPlane {
                    normal: [0.0, 0.0, 1.0],
                    dist: 0.0,
                    plane_type: 2,
                },
                AasPlane {
                    normal: [1.0, 0.0, 0.0],
                    dist: 0.0,
                    plane_type: 0,
                },
            ],
            edges: vec![AasEdge::default()],
            edge_index: vec![0],
            faces: vec![AasFace::default()],
            face_index: vec![0],
            areas: vec![
                AasArea::default(),
                AasArea {
                    area_num: 1,
                    num_faces: 0,
                    first_face: 0,
                    mins: [0.0, -100.0, 0.0],
                    maxs: [100.0, 100.0, 100.0],
                    center: [50.0, 0.0, 50.0],
                },
                AasArea {
                    area_num: 2,
                    num_faces: 0,
                    first_face: 0,
                    mins: [-100.0, -100.0, 0.0],
                    maxs: [0.0, 100.0, 100.0],
                    center: [-50.0, 0.0, 50.0],
                },
            ],
            area_settings: vec![
                AasAreaSettings::default(),
                AasAreaSettings {
                    contents: 0,
                    area_flags: AREA_GROUNDED,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 0,
                    num_reachable_areas: 0,
                    first_reachable_area: 0,
                },
                AasAreaSettings {
                    contents: 0,
                    area_flags: AREA_LIQUID,
                    presence_type: PRESENCE_NORMAL | PRESENCE_CROUCH,
                    cluster: 1,
                    cluster_area_num: 1,
                    num_reachable_areas: 0,
                    first_reachable_area: 0,
                },
            ],
            reachability: vec![AasReachability::default()],
            nodes: vec![
                AasNode::default(),
                AasNode {
                    plane_num: 0,
                    children: [2, 0],
                },
                AasNode {
                    plane_num: 1,
                    children: [-1, -2],
                },
            ],
            portals: vec![AasPortal::default()],
            portal_index: Vec::new(),
            clusters: vec![
                AasCluster::default(),
                AasCluster {
                    num_areas: 2,
                    num_reachability_areas: 2,
                    num_portals: 0,
                    first_portal: 0,
                },
            ],
        };
        AasWorld::from_data(data)
            .unwrap_or_else(|err| panic!("synthetic two-area world is valid: {err}"))
    }

    #[test]
    fn entitynum_world_matches_qcommon_max_gentities_minus_two() {
        assert_eq!(
            i32::try_from(ENTITYNUM_WORLD),
            Ok(ioq3_qcommon::entity_state::MAX_GENTITIES - 2),
            "ENTITYNUM_WORLD must match MAX_GENTITIES - 2"
        );
    }

    #[test]
    fn vector_equal_handles_signed_zero_and_nan_like_c() {
        assert!(
            vector_equal([0.0, -0.0, 1.0], [-0.0, 0.0, 1.0]),
            "-0.0 and +0.0 compare equal in C VectorCompare"
        );
        assert!(
            !vector_equal([f32::NAN, 0.0, 0.0], [f32::NAN, 0.0, 0.0]),
            "NaN compares unequal to itself"
        );
    }

    #[test]
    fn stationary_bbox_update_preserves_linked_state_without_relinking() {
        let world = two_area_world();
        let mut mgr = AasEntityManager::new(8, world.num_areas());
        let state = BotEntityState {
            solid: SOLID_BBOX,
            origin: [50.0, 0.0, 50.0],
            mins: [-10.0, -10.0, -10.0],
            maxs: [10.0, 10.0, 10.0],
            angles: [0.0, 0.0, 0.0],
            ..BotEntityState::default()
        };
        assert_eq!(
            mgr.update_entity(&world, 1, &state, 1.0),
            Ok(()),
            "initial update succeeds"
        );
        assert!(
            mgr.entities[1].linked,
            "entity should be marked linked after initial update"
        );
        let Some(a1) = world.area_id(1) else {
            panic!("area 1 must exist");
        };
        assert_eq!(
            mgr.entity_areas(1),
            &[a1],
            "entity 1 should link into area 1"
        );

        // Manually clear bucket behind the manager's back to prove a stationary
        // SOLID_BBOX angle-only update does NOT trigger relink.
        mgr.area_entities[a1.index()].clear();
        let rotated = BotEntityState {
            angles: [0.0, 90.0, 0.0],
            ..state
        };
        assert_eq!(
            mgr.update_entity(&world, 1, &rotated, 2.0),
            Ok(()),
            "second update succeeds"
        );
        assert!(
            mgr.entities_in_area(a1).is_empty(),
            "SOLID_BBOX angle change alone must not trigger relink"
        );
        assert_eq!(
            mgr.entity_info(1).map(|info| info.angles),
            Some([0.0, 90.0, 0.0]),
            "SOLID_BBOX still updates stored angles"
        );
    }

    #[test]
    fn unknown_presence_type_falls_back_to_crouch_bounds() {
        let world = two_area_world();
        let mut mgr = AasEntityManager::new(8, world.num_areas());
        let fallback = mgr.link_entity_client_bbox(
            &world,
            1,
            [50.0, 0.0, 16.0],
            [50.0, 0.0, 16.0],
            PRESENCE_NONE,
        );
        let crouch = mgr.link_entity_client_bbox(
            &world,
            2,
            [50.0, 0.0, 16.0],
            [50.0, 0.0, 16.0],
            PRESENCE_CROUCH,
        );
        assert_eq!(
            fallback, crouch,
            "unknown presence type should use crouch fallback bounds like C"
        );
    }
}
