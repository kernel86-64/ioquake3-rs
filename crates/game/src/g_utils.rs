//! Game entity utilities ported from `code/game/g_utils.c`.

use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::q_math::{angle_vectors, q_rand};

use crate::bg_misc::TR_STATIONARY;
use crate::g_mover::MoverState;

const MAX_CHOICES: usize = 32;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C vtos casts vec3 components to int"
)]
fn float_to_int(value: f32) -> i32 {
    value as i32
}

/// Server game entity (`gentity_t` core data fields).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GEntity {
    /// Networked entity state (`s`).
    pub s: EntityState,
    /// Whether this entity slot is active (`inuse`).
    pub inuse: bool,
    /// Entity classname (`classname`).
    pub classname: String,
    /// Editor spawnflags (`spawnflags`).
    pub spawnflags: i32,
    /// `FL_*` entity flags (`flags`).
    pub flags: i32,
    /// Primary model name (`model`).
    pub model: String,
    /// Secondary model name (`model2`).
    pub model2: String,
    /// Spawn/editor origin (`s.origin`).
    pub origin: [f32; 3],
    /// Current world origin (`r.currentOrigin`).
    pub current_origin: [f32; 3],
    /// Current world angles (`r.currentAngles`).
    pub current_angles: [f32; 3],
    /// Bounding box minimum (`r.mins`).
    pub mins: [f32; 3],
    /// Bounding box maximum (`r.maxs`).
    pub maxs: [f32; 3],
    /// Spawn/editor angles (`s.angles`).
    pub angles: [f32; 3],
    /// Target name to fire (`target`).
    pub target: String,
    /// Targetname to match (`targetname`).
    pub targetname: String,
    /// Mover/entity team (`team`).
    pub team: String,
    /// Entity message (`message`).
    pub message: String,
    /// Original shader name for remapping (`targetShaderName`).
    pub target_shader_name: String,
    /// Replacement shader name (`targetShaderNewName`).
    pub target_shader_new_name: String,
    /// Movement speed (`speed`).
    pub speed: f32,
    /// Wait time (`wait`).
    pub wait: f32,
    /// Random variance (`random`).
    pub random: f32,
    /// Health (`health`).
    pub health: i32,
    /// Whether the entity can take damage (`takedamage`).
    pub takedamage: bool,
    /// Damage inflicted (`dmg` / `damage`).
    pub damage: i32,
    /// Generic count (`count`).
    pub count: i32,
    /// Binary mover state (`moverState`).
    pub mover_state: MoverState,
    /// Mover rest position (`pos1`).
    pub pos1: [f32; 3],
    /// Mover activated position (`pos2`).
    pub pos2: [f32; 3],
    /// Movement direction (`movedir`).
    pub movedir: [f32; 3],
    /// Next think timestamp in milliseconds (`nextthink`).
    pub nextthink: i32,
    /// Index into `bg_misc::bg_itemlist()` if this entity is an item.
    pub item_index: Option<usize>,
    /// Item bounce factor (`physicsBounce`).
    pub physics_bounce: f32,
}

/// `G_SetMovedir`: converts editor `angles` (including `-1` up and `-2` down
/// sentinels) into a unit `movedir` vector and clears `angles`.
#[must_use]
pub fn set_movedir(angles: &mut [f32; 3]) -> [f32; 3] {
    #[expect(
        clippy::float_cmp,
        reason = "exact match for C VectorCompare against sentinel angles -1/-2"
    )]
    let movedir = if *angles == [0.0, -1.0, 0.0] {
        [0.0, 0.0, 1.0]
    } else if *angles == [0.0, -2.0, 0.0] {
        [0.0, 0.0, -1.0]
    } else {
        let (forward, _, _) = angle_vectors(angles);
        forward
    };
    *angles = [0.0, 0.0, 0.0];
    movedir
}

/// `vtos`: formats a 3D vector as `"(x y z)"` with integer-truncated components.
#[must_use]
pub fn vtos(v: [f32; 3]) -> String {
    format!(
        "({} {} {})",
        float_to_int(v[0]),
        float_to_int(v[1]),
        float_to_int(v[2])
    )
}

/// `G_SetOrigin`: sets an entity's stationary trajectory and origin fields.
pub fn set_origin(ent: &mut GEntity, origin: [f32; 3]) {
    ent.s.pos.tr_base = origin;
    ent.s.pos.tr_type = TR_STATIONARY;
    ent.s.pos.tr_time = 0;
    ent.s.pos.tr_duration = 0;
    ent.s.pos.tr_delta = [0.0; 3];
    ent.origin = origin;
    ent.s.origin = origin;
    ent.current_origin = origin;
}

/// Searches `entities` from `start_index` for the next active entity whose
/// `targetname` matches case-insensitively (`G_Find` on `targetname`).
#[must_use]
pub fn find_by_targetname(
    entities: &[GEntity],
    targetname: &str,
    start_index: usize,
) -> Option<usize> {
    if targetname.is_empty() {
        return None;
    }
    entities
        .iter()
        .enumerate()
        .skip(start_index)
        .find(|(_, ent)| ent.inuse && ent.targetname.eq_ignore_ascii_case(targetname))
        .map(|(idx, _)| idx)
}

/// `G_PickTarget`: selects a random active entity matching `targetname` using
/// `prng_seed`.
pub fn pick_target(entities: &[GEntity], targetname: &str, prng_seed: &mut i32) -> Option<usize> {
    if targetname.is_empty() {
        return None;
    }
    let mut choices = Vec::with_capacity(MAX_CHOICES);
    let mut cursor = 0;
    while choices.len() < MAX_CHOICES {
        let Some(found) = find_by_targetname(entities, targetname, cursor) else {
            break;
        };
        choices.push(found);
        cursor = found + 1;
    }
    if choices.is_empty() {
        return None;
    }
    let r = q_rand(prng_seed).unsigned_abs();
    let idx = usize::try_from(r).unwrap_or(0) % choices.len();
    choices.get(idx).copied()
}
