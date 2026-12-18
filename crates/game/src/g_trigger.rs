//! Trigger entities (jump pads, pushers, teleporters, hurt volumes, repeatable
//! triggers, and timers) ported from `code/game/g_trigger.c` and
//! `TeleportPlayer` from `code/game/g_misc.c`.

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, q_crandom, vector_add, vector_normalize, vector_scale, vector_subtract,
};

use crate::bg_misc::bg_touch_jump_pad;
use crate::bg_public::{
    EF_TELEPORT_BIT, ET_PUSH_TRIGGER, ET_TELEPORT_TRIGGER, EV_PLAYER_TELEPORT_IN,
    EV_PLAYER_TELEPORT_OUT, MOD_TRIGGER_HURT, PM_DEAD, PM_NORMAL, PMF_TIME_KNOCKBACK, PW_FLIGHT,
    TEAM_BLUE, TEAM_RED, TEAM_SPECTATOR,
};
use crate::g_spawn::{SpawnVars, spawn_float, spawn_int, spawn_string, spawn_vector};
use crate::g_utils::{GEntity, find_by_targetname, pick_target, set_movedir};

/// Server game frame step in milliseconds (`FRAMETIME`).
pub const FRAMETIME: i32 = 100;
/// Trigger brush contents mask (`CONTENTS_TRIGGER`).
pub const CONTENTS_TRIGGER: i32 = 0x4000_0000;
/// Server flag: omit entity from client snapshots (`SVF_NOCLIENT`).
pub const SVF_NOCLIENT: i32 = 0x0000_0001;
/// Damage flag bypassing armor, shields, invulnerability, and godmode (`DAMAGE_NO_PROTECTION`).
pub const DAMAGE_NO_PROTECTION: i32 = 0x0000_0008;

/// Forward launch speed applied by `TeleportPlayer` (`400` u/s).
pub const TELEPORT_PUSH_SPEED: f32 = 400.0;
/// Air-control hold duration applied by `TeleportPlayer` (`160` ms).
pub const TELEPORT_HOLD_TIME_MS: i32 = 160;
/// Sentinel pitch threshold in `TeleportPlayer` that preserves player angles/velocity.
pub const TELEPORT_NO_ANGLES_THRESHOLD: f32 = 999_999.0;

/// Default launch speed for `target_push` (`1000` u/s).
pub const TARGET_PUSH_DEFAULT_SPEED: f32 = 1000.0;
/// Debounce window between `target_push` wind/bounce sounds (`1500` ms).
pub const FLY_SOUND_DEBOUNCE_MS: i32 = 1500;
/// Initial fire delay for `trigger_always` (`300` ms).
pub const TRIGGER_ALWAYS_DELAY_MS: i32 = 300;
/// Default damage per tick for `trigger_hurt` (`5`).
pub const TRIGGER_HURT_DEFAULT_DAMAGE: i32 = 5;
/// Damage cooldown interval when `trigger_hurt` has `SLOW` spawnflag (`1000` ms).
pub const TRIGGER_HURT_SLOW_INTERVAL_MS: i32 = 1000;

/// `trigger_multiple` spawnflag: only red-team players can activate (`RED_ONLY`).
pub const TRIGGER_MULTIPLE_RED_ONLY: i32 = 1;
/// `trigger_multiple` spawnflag: only blue-team players can activate (`BLUE_ONLY`).
pub const TRIGGER_MULTIPLE_BLUE_ONLY: i32 = 2;

/// `target_push` spawnflag: play bouncepad sound instead of windfly (`bouncepad`).
pub const TARGET_PUSH_BOUNCEPAD: i32 = 1;

/// `trigger_teleport` spawnflag: only spectators can use this teleporter (`SPECTATOR`).
pub const TRIGGER_TELEPORT_SPECTATOR: i32 = 1;

/// `trigger_hurt` spawnflag: starts unlinked/disabled until used (`START_OFF`).
pub const TRIGGER_HURT_START_OFF: i32 = 1;
/// `trigger_hurt` spawnflag: suppress shock sound (`SILENT`).
pub const TRIGGER_HURT_SILENT: i32 = 4;
/// `trigger_hurt` spawnflag: inflict `DAMAGE_NO_PROTECTION` (`NO_PROTECTION`).
pub const TRIGGER_HURT_NO_PROTECTION: i32 = 8;
/// `trigger_hurt` spawnflag: damage once per second instead of every frame (`SLOW`).
pub const TRIGGER_HURT_SLOW: i32 = 16;

/// `func_timer` spawnflag: start firing immediately after spawn (`START_ON`).
pub const FUNC_TIMER_START_ON: i32 = 1;

/// Sound precached for `trigger_push`, `trigger_teleport`, and bouncepad `target_push`.
pub const JUMPPAD_SOUND: &str = "sound/world/jumppad.wav";
/// Default wind-tunnel sound for `target_push`.
pub const WINDFLY_SOUND: &str = "sound/misc/windfly.wav";
/// Default shock sound for `trigger_hurt`.
pub const ELECTRO_SOUND: &str = "sound/world/electro.wav";

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C promotes FRAMETIME and integer delays to float"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C truncates float ms delays when assigning to int nextthink"
)]
fn float_to_int(value: f32) -> i32 {
    value as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C AimAtTarget computes sqrt(double) and stores back to float"
)]
fn sqrt_f64_to_f32(value: f64) -> f32 {
    value.sqrt() as f32
}

/// C `ANGLE2SHORT` macro: encodes a degree angle into the 16-bit signed short
/// wire representation masked to `0..=65535`.
#[must_use]
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C macro ANGLE2SHORT((int)((x)*65536/360) & 65535)"
)]
pub fn angle_to_short(angle: f32) -> i32 {
    ((angle * 65536.0_f32 / 360.0_f32) as i32) & 65535
}

/// Parses an inline BSP brush model string (`"*N"`) into its submodel index.
#[must_use]
pub fn parse_brush_model_index(model: &str) -> Option<usize> {
    let rest = model.strip_prefix('*')?;
    rest.parse::<usize>().ok()
}

/// Applies inline BSP submodel bounds (`mins`/`maxs`) and `s.modelindex` to
/// `ent` when `ent.model` names a valid `"*N"` submodel in `clip_map`.
/// Returns `true` if bounds were applied.
pub fn apply_brush_model_bounds(ent: &mut GEntity, clip_map: &ClipMap) -> bool {
    let Some(model_idx) = parse_brush_model_index(&ent.model) else {
        return false;
    };
    let Some(cmodel) = clip_map.models.get(model_idx) else {
        return false;
    };
    ent.mins = cmodel.mins;
    ent.maxs = cmodel.maxs;
    ent.s.modelindex = i32::try_from(model_idx).unwrap_or(0);
    true
}

/// Computes world-space `(absmin, absmax)` from `ent.current_origin` plus
/// `ent.mins` / `ent.maxs`.
#[must_use]
pub fn entity_abs_bounds(ent: &GEntity) -> ([f32; 3], [f32; 3]) {
    (
        vector_add(&ent.current_origin, &ent.mins),
        vector_add(&ent.current_origin, &ent.maxs),
    )
}

/// Collects indices of all active entities whose `targetname` matches `target`
/// case-insensitively (`G_UseTargets` lookup).
#[must_use]
pub fn resolve_targets(entities: &[GEntity], target: &str) -> Vec<usize> {
    if target.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut cursor = 0;
    while let Some(found) = find_by_targetname(entities, target, cursor) {
        matches.push(found);
        cursor = found + 1;
    }
    matches
}

/// `InitTrigger`: converts non-zero `angles` into `movedir` and loads inline
/// brush model bounds from `clip_map` when available.
pub fn init_trigger(ent: &mut GEntity, clip_map: Option<&ClipMap>) {
    if ent.s.angles != [0.0, 0.0, 0.0] {
        ent.movedir = set_movedir(&mut ent.s.angles);
        ent.angles = ent.s.angles;
    }
    if let Some(cm) = clip_map {
        let _ = apply_brush_model_bounds(ent, cm);
    }
}

/// `SP_trigger_push` initialization: configures `ET_PUSH_TRIGGER`, brush
/// bounds, and schedules `AimAtTarget` for `level_time + FRAMETIME`.
pub fn init_trigger_push(ent: &mut GEntity, clip_map: Option<&ClipMap>, level_time: i32) {
    init_trigger(ent, clip_map);
    ent.s.e_type = ET_PUSH_TRIGGER;
    ent.nextthink = level_time.wrapping_add(FRAMETIME);
}

/// `SP_target_push` initialization: sets default speed (`1000`), directional
/// launch velocity in `s.origin2`, and schedules `AimAtTarget` when targeted.
pub fn init_target_push(ent: &mut GEntity, level_time: i32) {
    if ent.speed == 0.0 {
        ent.speed = TARGET_PUSH_DEFAULT_SPEED;
    }
    let movedir = set_movedir(&mut ent.s.angles);
    ent.angles = ent.s.angles;
    ent.s.origin2 = vector_scale(&movedir, ent.speed);

    if !ent.target.is_empty() {
        ent.mins = [0.0; 3];
        ent.maxs = [0.0; 3];
        ent.current_origin = ent.s.origin;
        ent.nextthink = level_time.wrapping_add(FRAMETIME);
    }
}

/// `SP_trigger_teleport` initialization: configures `ET_TELEPORT_TRIGGER` and
/// brush bounds.
pub fn init_trigger_teleport(ent: &mut GEntity, clip_map: Option<&ClipMap>) {
    init_trigger(ent, clip_map);
    ent.s.e_type = ET_TELEPORT_TRIGGER;
}

/// `SP_trigger_hurt` initialization: configures brush bounds and default damage
/// (`5`), returning the initial [`TriggerHurtState`].
pub fn init_trigger_hurt(ent: &mut GEntity, clip_map: Option<&ClipMap>) -> TriggerHurtState {
    init_trigger(ent, clip_map);
    if ent.damage == 0 {
        ent.damage = TRIGGER_HURT_DEFAULT_DAMAGE;
    }
    TriggerHurtState::from_entity(ent)
}

/// `SP_trigger_multiple` initialization: parses `wait` (default `0.5`) and
/// `random` (default `0`), enforces the C `random >= wait` adjustment, and
/// initializes brush bounds.
pub fn init_trigger_multiple(ent: &mut GEntity, vars: &SpawnVars, clip_map: Option<&ClipMap>) {
    let (wait, _) = spawn_float(vars, "wait", "0.5");
    let (random, _) = spawn_float(vars, "random", "0");
    ent.wait = wait;
    ent.random = random;

    if ent.random >= ent.wait && ent.wait >= 0.0 {
        ent.random = ent.wait - int_to_float(FRAMETIME);
    }

    init_trigger(ent, clip_map);
}

/// `SP_trigger_always` initialization: schedules firing at `level_time + 300`.
pub fn init_trigger_always(ent: &mut GEntity, level_time: i32) {
    ent.nextthink = level_time.wrapping_add(TRIGGER_ALWAYS_DELAY_MS);
}

/// `trigger_always_think`: frees the trigger and returns its target name.
pub fn trigger_always_think(ent: &mut GEntity) -> String {
    ent.inuse = false;
    ent.nextthink = 0;
    ent.target.clone()
}

/// `SP_func_timer` initialization: parses `random` (default `1`) and `wait`
/// (default `1`), applies the C `random >= wait` check, and schedules the
/// first tick at `level_time + FRAMETIME` if `FUNC_TIMER_START_ON` is set.
pub fn init_func_timer(ent: &mut GEntity, vars: &SpawnVars, level_time: i32) {
    let (random, _) = spawn_float(vars, "random", "1");
    let (wait, _) = spawn_float(vars, "wait", "1");
    ent.random = random;
    ent.wait = wait;

    if ent.random >= ent.wait {
        ent.random = ent.wait - int_to_float(FRAMETIME);
    }

    if (ent.spawnflags & FUNC_TIMER_START_ON) != 0 {
        ent.nextthink = level_time.wrapping_add(FRAMETIME);
    } else {
        ent.nextthink = 0;
    }
}

/// Spawns any recognized trigger or timer entity from `vars` (`trigger_push`,
/// `target_push`, `trigger_teleport`, `trigger_hurt`, `trigger_multiple`,
/// `trigger_always`, `func_timer`), applying brush bounds from `clip_map`.
#[must_use]
pub fn spawn_trigger_entity(
    vars: &SpawnVars,
    clip_map: Option<&ClipMap>,
    level_time: i32,
) -> Option<GEntity> {
    let (classname, present) = spawn_string(vars, "classname", "");
    if !present {
        return None;
    }

    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let (mut angles, has_angles) = spawn_vector(vars, "angles", "0 0 0");
    if !has_angles {
        let (yaw, has_angle) = spawn_float(vars, "angle", "0");
        if has_angle {
            angles = [0.0, yaw, 0.0];
        }
    }
    let (model, _) = spawn_string(vars, "model", "");
    let (target, _) = spawn_string(vars, "target", "");
    let (targetname, _) = spawn_string(vars, "targetname", "");
    let (spawnflags, _) = spawn_int(vars, "spawnflags", "0");
    let (speed, _) = spawn_float(vars, "speed", "0");
    let (wait, _) = spawn_float(vars, "wait", "0");
    let (random, _) = spawn_float(vars, "random", "0");
    let (damage, _) = spawn_int(vars, "dmg", "0");

    let mut ent = GEntity {
        inuse: true,
        classname: classname.to_owned(),
        spawnflags,
        model: model.to_owned(),
        origin,
        current_origin: origin,
        angles,
        current_angles: angles,
        target: target.to_owned(),
        targetname: targetname.to_owned(),
        speed,
        wait,
        random,
        damage,
        ..GEntity::default()
    };
    ent.s.origin = origin;
    ent.s.pos.tr_base = origin;
    ent.s.angles = angles;
    ent.s.apos.tr_base = angles;

    match classname {
        "trigger_push" => init_trigger_push(&mut ent, clip_map, level_time),
        "target_push" => init_target_push(&mut ent, level_time),
        "trigger_teleport" => init_trigger_teleport(&mut ent, clip_map),
        "trigger_hurt" => {
            let _ = init_trigger_hurt(&mut ent, clip_map);
        }
        "trigger_multiple" => init_trigger_multiple(&mut ent, vars, clip_map),
        "trigger_always" => init_trigger_always(&mut ent, level_time),
        "func_timer" => init_func_timer(&mut ent, vars, level_time),
        _ => return None,
    }

    Some(ent)
}

/// Computes the Quake 3 jump-pad ballistic launch velocity from `origin` to
/// apex `target_origin` under downward acceleration `gravity` (`AimAtTarget`):
///
/// - `height = target_origin[2] - origin[2]`
/// - `time = sqrt(height / (0.5 * gravity))`
/// - horizontal velocity = `(target_xy - origin_xy) / time`
/// - vertical velocity = `time * gravity`
///
/// Returns `None` if `height <= 0`, `gravity <= 0`, or the resulting flight
/// time is zero or non-finite.
#[must_use]
pub fn compute_jump_pad_velocity(
    origin: [f32; 3],
    target_origin: [f32; 3],
    gravity: f32,
) -> Option<[f32; 3]> {
    let height = target_origin[2] - origin[2];
    if height <= 0.0 || gravity <= 0.0 || !height.is_finite() || !gravity.is_finite() {
        return None;
    }

    let time = sqrt_f64_to_f32(f64::from(height) / (0.5_f64 * f64::from(gravity)));
    if time <= 0.0 || !time.is_finite() {
        return None;
    }

    let mut push = vector_subtract(&target_origin, &origin);
    push[2] = 0.0;
    let dist = vector_normalize(&mut push);

    let forward = dist / time;
    let mut velocity = vector_scale(&push, forward);
    velocity[2] = time * gravity;

    if velocity.iter().all(|v| v.is_finite()) {
        Some(velocity)
    } else {
        None
    }
}

/// `AimAtTarget`: resolves `entities[self_index].target` via `pick_target`,
/// computes the parabolic launch velocity from the trigger's bounding-box
/// midpoint to the target apex, and stores it in `s.origin2`.
///
/// If no target exists or the trajectory is degenerate, frees the trigger
/// (`inuse = false`) and returns `None`, matching `G_FreeEntity(self)`.
pub fn aim_at_target(
    entities: &mut [GEntity],
    self_index: usize,
    gravity: f32,
    prng_seed: &mut i32,
) -> Option<[f32; 3]> {
    let (target_name, absmin, absmax) = {
        let self_ent = entities.get(self_index)?;
        let (absmin, absmax) = entity_abs_bounds(self_ent);
        (self_ent.target.clone(), absmin, absmax)
    };

    let origin = vector_scale(&vector_add(&absmin, &absmax), 0.5);

    let Some(target_idx) = pick_target(entities, &target_name, prng_seed) else {
        if let Some(self_ent) = entities.get_mut(self_index) {
            self_ent.inuse = false;
        }
        return None;
    };

    let target_origin = entities.get(target_idx)?.s.origin;
    let Some(velocity) = compute_jump_pad_velocity(origin, target_origin, gravity) else {
        if let Some(self_ent) = entities.get_mut(self_index) {
            self_ent.inuse = false;
        }
        return None;
    };

    if let Some(self_ent) = entities.get_mut(self_index) {
        self_ent.s.origin2 = velocity;
    }
    Some(velocity)
}

/// Whether touching a `trigger_push` emitted a new `EV_JUMP_PAD` event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpPadEventStatus {
    /// First touch of this jump pad: `EV_JUMP_PAD` was queued on `ps`.
    Emitted,
    /// Player already touched this same jump pad (`ps.jumppad_ent == trigger.s.number`).
    SuppressedSamePad,
}

/// Result returned by [`trigger_push_touch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TriggerPushOutcome {
    /// Player was not eligible (not `PM_NORMAL` or holding `PW_FLIGHT`).
    Ignored,
    /// Player was launched with `velocity` via `BG_TouchJumpPad`.
    Pushed {
        /// Applied launch velocity (`trigger.s.origin2`).
        velocity: [f32; 3],
        /// Whether `EV_JUMP_PAD` was emitted on this touch.
        event_status: JumpPadEventStatus,
    },
}

/// `trigger_push_touch`: launches a normal, non-flying player with
/// `trigger.s.origin2` via [`bg_touch_jump_pad`].
pub fn trigger_push_touch(trigger: &GEntity, ps: &mut PlayerState) -> TriggerPushOutcome {
    if ps.pm_type != PM_NORMAL || ps.powerups.get(PW_FLIGHT).copied().unwrap_or(0) != 0 {
        return TriggerPushOutcome::Ignored;
    }
    let seq_before = ps.event_sequence;
    bg_touch_jump_pad(ps, &trigger.s);
    let event_status = if ps.event_sequence == seq_before {
        JumpPadEventStatus::SuppressedSamePad
    } else {
        JumpPadEventStatus::Emitted
    };
    TriggerPushOutcome::Pushed {
        velocity: ps.velocity,
        event_status,
    }
}

/// Result returned by [`target_push_use`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TargetPushOutcome {
    /// Activator was not eligible (not `PM_NORMAL` or holding `PW_FLIGHT`).
    Ignored,
    /// Activator's velocity was set to `trigger.s.origin2`.
    Pushed {
        /// Applied velocity (`trigger.s.origin2`).
        velocity: [f32; 3],
        /// Sound path to play if the 1.5-second debounce timer elapsed.
        sound: Option<&'static str>,
    },
}

/// `Use_target_push`: sets `ps.velocity = trigger.s.origin2` for normal,
/// non-flying players and plays the bouncepad or windfly sound every 1.5 s.
pub fn target_push_use(
    trigger: &GEntity,
    ps: &mut PlayerState,
    fly_sound_debounce_time: &mut i32,
    level_time: i32,
) -> TargetPushOutcome {
    if ps.pm_type != PM_NORMAL || ps.powerups.get(PW_FLIGHT).copied().unwrap_or(0) != 0 {
        return TargetPushOutcome::Ignored;
    }

    ps.velocity = trigger.s.origin2;

    let sound = if *fly_sound_debounce_time < level_time {
        *fly_sound_debounce_time = level_time.wrapping_add(FLY_SOUND_DEBOUNCE_MS);
        if (trigger.spawnflags & TARGET_PUSH_BOUNCEPAD) != 0 {
            Some(JUMPPAD_SOUND)
        } else {
            Some(WINDFLY_SOUND)
        }
    } else {
        None
    };

    TargetPushOutcome::Pushed {
        velocity: ps.velocity,
        sound,
    }
}

/// `SetClientViewAngle`: sets `ps.viewangles` to `angles` and updates
/// `ps.delta_angles` relative to the client's last `cmd_angles`.
pub fn set_client_view_angle(ps: &mut PlayerState, cmd_angles: [i32; 3], angles: [f32; 3]) {
    for i in 0..3 {
        let cmd_angle = angle_to_short(angles[i]);
        ps.delta_angles[i] = cmd_angle.wrapping_sub(cmd_angles[i]);
    }
    ps.viewangles = angles;
}

/// Visual and telefrag side effects emitted by [`teleport_player`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeleportEffects {
    /// Active player teleport: emit `EV_PLAYER_TELEPORT_OUT` at source,
    /// `EV_PLAYER_TELEPORT_IN` at destination, and run `G_KillBox`.
    Standard {
        /// Temp entity event at the departure origin (`EV_PLAYER_TELEPORT_OUT`).
        out_event: i32,
        /// Temp entity event at the arrival origin (`EV_PLAYER_TELEPORT_IN`).
        in_event: i32,
    },
    /// Spectator teleport: silent, no temp entities, and no `G_KillBox`.
    SpectatorSilent,
}

/// Result returned by [`teleport_player`] and [`trigger_teleport_touch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TeleportOutcome {
    /// Destination entity index when resolved via [`trigger_teleport_touch`].
    pub dest_entity_index: Option<usize>,
    /// Player origin before teleporting.
    pub source_origin: [f32; 3],
    /// Landed player origin (`dest_origin` with `z + 1.0`).
    pub destination_origin: [f32; 3],
    /// Final player view angles.
    pub viewangles: [f32; 3],
    /// Final player velocity (`400.0` forward unless `noAngles` sentinel set).
    pub velocity: [f32; 3],
    /// Teleport effects and killbox policy.
    pub effects: TeleportEffects,
}

/// `TeleportPlayer`: relocates `ps` to `dest_origin` (`z + 1`), applies the
/// `400` u/s forward push, `160` ms `PMF_TIME_KNOCKBACK` hold time, and view
/// angles (unless `dest_angles[0] > 999999.0`), and toggles `EF_TELEPORT_BIT`.
pub fn teleport_player(
    ps: &mut PlayerState,
    cmd_angles: [i32; 3],
    session_team: i32,
    dest_origin: [f32; 3],
    dest_angles: [f32; 3],
) -> TeleportOutcome {
    let source_origin = ps.origin;
    let no_angles = dest_angles[0] > TELEPORT_NO_ANGLES_THRESHOLD;

    ps.origin = [dest_origin[0], dest_origin[1], dest_origin[2] + 1.0];
    if !no_angles {
        let (forward, _, _) = angle_vectors(&dest_angles);
        ps.velocity = vector_scale(&forward, TELEPORT_PUSH_SPEED);
        ps.pm_time = TELEPORT_HOLD_TIME_MS;
        ps.pm_flags |= PMF_TIME_KNOCKBACK;
        set_client_view_angle(ps, cmd_angles, dest_angles);
    }

    ps.e_flags ^= EF_TELEPORT_BIT;

    let effects = if session_team == TEAM_SPECTATOR {
        TeleportEffects::SpectatorSilent
    } else {
        TeleportEffects::Standard {
            out_event: EV_PLAYER_TELEPORT_OUT,
            in_event: EV_PLAYER_TELEPORT_IN,
        }
    };

    TeleportOutcome {
        dest_entity_index: None,
        source_origin,
        destination_origin: ps.origin,
        viewangles: ps.viewangles,
        velocity: ps.velocity,
        effects,
    }
}

/// `trigger_teleporter_touch`: picks a `misc_teleporter_dest` (or other
/// entity) matching `trigger.target` and teleports `ps` there via
/// [`teleport_player`].
pub fn trigger_teleport_touch(
    trigger: &GEntity,
    entities: &[GEntity],
    ps: &mut PlayerState,
    cmd_angles: [i32; 3],
    session_team: i32,
    prng_seed: &mut i32,
) -> Option<TeleportOutcome> {
    if ps.pm_type == PM_DEAD {
        return None;
    }
    if (trigger.spawnflags & TRIGGER_TELEPORT_SPECTATOR) != 0 && session_team != TEAM_SPECTATOR {
        return None;
    }
    let dest_idx = pick_target(entities, &trigger.target, prng_seed)?;
    let dest = entities.get(dest_idx)?;
    let mut outcome = teleport_player(ps, cmd_angles, session_team, dest.s.origin, dest.s.angles);
    outcome.dest_entity_index = Some(dest_idx);
    Some(outcome)
}

/// Whether a `trigger_hurt` volume is currently linked/active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TriggerActiveState {
    /// Linked and dealing damage on touch.
    #[default]
    Active,
    /// Unlinked (`START_OFF` or toggled off via `hurt_use`).
    Inactive,
}

/// Runtime state for a `trigger_hurt` entity (`r.linked` toggle and `timestamp`
/// damage rate limiter).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TriggerHurtState {
    /// Active/inactive linked state.
    pub active: TriggerActiveState,
    /// Timestamp (ms) before which subsequent touches do no damage (`self->timestamp`).
    pub next_damage_time: i32,
}

impl TriggerHurtState {
    /// Initializes state from `ent.spawnflags` (`TRIGGER_HURT_START_OFF`).
    #[must_use]
    pub fn from_entity(ent: &GEntity) -> Self {
        let active = if (ent.spawnflags & TRIGGER_HURT_START_OFF) != 0 {
            TriggerActiveState::Inactive
        } else {
            TriggerActiveState::Active
        };
        Self {
            active,
            next_damage_time: 0,
        }
    }
}

/// Damage event produced when [`trigger_hurt_touch`] fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerHurtOutcome {
    /// Damage amount to pass to `G_Damage`.
    pub damage: i32,
    /// Damage flags (`DAMAGE_NO_PROTECTION` if spawnflag `8` is set, else `0`).
    pub dflags: i32,
    /// Means of death (`MOD_TRIGGER_HURT`).
    pub means_of_death: i32,
    /// Optional electro sound path (`None` when `TRIGGER_HURT_SILENT` is set).
    pub sound: Option<&'static str>,
    /// Updated `next_damage_time` timestamp in milliseconds.
    pub next_damage_time: i32,
}

/// `hurt_use`: toggles `state.active` between [`TriggerActiveState::Active`]
/// and [`TriggerActiveState::Inactive`].
pub fn trigger_hurt_use(state: &mut TriggerHurtState) -> TriggerActiveState {
    state.active = match state.active {
        TriggerActiveState::Active => TriggerActiveState::Inactive,
        TriggerActiveState::Inactive => TriggerActiveState::Active,
    };
    state.active
}

/// `hurt_touch`: enforces `takedamage`, active state, and `FRAMETIME`/`1000` ms
/// (`SLOW`) cooldown, returning the damage parameters (`MOD_TRIGGER_HURT`,
/// `DAMAGE_NO_PROTECTION`, and optional electro sound).
pub fn trigger_hurt_touch(
    trigger: &GEntity,
    state: &mut TriggerHurtState,
    target: &GEntity,
    level_time: i32,
) -> Option<TriggerHurtOutcome> {
    if state.active == TriggerActiveState::Inactive || !target.takedamage {
        return None;
    }
    if state.next_damage_time > level_time {
        return None;
    }

    let interval = if (trigger.spawnflags & TRIGGER_HURT_SLOW) != 0 {
        TRIGGER_HURT_SLOW_INTERVAL_MS
    } else {
        FRAMETIME
    };
    state.next_damage_time = level_time.wrapping_add(interval);

    let sound = if (trigger.spawnflags & TRIGGER_HURT_SILENT) == 0 {
        Some(ELECTRO_SOUND)
    } else {
        None
    };

    let dflags = if (trigger.spawnflags & TRIGGER_HURT_NO_PROTECTION) != 0 {
        DAMAGE_NO_PROTECTION
    } else {
        0
    };

    Some(TriggerHurtOutcome {
        damage: trigger.damage,
        dflags,
        means_of_death: MOD_TRIGGER_HURT,
        sound,
        next_damage_time: state.next_damage_time,
    })
}

/// Next scheduled action for a `trigger_multiple` after firing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerMultipleNextAction {
    /// Wait cooldown before `multi_wait` re-arms the trigger.
    WaitCooldown {
        /// Timestamp (`nextthink`) in milliseconds when the trigger re-arms.
        ready_at: i32,
    },
    /// One-shot trigger (`wait <= 0`): scheduled to free after `FRAMETIME`.
    FreeAfterFrame {
        /// Timestamp (`nextthink`) in milliseconds when the trigger frees.
        free_at: i32,
    },
}

/// Result returned by [`trigger_multiple_touch`] and [`trigger_multiple_use`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerMultipleOutcome {
    /// Target name to fire via `G_UseTargets`.
    pub target: String,
    /// Scheduled cooldown or one-shot removal transition.
    pub next_action: TriggerMultipleNextAction,
}

/// Result of advancing a `trigger_multiple`'s think timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerMultipleThinkOutcome {
    /// Think time has not elapsed yet (or no think was pending).
    Pending,
    /// `multi_wait` ran and re-armed the trigger (`nextthink = 0`).
    Ready,
    /// One-shot trigger expired and was freed (`inuse = false`).
    Freed,
}

/// `multi_wait`: resets `ent.nextthink = 0` so the trigger can fire again.
pub fn multi_wait(ent: &mut GEntity) {
    ent.nextthink = 0;
}

/// Runs `trigger_multiple`'s pending think when `level_time >= ent.nextthink`
/// (re-arming via `multi_wait` if `wait > 0`, or freeing if `wait <= 0`).
pub fn trigger_multiple_think(ent: &mut GEntity, level_time: i32) -> TriggerMultipleThinkOutcome {
    if ent.nextthink <= 0 || level_time < ent.nextthink {
        return TriggerMultipleThinkOutcome::Pending;
    }
    if ent.wait > 0.0 {
        multi_wait(ent);
        TriggerMultipleThinkOutcome::Ready
    } else {
        ent.inuse = false;
        ent.nextthink = 0;
        TriggerMultipleThinkOutcome::Freed
    }
}

/// `multi_trigger` / `Use_Multi`: fires a `trigger_multiple` if not on
/// cooldown and any `RED_ONLY`/`BLUE_ONLY` team restriction passes.
pub fn trigger_multiple_use(
    ent: &mut GEntity,
    activator_team: Option<i32>,
    level_time: i32,
    prng_seed: &mut i32,
) -> Option<TriggerMultipleOutcome> {
    if ent.nextthink != 0 {
        return None;
    }

    if let Some(team) = activator_team {
        if (ent.spawnflags & TRIGGER_MULTIPLE_RED_ONLY) != 0 && team != TEAM_RED {
            return None;
        }
        if (ent.spawnflags & TRIGGER_MULTIPLE_BLUE_ONLY) != 0 && team != TEAM_BLUE {
            return None;
        }
    }

    let next_action = if ent.wait > 0.0 {
        let delay_ms = float_to_int((ent.wait + ent.random * q_crandom(prng_seed)) * 1000.0);
        ent.nextthink = level_time.wrapping_add(delay_ms);
        TriggerMultipleNextAction::WaitCooldown {
            ready_at: ent.nextthink,
        }
    } else {
        ent.nextthink = level_time.wrapping_add(FRAMETIME);
        TriggerMultipleNextAction::FreeAfterFrame {
            free_at: ent.nextthink,
        }
    };

    Some(TriggerMultipleOutcome {
        target: ent.target.clone(),
        next_action,
    })
}

/// `Touch_Multi`: player-touch entry point for `trigger_multiple`.
pub fn trigger_multiple_touch(
    ent: &mut GEntity,
    player_team: i32,
    level_time: i32,
    prng_seed: &mut i32,
) -> Option<TriggerMultipleOutcome> {
    trigger_multiple_use(ent, Some(player_team), level_time, prng_seed)
}

/// Result returned by [`func_timer_think`], [`func_timer_step`], and
/// [`func_timer_use`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FuncTimerOutcome {
    /// Timer fired its `target` and scheduled the next tick at `nextthink`.
    Fired {
        /// Target name to fire via `G_UseTargets`.
        target: String,
        /// Next scheduled `nextthink` timestamp in milliseconds.
        nextthink: i32,
    },
    /// Timer was toggled off by `func_timer_use` (`nextthink = 0`).
    Stopped,
}

/// `func_timer_think`: fires `ent.target` and schedules the next think at
/// `level_time + 1000 * (wait + crandom() * random)`.
pub fn func_timer_think(
    ent: &mut GEntity,
    level_time: i32,
    prng_seed: &mut i32,
) -> FuncTimerOutcome {
    let delay_ms = float_to_int(1000.0 * (ent.wait + q_crandom(prng_seed) * ent.random));
    ent.nextthink = level_time.wrapping_add(delay_ms);
    FuncTimerOutcome::Fired {
        target: ent.target.clone(),
        nextthink: ent.nextthink,
    }
}

/// Advances a `func_timer` if `ent.nextthink > 0 && level_time >= ent.nextthink`.
pub fn func_timer_step(
    ent: &mut GEntity,
    level_time: i32,
    prng_seed: &mut i32,
) -> Option<FuncTimerOutcome> {
    if ent.nextthink <= 0 || level_time < ent.nextthink {
        return None;
    }
    Some(func_timer_think(ent, level_time, prng_seed))
}

/// `func_timer_use`: toggles a `func_timer` off when running (`nextthink != 0`),
/// or turns it on and fires immediately via [`func_timer_think`].
pub fn func_timer_use(ent: &mut GEntity, level_time: i32, prng_seed: &mut i32) -> FuncTimerOutcome {
    if ent.nextthink != 0 {
        ent.nextthink = 0;
        return FuncTimerOutcome::Stopped;
    }
    func_timer_think(ent, level_time, prng_seed)
}
