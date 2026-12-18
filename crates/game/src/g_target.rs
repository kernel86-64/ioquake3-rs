//! Target, shooter, and miscellaneous map entities ported from
//! `code/game/g_target.c` and `code/game/g_misc.c`.

use std::f64::consts::PI;

use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    cross_product, dir_to_byte, perpendicular_vector, q_crandom, vectoangles, vector_add,
    vector_ma, vector_normalize, vector_scale, vector_subtract,
};

use crate::bg_misc::bg_itemlist;
use crate::bg_public::{
    CS_LOCATIONS, EF_DEAD, EF_NODRAW, ET_BEAM, ET_PORTAL, ET_SPEAKER, EV_EVENT_BIT1, EV_EVENT_BITS,
    EV_FIRE_WEAPON, EV_GENERAL_SOUND, EV_GLOBAL_SOUND, MOD_TARGET_LASER, MOD_TELEFRAG, PERS_SCORE,
    PERS_TEAM, PM_DEAD, PW_BLUEFLAG, PW_NEUTRALFLAG, PW_REDFLAG, STAT_HEALTH, TEAM_BLUE, TEAM_FREE,
    TEAM_RED, WP_GRENADE_LAUNCHER, WP_PLASMAGUN, WP_ROCKET_LAUNCHER,
};
use crate::g_items::{ItemRules, PickupPredictMode, item_for_entity, touch_item};
use crate::g_missile::{fire_grenade, fire_plasma, fire_rocket};
use crate::g_spawn::{
    SpawnVars, parse_entity_lump, spawn_float, spawn_int, spawn_string, spawn_vector,
};
use crate::g_trigger::{resolve_targets, teleport_player};
use crate::g_utils::{GEntity, find_by_targetname, pick_target, set_movedir, set_origin};

/// Server game frame step in milliseconds (`FRAMETIME`).
pub const FRAMETIME: i32 = 100;
/// Server flag: broadcast entity to all clients (`SVF_BROADCAST`).
pub const SVF_BROADCAST: i32 = 0x0000_0020;
/// Server flag: merge a second PVS at `s.origin2` (`SVF_PORTAL`).
pub const SVF_PORTAL: i32 = 0x0000_0040;
/// Damage flag: suppress knockback (`DAMAGE_NO_KNOCKBACK`).
pub const DAMAGE_NO_KNOCKBACK: i32 = 0x0000_0004;
/// Damage flag: bypass armor/godmode protection (`DAMAGE_NO_PROTECTION`).
pub const DAMAGE_NO_PROTECTION: i32 = 0x0000_0008;

/// `target_print` spawnflag: send center-print to red team (`redteam`).
pub const TARGET_PRINT_RED_TEAM: i32 = 1;
/// `target_print` spawnflag: send center-print to blue team (`blueteam`).
pub const TARGET_PRINT_BLUE_TEAM: i32 = 2;
/// `target_print` spawnflag: send center-print only to activator (`private`).
pub const TARGET_PRINT_PRIVATE: i32 = 4;

/// `target_speaker` spawnflag: start looping sound on spawn (`looped-on`).
pub const TARGET_SPEAKER_LOOPED_ON: i32 = 1;
/// `target_speaker` spawnflag: looping sound starts muted (`looped-off`).
pub const TARGET_SPEAKER_LOOPED_OFF: i32 = 2;
/// `target_speaker` spawnflag: play at full volume globally (`global`).
pub const TARGET_SPEAKER_GLOBAL: i32 = 4;
/// `target_speaker` spawnflag: play on the activating player (`activator`).
pub const TARGET_SPEAKER_ACTIVATOR: i32 = 8;

/// `target_laser` spawnflag: start firing immediately after spawn (`START_ON`).
pub const TARGET_LASER_START_ON: i32 = 1;
/// Maximum trace length for `target_laser` beams in world units (`2048`).
pub const TARGET_LASER_RANGE: f32 = 2048.0;
/// Default per-tick damage for `target_laser` (`1`).
pub const TARGET_LASER_DEFAULT_DAMAGE: i32 = 1;

/// `target_relay` spawnflag: only red-team activators may fire (`RED_ONLY`).
pub const TARGET_RELAY_RED_ONLY: i32 = 1;
/// `target_relay` spawnflag: only blue-team activators may fire (`BLUE_ONLY`).
pub const TARGET_RELAY_BLUE_ONLY: i32 = 2;
/// `target_relay` spawnflag: fire one randomly chosen target (`RANDOM`).
pub const TARGET_RELAY_RANDOM: i32 = 4;

/// Default delay in seconds for `target_delay` (`1.0`).
pub const TARGET_DELAY_DEFAULT_WAIT: f32 = 1.0;
/// Default point award for `target_score` (`1`).
pub const TARGET_SCORE_DEFAULT_COUNT: i32 = 1;
/// Lethal damage inflicted by `target_kill` (`100000`).
pub const TARGET_KILL_DAMAGE: i32 = 100_000;
/// Minimum health clamp after lethal damage (`-999` in `G_Damage`).
pub const TARGET_KILL_MIN_HEALTH: i32 = -999;
/// Means of death used by `target_kill` (`MOD_TELEFRAG`).
pub const TARGET_KILL_MOD: i32 = MOD_TELEFRAG;
/// Initial linkup delay for `target_location` in milliseconds (`200`).
pub const TARGET_LOCATION_LINK_DELAY_MS: i32 = 200;

/// Delay in milliseconds before `misc_portal_surface` runs `locateCamera` (`100`).
pub const PORTAL_LOCATE_DELAY_MS: i32 = 100;
/// `misc_portal_camera` spawnflag: slow roll rotation (`slowrotate`, `25` deg/s).
pub const PORTAL_CAMERA_SLOW_ROTATE: i32 = 1;
/// `misc_portal_camera` spawnflag: fast roll rotation (`fastrotate`, `75` deg/s).
pub const PORTAL_CAMERA_FAST_ROTATE: i32 = 2;
/// `misc_portal_camera` spawnflag: disable sinusoidal sway (`noswing`).
pub const PORTAL_CAMERA_NO_SWING: i32 = 4;
/// Portal camera slow rotation speed (`s.frame = 25`).
pub const PORTAL_ROTATE_SPEED_SLOW: f32 = 25.0;
/// Portal camera fast rotation speed (`s.frame = 75`).
pub const PORTAL_ROTATE_SPEED_FAST: f32 = 75.0;

/// Default directional deviance in degrees for `shooter_*` entities (`1.0`).
pub const SHOOTER_DEFAULT_RANDOM_DEG: f32 = 1.0;
/// Initial target-link think delay for `shooter_*` entities in milliseconds (`500`).
pub const SHOOTER_INIT_DELAY_MS: i32 = 500;

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts encoded integer roll offset and counts to float"
)]
fn int_to_float(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C truncates float ms delays, speaker timers, and portal roll byte to int"
)]
fn float_to_int(value: f32) -> i32 {
    value as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C InitShooter calls double sin(M_PI * ent->random / 180) and stores back to float"
)]
fn shooter_sin_deg(degrees: f32) -> f32 {
    (PI * f64::from(degrees) / 180.0).sin() as f32
}

/// Converts a shooter deviance angle in degrees to the sine spread factor
/// stored in `ent.random` by C `InitShooter`.
#[must_use]
pub fn shooter_spread_from_degrees(degrees: f32) -> f32 {
    shooter_sin_deg(degrees)
}

fn weapon_i32(weapon: usize) -> i32 {
    i32::try_from(weapon).unwrap_or(0)
}

fn decode_spawn_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'n') {
            chars.next();
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn entity_origin(ent: &GEntity) -> [f32; 3] {
    if ent.s.origin != [0.0, 0.0, 0.0] {
        ent.s.origin
    } else if ent.origin != [0.0, 0.0, 0.0] {
        ent.origin
    } else {
        ent.current_origin
    }
}

fn entity_current_origin(ent: &GEntity) -> [f32; 3] {
    if ent.current_origin != [0.0, 0.0, 0.0] {
        ent.current_origin
    } else if ent.s.origin != [0.0, 0.0, 0.0] {
        ent.s.origin
    } else {
        ent.origin
    }
}

fn entity_angles(ent: &GEntity) -> [f32; 3] {
    if ent.s.angles != [0.0, 0.0, 0.0] {
        ent.s.angles
    } else if ent.angles != [0.0, 0.0, 0.0] {
        ent.angles
    } else {
        ent.current_angles
    }
}

fn add_entity_event(ent: &mut GEntity, event: i32, event_parm: i32) {
    let bits = ent.s.event & EV_EVENT_BITS;
    let bits = (bits + EV_EVENT_BIT1) & EV_EVENT_BITS;
    ent.s.event = event | bits;
    ent.s.event_parm = event_parm;
}

fn add_player_external_event(ps: &mut PlayerState, event: i32, event_parm: i32, level_time: i32) {
    let bits = ps.external_event & EV_EVENT_BITS;
    let bits = (bits + EV_EVENT_BIT1) & EV_EVENT_BITS;
    ps.external_event = event | bits;
    ps.external_event_parm = event_parm;
    ps.external_event_time = level_time;
}

fn normalize_zero_angles(mut angles: [f32; 3]) -> [f32; 3] {
    for component in &mut angles {
        if *component == 0.0 {
            *component = 0.0;
        }
    }
    angles
}

/// Classification of `target_*`, `misc_*`, and `shooter_*` map entities from
/// `code/game/g_target.c` and `code/game/g_misc.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// `target_give`: grants targeted item entities to the activator.
    Give,
    /// `target_remove_powerups`: strips all powerups and returns held flags.
    RemovePowerups,
    /// `target_delay`: schedules target firing after `wait + crandom() * random` seconds.
    Delay,
    /// `target_score`: adds `count` (default `1`) points to the activator.
    Score,
    /// `target_print`: sends a center-print message to all, a team, or the activator.
    Print,
    /// `target_speaker`: plays a one-shot sound or toggles a looping sound.
    Speaker,
    /// `target_laser`: toggles a continuous damaging beam (`ET_BEAM`).
    Laser,
    /// `target_teleporter`: teleports the activator to a targeted destination.
    Teleporter,
    /// `target_relay`: relays activation to all targets or one random target.
    Relay,
    /// `target_kill`: kills the activator (`100000` `DAMAGE_NO_PROTECTION` `MOD_TELEFRAG`).
    Kill,
    /// `target_position`: positional anchor entity (`G_SetOrigin`).
    Position,
    /// `target_location`: named map callout location marker.
    Location,
    /// `misc_teleporter_dest`: destination anchor for teleporters.
    MiscTeleporterDest,
    /// `misc_model`: editor-only map model marker (freed at spawn in baseq3).
    MiscModel,
    /// `misc_portal_surface`: portal or mirror surface anchor (`ET_PORTAL`).
    MiscPortalSurface,
    /// `misc_portal_camera`: remote camera anchor for a `misc_portal_surface`.
    MiscPortalCamera,
    /// `shooter_rocket`: fires a rocket projectile (`WP_ROCKET_LAUNCHER`).
    ShooterRocket,
    /// `shooter_plasma`: fires a plasma projectile (`WP_PLASMAGUN`).
    ShooterPlasma,
    /// `shooter_grenade`: fires a grenade projectile (`WP_GRENADE_LAUNCHER`).
    ShooterGrenade,
}

impl TargetKind {
    /// Maps a Quake 3 entity classname (case-insensitively) to its [`TargetKind`].
    #[must_use]
    pub fn from_classname(classname: &str) -> Option<Self> {
        if classname.eq_ignore_ascii_case("target_give") {
            Some(Self::Give)
        } else if classname.eq_ignore_ascii_case("target_remove_powerups") {
            Some(Self::RemovePowerups)
        } else if classname.eq_ignore_ascii_case("target_delay") {
            Some(Self::Delay)
        } else if classname.eq_ignore_ascii_case("target_score") {
            Some(Self::Score)
        } else if classname.eq_ignore_ascii_case("target_print") {
            Some(Self::Print)
        } else if classname.eq_ignore_ascii_case("target_speaker") {
            Some(Self::Speaker)
        } else if classname.eq_ignore_ascii_case("target_laser") {
            Some(Self::Laser)
        } else if classname.eq_ignore_ascii_case("target_teleporter") {
            Some(Self::Teleporter)
        } else if classname.eq_ignore_ascii_case("target_relay") {
            Some(Self::Relay)
        } else if classname.eq_ignore_ascii_case("target_kill") {
            Some(Self::Kill)
        } else if classname.eq_ignore_ascii_case("target_position") {
            Some(Self::Position)
        } else if classname.eq_ignore_ascii_case("target_location") {
            Some(Self::Location)
        } else if classname.eq_ignore_ascii_case("misc_teleporter_dest") {
            Some(Self::MiscTeleporterDest)
        } else if classname.eq_ignore_ascii_case("misc_model") {
            Some(Self::MiscModel)
        } else if classname.eq_ignore_ascii_case("misc_portal_surface") {
            Some(Self::MiscPortalSurface)
        } else if classname.eq_ignore_ascii_case("misc_portal_camera") {
            Some(Self::MiscPortalCamera)
        } else if classname.eq_ignore_ascii_case("shooter_rocket") {
            Some(Self::ShooterRocket)
        } else if classname.eq_ignore_ascii_case("shooter_plasma") {
            Some(Self::ShooterPlasma)
        } else if classname.eq_ignore_ascii_case("shooter_grenade") {
            Some(Self::ShooterGrenade)
        } else {
            None
        }
    }

    /// Canonical lowercase Quake 3 entity classname for this [`TargetKind`].
    #[must_use]
    pub const fn classname(self) -> &'static str {
        match self {
            Self::Give => "target_give",
            Self::RemovePowerups => "target_remove_powerups",
            Self::Delay => "target_delay",
            Self::Score => "target_score",
            Self::Print => "target_print",
            Self::Speaker => "target_speaker",
            Self::Laser => "target_laser",
            Self::Teleporter => "target_teleporter",
            Self::Relay => "target_relay",
            Self::Kill => "target_kill",
            Self::Position => "target_position",
            Self::Location => "target_location",
            Self::MiscTeleporterDest => "misc_teleporter_dest",
            Self::MiscModel => "misc_model",
            Self::MiscPortalSurface => "misc_portal_surface",
            Self::MiscPortalCamera => "misc_portal_camera",
            Self::ShooterRocket => "shooter_rocket",
            Self::ShooterPlasma => "shooter_plasma",
            Self::ShooterGrenade => "shooter_grenade",
        }
    }
}

/// Recipient audience for a [`TargetEffect::Print`] center-print (`target_print`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintScope {
    /// Broadcast to all clients (no scope bits set in `spawnflags`).
    All,
    /// Red team only (`TARGET_PRINT_RED_TEAM`, `spawnflags & 1`).
    RedTeam,
    /// Blue team only (`TARGET_PRINT_BLUE_TEAM`, `spawnflags & 2`).
    BlueTeam,
    /// Activator client only (`TARGET_PRINT_PRIVATE`, `spawnflags & 4`).
    Private,
}

/// Side effect emitted when activating a `target_*` or `shooter_*` entity via
/// [`use_target_entity`].
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::large_enum_variant,
    reason = "FireProjectile returns an owned GEntity projectile per module API"
)]
pub enum TargetEffect {
    /// Center-print text sent to `scope` (`Use_Target_Print`).
    Print {
        /// Recipient scope (`All`, `RedTeam`, `BlueTeam`, or `Private`).
        scope: PrintScope,
        /// Message text from `ent.message`.
        text: String,
    },
    /// Sound playback request (`Use_Target_Speaker`).
    PlaySound {
        /// Normalized `.wav` sound path (or `*client` sound).
        sound: String,
        /// World origin where the sound emanates (`activator_ps.origin` when activator flag is set).
        origin: [f32; 3],
        /// `true` when `TARGET_SPEAKER_GLOBAL` (`spawnflags & 4`) plays globally.
        global: bool,
    },
    /// Item classnames granted to the activator (`Use_Target_Give`).
    GiveItems(Vec<String>),
    /// All active powerups were stripped from the activator (`Use_target_remove_powerups`).
    RemovePowerups,
    /// Score delta awarded to the activator (`Use_Target_Score`).
    AddScore(i32),
    /// Delayed target fire scheduled for `fire_at_ms` (`Use_Target_Delay`).
    ScheduleDelay {
        /// Timestamp in milliseconds when `target` should fire (`ent.nextthink`).
        fire_at_ms: i32,
        /// Target name to fire when the delay elapses.
        target: String,
    },
    /// Activator was teleported via [`crate::g_trigger::teleport_player`] (`target_teleporter_use`).
    Teleport {
        /// Landed player origin (`dest.origin` with `z + 1.0`).
        origin: [f32; 3],
        /// Resulting player view angles.
        angles: [f32; 3],
    },
    /// Spawned rocket, plasma, or grenade projectile (`Use_Shooter`).
    FireProjectile(GEntity),
    /// Activator was killed (`target_kill_use`: `100000` `DAMAGE_NO_PROTECTION` `MOD_TELEFRAG`).
    KillActivator,
    /// Downstream targets fired by `target_relay` (`target_relay_use`).
    FireTargets(Vec<String>),
    /// `target_laser` toggled active or inactive (`target_laser_use`).
    ToggleLaser {
        /// `true` if the laser was switched on, `false` if switched off.
        active: bool,
    },
}

/// Resolved `misc_portal_surface` / `misc_portal_camera` pair produced by
/// [`resolve_portal_pairs`] (porting `SP_misc_portal_surface` and
/// `locateCamera` in `code/game/g_misc.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalPair {
    /// World origin of the `misc_portal_surface` entity.
    pub surface_origin: [f32; 3],
    /// World origin of the targeted `misc_portal_camera` (equal to `surface_origin` for a mirror).
    pub camera_origin: [f32; 3],
    /// Camera orientation `[pitch, yaw, roll]` in degrees.
    pub camera_angles: [f32; 3],
    /// Camera roll rotation speed (`25.0` slow, `75.0` fast, `0.0` none).
    pub roll_speed: f32,
    /// Whether camera sway is enabled (`(camera.spawnflags & 4) == 0`; `false` for mirrors).
    pub sway_enabled: bool,
    /// `true` when `misc_portal_surface` has no `target` (mirror surface).
    pub is_mirror: bool,
}

/// Damage hit reported when a running `target_laser` beam strikes an entity
/// (`target_laser_think`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaserHit {
    /// Entity number struck by the beam.
    pub entity_num: i32,
    /// World impact endpoint stored in `ent.s.origin2`.
    pub endpos: [f32; 3],
    /// Normalized beam direction (`ent.movedir`).
    pub dir: [f32; 3],
    /// Damage per frame (`ent.damage`, default `1`).
    pub damage: i32,
    /// Damage flags (`DAMAGE_NO_KNOCKBACK`).
    pub dflags: i32,
    /// Means of death (`MOD_TARGET_LASER`).
    pub means_of_death: i32,
}

/// Normalizes a `target_speaker` `"noise"` key per `SP_target_speaker`:
/// appends `".wav"` if `".wav"` is absent, preserving leading `'*'` markers.
#[must_use]
pub fn normalize_speaker_noise(raw: &str) -> String {
    let source = if raw.is_empty() { "NOSOUND" } else { raw };
    if source.contains(".wav") {
        source.to_owned()
    } else {
        format!("{source}.wav")
    }
}

/// `SP_target_delay`: resolves `"delay"` (legacy) or `"wait"` (default `1.0`).
pub fn init_target_delay(ent: &mut GEntity, vars: &SpawnVars) {
    let (delay, has_delay) = spawn_float(vars, "delay", "0");
    if has_delay {
        ent.wait = delay;
    } else {
        let (wait, _) = spawn_float(vars, "wait", "1");
        ent.wait = wait;
    }
    if ent.wait == 0.0 {
        ent.wait = TARGET_DELAY_DEFAULT_WAIT;
    }
}

/// `SP_target_score`: defaults `ent.count` to `1` when zero.
pub fn init_target_score(ent: &mut GEntity) {
    if ent.count == 0 {
        ent.count = TARGET_SCORE_DEFAULT_COUNT;
    }
}

/// `SP_target_speaker`: parses `wait`, `random`, and `noise`, sets
/// `TARGET_SPEAKER_ACTIVATOR` for `'*'` client sounds, appends `".wav"` if
/// needed, configures `ET_SPEAKER` state fields, and starts `s.loop_sound` when
/// `TARGET_SPEAKER_LOOPED_ON` is set.
///
/// The normalized sound path is stored in `ent.message`.
pub fn init_target_speaker(ent: &mut GEntity, vars: &SpawnVars) {
    let (wait, _) = spawn_float(vars, "wait", "0");
    let (random, _) = spawn_float(vars, "random", "0");
    ent.wait = wait;
    ent.random = random;

    let (raw_noise, _) = spawn_string(vars, "noise", "NOSOUND");
    if raw_noise.starts_with('*') {
        ent.spawnflags |= TARGET_SPEAKER_ACTIVATOR;
    }

    let normalized = normalize_speaker_noise(raw_noise);
    ent.message = normalized;

    let sound_index = if ent.s.event_parm != 0 {
        ent.s.event_parm
    } else {
        1
    };

    ent.s.e_type = ET_SPEAKER;
    ent.s.event_parm = sound_index;
    ent.s.frame = float_to_int(ent.wait * 10.0);
    ent.s.client_num = float_to_int(ent.random * 10.0);

    if (ent.spawnflags & TARGET_SPEAKER_LOOPED_ON) != 0 {
        ent.s.loop_sound = sound_index;
    }

    let origin = entity_origin(ent);
    ent.s.pos.tr_base = origin;
    ent.s.origin = origin;
    ent.origin = origin;
    ent.current_origin = origin;
}

/// `SP_target_laser`: schedules `target_laser_start` at `level_time + FRAMETIME`.
pub fn init_target_laser(ent: &mut GEntity, level_time: i32) {
    ent.nextthink = level_time.wrapping_add(FRAMETIME);
}

fn compute_laser_movedir(ent: &mut GEntity, all_entities: &[GEntity]) {
    let origin = entity_origin(ent);
    if !ent.target.is_empty()
        && let Some(target_idx) = find_by_targetname(all_entities, &ent.target, 0)
        && let Some(target_ent) = all_entities.get(target_idx)
    {
        let target_origin = entity_origin(target_ent);
        let mid_min = vector_ma(&target_origin, 0.5, &target_ent.mins);
        let point = vector_ma(&mid_min, 0.5, &target_ent.maxs);
        let mut dir = vector_subtract(&point, &origin);
        let _ = vector_normalize(&mut dir);
        ent.movedir = dir;
        return;
    }

    if ent.movedir == [0.0, 0.0, 0.0] {
        let mut angles = entity_angles(ent);
        ent.movedir = set_movedir(&mut angles);
        ent.angles = angles;
        ent.s.angles = angles;
    }
}

/// `target_laser_start`: configures `ET_BEAM`, resolves beam direction (either
/// aiming at `ent.target` or calling `set_movedir`), defaults `damage = 1`, and
/// enables the beam if `TARGET_LASER_START_ON` is set.
pub fn start_target_laser(ent: &mut GEntity, all_entities: &[GEntity], level_time: i32) {
    ent.s.e_type = ET_BEAM;
    compute_laser_movedir(ent, all_entities);

    if ent.damage == 0 {
        ent.damage = TARGET_LASER_DEFAULT_DAMAGE;
    }

    if (ent.spawnflags & TARGET_LASER_START_ON) != 0 {
        let origin = entity_origin(ent);
        ent.s.origin2 = vector_ma(&origin, TARGET_LASER_RANGE, &ent.movedir);
        ent.nextthink = level_time.wrapping_add(FRAMETIME);
    } else {
        ent.nextthink = 0;
    }
}

/// `target_laser_think`: updates beam aim toward `ent.target` (if targeted),
/// traces `2048` units along `movedir` via `trace_fn`, stores the hit point in
/// `ent.s.origin2`, schedules `level_time + FRAMETIME`, and returns any
/// [`LaserHit`] (`MOD_TARGET_LASER`, `DAMAGE_NO_KNOCKBACK`).
pub fn target_laser_think<F>(
    ent: &mut GEntity,
    all_entities: &[GEntity],
    level_time: i32,
    mut trace_fn: F,
) -> Option<LaserHit>
where
    F: FnMut([f32; 3], [f32; 3]) -> ([f32; 3], Option<i32>),
{
    compute_laser_movedir(ent, all_entities);
    let origin = entity_origin(ent);
    let end = vector_ma(&origin, TARGET_LASER_RANGE, &ent.movedir);
    let (endpos, hit_entity) = trace_fn(origin, end);

    ent.s.origin2 = endpos;
    ent.nextthink = level_time.wrapping_add(FRAMETIME);

    hit_entity
        .filter(|&num| num != 0)
        .map(|entity_num| LaserHit {
            entity_num,
            endpos,
            dir: ent.movedir,
            damage: if ent.damage == 0 {
                TARGET_LASER_DEFAULT_DAMAGE
            } else {
                ent.damage
            },
            dflags: DAMAGE_NO_KNOCKBACK,
            means_of_death: MOD_TARGET_LASER,
        })
}

/// `SP_target_position`: anchors the entity with `set_origin`.
pub fn init_target_position(ent: &mut GEntity) {
    set_origin(ent, entity_origin(ent));
}

/// `SP_target_location`: anchors the entity and schedules location linkup after
/// `200` ms.
pub fn init_target_location(ent: &mut GEntity, level_time: i32) {
    ent.nextthink = level_time.wrapping_add(TARGET_LOCATION_LINK_DELAY_MS);
    set_origin(ent, entity_origin(ent));
}

/// `target_location_linkup`: assigns sequential `1..=N` location IDs into
/// `ent.health` on every active `target_location` entity and returns the
/// `(CS_LOCATIONS + id, message)` configstring table (starting with
/// `(CS_LOCATIONS, "unknown")`).
#[must_use]
pub fn link_target_locations(entities: &mut [GEntity]) -> Vec<(i32, String)> {
    let mut configstrings = vec![(CS_LOCATIONS, "unknown".to_owned())];
    let mut n = 1_i32;

    for ent in entities {
        if ent.inuse && ent.classname.eq_ignore_ascii_case("target_location") {
            ent.health = n;
            configstrings.push((CS_LOCATIONS.wrapping_add(n), ent.message.clone()));
            n = n.wrapping_add(1);
        }
    }

    configstrings
}

/// `SP_misc_teleporter_dest`: keeps entity origin synchronized while preserving
/// destination exit `angles`.
pub fn init_misc_teleporter_dest(ent: &mut GEntity) {
    set_origin(ent, entity_origin(ent));
}

/// `SP_misc_model`: baseq3 frees editor-only `misc_model` entities at spawn.
pub fn init_misc_model(ent: &mut GEntity) {
    ent.inuse = false;
}

/// `SP_misc_portal_surface`: clears bounds, configures `ET_PORTAL`, and either
/// copies `origin` to `s.origin2` (mirror) or schedules `locateCamera` at
/// `level_time + 100`.
pub fn init_misc_portal_surface(ent: &mut GEntity, level_time: i32) {
    ent.mins = [0.0; 3];
    ent.maxs = [0.0; 3];
    ent.s.e_type = ET_PORTAL;

    let origin = entity_origin(ent);
    ent.origin = origin;
    ent.s.origin = origin;
    ent.current_origin = origin;

    if ent.target.is_empty() {
        ent.s.origin2 = origin;
    } else {
        ent.nextthink = level_time.wrapping_add(PORTAL_LOCATE_DELAY_MS);
    }
}

/// `SP_misc_portal_camera`: clears bounds and encodes the `"roll"` spawn key
/// into `ent.s.client_num` as `(roll / 360.0 * 256.0) as i32`.
pub fn init_misc_portal_camera(ent: &mut GEntity, vars: &SpawnVars) {
    ent.mins = [0.0; 3];
    ent.maxs = [0.0; 3];
    let (roll, _) = spawn_float(vars, "roll", "0");
    ent.s.client_num = float_to_int(roll / 360.0 * 256.0);
}

/// `InitShooter`: sets `ent.s.weapon`, converts `angles` to `movedir`, converts
/// `ent.random` degrees (default `1.0`) via `sin(PI * random / 180.0)`, and
/// schedules target lookup at `level_time + 500` when targeted.
pub fn init_shooter(ent: &mut GEntity, weapon: i32, level_time: i32) {
    ent.s.weapon = weapon;
    let mut angles = entity_angles(ent);
    ent.movedir = set_movedir(&mut angles);
    ent.angles = angles;
    ent.s.angles = angles;

    if ent.random == 0.0 {
        ent.random = SHOOTER_DEFAULT_RANDOM_DEG;
    }
    ent.random = shooter_sin_deg(ent.random);

    if !ent.target.is_empty() {
        ent.nextthink = level_time.wrapping_add(SHOOTER_INIT_DELAY_MS);
    }
}

/// `SP_shooter_rocket`: initializes a rocket shooter (`WP_ROCKET_LAUNCHER`).
pub fn init_shooter_rocket(ent: &mut GEntity, level_time: i32) {
    init_shooter(ent, weapon_i32(WP_ROCKET_LAUNCHER), level_time);
}

/// `SP_shooter_plasma`: initializes a plasma shooter (`WP_PLASMAGUN`).
pub fn init_shooter_plasma(ent: &mut GEntity, level_time: i32) {
    init_shooter(ent, weapon_i32(WP_PLASMAGUN), level_time);
}

/// `SP_shooter_grenade`: initializes a grenade shooter (`WP_GRENADE_LAUNCHER`).
pub fn init_shooter_grenade(ent: &mut GEntity, level_time: i32) {
    init_shooter(ent, weapon_i32(WP_GRENADE_LAUNCHER), level_time);
}

/// Spawns a single recognized `target_*`, `misc_*`, or `shooter_*` entity from
/// `vars`, running its corresponding `SP_*` initializer.
#[must_use]
pub fn spawn_target_entity(vars: &SpawnVars, level_time: i32) -> Option<GEntity> {
    let (classname, present) = spawn_string(vars, "classname", "");
    if !present {
        return None;
    }
    let kind = TargetKind::from_classname(classname)?;

    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let (mut angles, has_angles) = spawn_vector(vars, "angles", "0 0 0");
    if !has_angles {
        let (yaw, has_angle) = spawn_float(vars, "angle", "0");
        if has_angle {
            angles = [0.0, yaw, 0.0];
        }
    }
    let (model, _) = spawn_string(vars, "model", "");
    let (model2, _) = spawn_string(vars, "model2", "");
    let (target, _) = spawn_string(vars, "target", "");
    let (targetname, _) = spawn_string(vars, "targetname", "");
    let (team, _) = spawn_string(vars, "team", "");
    let (message, _) = spawn_string(vars, "message", "");
    let (target_shader_name, _) = spawn_string(vars, "targetShaderName", "");
    let (target_shader_new_name, _) = spawn_string(vars, "targetShaderNewName", "");
    let (spawnflags, _) = spawn_int(vars, "spawnflags", "0");
    let (speed, _) = spawn_float(vars, "speed", "0");
    let (wait, _) = spawn_float(vars, "wait", "0");
    let (random, _) = spawn_float(vars, "random", "0");
    let (count, _) = spawn_int(vars, "count", "0");
    let (health, _) = spawn_int(vars, "health", "0");
    let (damage, _) = spawn_int(vars, "dmg", "0");

    let mut ent = GEntity {
        inuse: true,
        classname: decode_spawn_string(classname),
        spawnflags,
        model: decode_spawn_string(model),
        model2: decode_spawn_string(model2),
        origin,
        current_origin: origin,
        angles,
        current_angles: angles,
        target: decode_spawn_string(target),
        targetname: decode_spawn_string(targetname),
        team: decode_spawn_string(team),
        message: decode_spawn_string(message),
        target_shader_name: decode_spawn_string(target_shader_name),
        target_shader_new_name: decode_spawn_string(target_shader_new_name),
        speed,
        wait,
        random,
        count,
        health,
        damage,
        ..GEntity::default()
    };
    ent.s.origin = origin;
    ent.s.pos.tr_base = origin;
    ent.s.angles = angles;
    ent.s.apos.tr_base = angles;

    match kind {
        TargetKind::Give
        | TargetKind::RemovePowerups
        | TargetKind::Print
        | TargetKind::Teleporter
        | TargetKind::Relay
        | TargetKind::Kill => {}
        TargetKind::Delay => init_target_delay(&mut ent, vars),
        TargetKind::Score => init_target_score(&mut ent),
        TargetKind::Speaker => init_target_speaker(&mut ent, vars),
        TargetKind::Laser => init_target_laser(&mut ent, level_time),
        TargetKind::Position => init_target_position(&mut ent),
        TargetKind::Location => init_target_location(&mut ent, level_time),
        TargetKind::MiscTeleporterDest => init_misc_teleporter_dest(&mut ent),
        TargetKind::MiscModel => init_misc_model(&mut ent),
        TargetKind::MiscPortalSurface => init_misc_portal_surface(&mut ent, level_time),
        TargetKind::MiscPortalCamera => init_misc_portal_camera(&mut ent, vars),
        TargetKind::ShooterRocket => init_shooter_rocket(&mut ent, level_time),
        TargetKind::ShooterPlasma => init_shooter_plasma(&mut ent, level_time),
        TargetKind::ShooterGrenade => init_shooter_grenade(&mut ent, level_time),
    }

    Some(ent)
}

/// Parses a BSP entity lump string and spawns all recognized `target_*`,
/// `misc_*`, and `shooter_*` entities with sequential `s.number` values.
#[must_use]
pub fn spawn_target_entities(entity_string: &str, level_time: i32) -> Vec<GEntity> {
    let parsed = parse_entity_lump(entity_string);
    let mut entities = Vec::new();
    for vars in &parsed {
        if let Some(mut ent) = spawn_target_entity(vars, level_time) {
            ent.s.number = i32::try_from(entities.len()).unwrap_or(0);
            entities.push(ent);
        }
    }
    entities
}

/// Returns the CTF flag team (`TEAM_RED`, `TEAM_BLUE`, or `TEAM_FREE`) that
/// `Use_target_remove_powerups` would return before clearing `ps.powerups`.
#[must_use]
pub fn removed_flag_team(ps: &PlayerState) -> Option<i32> {
    if ps.powerups.get(PW_REDFLAG).copied().unwrap_or(0) != 0 {
        Some(TEAM_RED)
    } else if ps.powerups.get(PW_BLUEFLAG).copied().unwrap_or(0) != 0 {
        Some(TEAM_BLUE)
    } else if ps.powerups.get(PW_NEUTRALFLAG).copied().unwrap_or(0) != 0 {
        Some(TEAM_FREE)
    } else {
        None
    }
}

/// Resolves the indices in `all_entities` that a `target_relay` would activate,
/// honoring `TARGET_RELAY_RED_ONLY`, `TARGET_RELAY_BLUE_ONLY`, and
/// `TARGET_RELAY_RANDOM`.
pub fn resolve_relay_targets(
    ent: &GEntity,
    all_entities: &[GEntity],
    activator_team: i32,
    rng_seed: &mut i32,
) -> Vec<usize> {
    if (ent.spawnflags & TARGET_RELAY_RED_ONLY) != 0 && activator_team != TEAM_RED {
        return Vec::new();
    }
    if (ent.spawnflags & TARGET_RELAY_BLUE_ONLY) != 0 && activator_team != TEAM_BLUE {
        return Vec::new();
    }
    if ent.target.is_empty() {
        return Vec::new();
    }
    if (ent.spawnflags & TARGET_RELAY_RANDOM) != 0 {
        pick_target(all_entities, &ent.target, rng_seed)
            .into_iter()
            .collect()
    } else {
        resolve_targets(all_entities, &ent.target)
    }
}

/// Advances a pending `target_delay` timer (`Think_Target_Delay`): if
/// `ent.nextthink > 0 && now_ms >= ent.nextthink`, clears `nextthink` and
/// returns [`TargetEffect::FireTargets`] for its `target`.
pub fn think_target_delay(ent: &mut GEntity, now_ms: i32) -> Option<TargetEffect> {
    if ent.nextthink <= 0 || now_ms < ent.nextthink {
        return None;
    }
    ent.nextthink = 0;
    if ent.target.is_empty() {
        return None;
    }
    Some(TargetEffect::FireTargets(vec![ent.target.clone()]))
}

fn resolve_item_index(ent: &GEntity) -> Option<(usize, String)> {
    if let Some((idx, item)) = item_for_entity(ent) {
        return Some((idx, item.classname.clone()));
    }
    bg_itemlist()
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, item)| item.classname.eq_ignore_ascii_case(&ent.classname))
        .map(|(idx, item)| (idx, item.classname.clone()))
}

fn use_target_give(
    ent: &GEntity,
    all_entities: &[GEntity],
    activator_ps: &mut PlayerState,
    now_ms: i32,
    rng_seed: &mut i32,
) -> Vec<TargetEffect> {
    if ent.target.is_empty() {
        return Vec::new();
    }

    let rules = ItemRules::default();
    let mut given = Vec::new();
    let mut cursor = 0;

    while let Some(found) = find_by_targetname(all_entities, &ent.target, cursor) {
        cursor = found + 1;
        let Some(target_ent) = all_entities.get(found) else {
            break;
        };
        let Some((item_idx, classname)) = resolve_item_index(target_ent) else {
            continue;
        };

        let mut item_ent = target_ent.clone();
        item_ent.item_index = Some(item_idx);
        item_ent.s.modelindex = i32::try_from(item_idx).unwrap_or(0);
        item_ent.s.e_flags &= !EF_NODRAW;
        let _ = touch_item(
            &mut item_ent,
            activator_ps,
            now_ms,
            &rules,
            PickupPredictMode::Predictable,
            rng_seed,
        );
        given.push(classname);
    }

    if given.is_empty() {
        Vec::new()
    } else {
        vec![TargetEffect::GiveItems(given)]
    }
}

fn use_target_remove_powerups(activator_ps: &mut PlayerState) -> Vec<TargetEffect> {
    activator_ps.powerups.fill(0);
    vec![TargetEffect::RemovePowerups]
}

fn use_target_delay(ent: &mut GEntity, now_ms: i32, rng_seed: &mut i32) -> Vec<TargetEffect> {
    let wait = if ent.wait == 0.0 {
        TARGET_DELAY_DEFAULT_WAIT
    } else {
        ent.wait
    };
    let delay_ms = float_to_int((wait + ent.random * q_crandom(rng_seed)) * 1000.0);
    let fire_at_ms = now_ms.wrapping_add(delay_ms);
    ent.nextthink = fire_at_ms;
    vec![TargetEffect::ScheduleDelay {
        fire_at_ms,
        target: ent.target.clone(),
    }]
}

fn use_target_score(ent: &GEntity, activator_ps: &mut PlayerState) -> Vec<TargetEffect> {
    let points = if ent.count == 0 {
        TARGET_SCORE_DEFAULT_COUNT
    } else {
        ent.count
    };
    if let Some(score) = activator_ps.persistant.get_mut(PERS_SCORE) {
        *score = score.saturating_add(points);
    }
    vec![TargetEffect::AddScore(points)]
}

fn use_target_print(ent: &GEntity) -> Vec<TargetEffect> {
    if (ent.spawnflags & TARGET_PRINT_PRIVATE) != 0 {
        return vec![TargetEffect::Print {
            scope: PrintScope::Private,
            text: ent.message.clone(),
        }];
    }

    if (ent.spawnflags & (TARGET_PRINT_RED_TEAM | TARGET_PRINT_BLUE_TEAM)) != 0 {
        let mut effects = Vec::new();
        if (ent.spawnflags & TARGET_PRINT_RED_TEAM) != 0 {
            effects.push(TargetEffect::Print {
                scope: PrintScope::RedTeam,
                text: ent.message.clone(),
            });
        }
        if (ent.spawnflags & TARGET_PRINT_BLUE_TEAM) != 0 {
            effects.push(TargetEffect::Print {
                scope: PrintScope::BlueTeam,
                text: ent.message.clone(),
            });
        }
        return effects;
    }

    vec![TargetEffect::Print {
        scope: PrintScope::All,
        text: ent.message.clone(),
    }]
}

fn use_target_speaker(
    ent: &mut GEntity,
    activator_ps: &mut PlayerState,
    now_ms: i32,
) -> Vec<TargetEffect> {
    let noise_index = if ent.s.event_parm != 0 {
        ent.s.event_parm
    } else {
        1
    };
    let global = (ent.spawnflags & TARGET_SPEAKER_GLOBAL) != 0;

    if (ent.spawnflags & (TARGET_SPEAKER_LOOPED_ON | TARGET_SPEAKER_LOOPED_OFF)) != 0 {
        if ent.s.loop_sound != 0 {
            ent.s.loop_sound = 0;
            return Vec::new();
        }
        ent.s.loop_sound = noise_index;
        return vec![TargetEffect::PlaySound {
            sound: ent.message.clone(),
            origin: entity_origin(ent),
            global,
        }];
    }

    if (ent.spawnflags & TARGET_SPEAKER_ACTIVATOR) != 0 || ent.message.starts_with('*') {
        add_player_external_event(activator_ps, EV_GENERAL_SOUND, noise_index, now_ms);
        return vec![TargetEffect::PlaySound {
            sound: ent.message.clone(),
            origin: activator_ps.origin,
            global: false,
        }];
    }

    if global {
        add_entity_event(ent, EV_GLOBAL_SOUND, noise_index);
    } else {
        add_entity_event(ent, EV_GENERAL_SOUND, noise_index);
    }
    vec![TargetEffect::PlaySound {
        sound: ent.message.clone(),
        origin: entity_origin(ent),
        global,
    }]
}

fn use_target_laser(ent: &mut GEntity, all_entities: &[GEntity], now_ms: i32) -> Vec<TargetEffect> {
    if ent.nextthink > 0 {
        ent.nextthink = 0;
        return vec![TargetEffect::ToggleLaser { active: false }];
    }

    ent.s.e_type = ET_BEAM;
    if ent.damage == 0 {
        ent.damage = TARGET_LASER_DEFAULT_DAMAGE;
    }
    compute_laser_movedir(ent, all_entities);
    let origin = entity_origin(ent);
    ent.s.origin2 = vector_ma(&origin, TARGET_LASER_RANGE, &ent.movedir);
    ent.nextthink = now_ms.wrapping_add(FRAMETIME);
    vec![TargetEffect::ToggleLaser { active: true }]
}

fn use_target_teleporter(
    ent: &GEntity,
    all_entities: &[GEntity],
    activator_ps: &mut PlayerState,
    rng_seed: &mut i32,
) -> Vec<TargetEffect> {
    let Some(dest_idx) = pick_target(all_entities, &ent.target, rng_seed) else {
        return Vec::new();
    };
    let Some(dest) = all_entities.get(dest_idx) else {
        return Vec::new();
    };

    let dest_origin = entity_origin(dest);
    let dest_angles = entity_angles(dest);
    let session_team = activator_ps
        .persistant
        .get(PERS_TEAM)
        .copied()
        .unwrap_or(TEAM_FREE);
    let outcome = teleport_player(activator_ps, [0; 3], session_team, dest_origin, dest_angles);

    vec![TargetEffect::Teleport {
        origin: outcome.destination_origin,
        angles: outcome.viewangles,
    }]
}

fn use_target_relay(
    ent: &GEntity,
    all_entities: &[GEntity],
    activator_ps: &PlayerState,
    rng_seed: &mut i32,
) -> Vec<TargetEffect> {
    let activator_team = activator_ps
        .persistant
        .get(PERS_TEAM)
        .copied()
        .unwrap_or(TEAM_FREE);
    if (ent.spawnflags & TARGET_RELAY_RED_ONLY) != 0 && activator_team != TEAM_RED {
        return Vec::new();
    }
    if (ent.spawnflags & TARGET_RELAY_BLUE_ONLY) != 0 && activator_team != TEAM_BLUE {
        return Vec::new();
    }
    if ent.target.is_empty() {
        return Vec::new();
    }

    let indices = resolve_relay_targets(ent, all_entities, activator_team, rng_seed);
    if !indices.is_empty() {
        let targets = indices
            .into_iter()
            .filter_map(|idx| all_entities.get(idx).map(|t| t.targetname.clone()))
            .collect();
        return vec![TargetEffect::FireTargets(targets)];
    }

    if (ent.spawnflags & TARGET_RELAY_RANDOM) == 0 && all_entities.is_empty() {
        return vec![TargetEffect::FireTargets(vec![ent.target.clone()])];
    }

    Vec::new()
}

fn use_target_kill(activator_ps: &mut PlayerState) -> Vec<TargetEffect> {
    if let Some(health) = activator_ps.stats.get_mut(STAT_HEALTH) {
        *health = health
            .saturating_sub(TARGET_KILL_DAMAGE)
            .max(TARGET_KILL_MIN_HEALTH);
    }
    activator_ps.pm_type = PM_DEAD;
    activator_ps.e_flags |= EF_DEAD;
    vec![TargetEffect::KillActivator]
}

#[derive(Clone, Copy)]
enum ShooterKind {
    Rocket,
    Plasma,
    Grenade,
}

fn use_shooter(
    ent: &mut GEntity,
    all_entities: &[GEntity],
    now_ms: i32,
    rng_seed: &mut i32,
    kind: ShooterKind,
) -> Vec<TargetEffect> {
    let origin = entity_origin(ent);
    let mut dir = if !ent.target.is_empty()
        && let Some(target_idx) = pick_target(all_entities, &ent.target, rng_seed)
        && let Some(target_ent) = all_entities.get(target_idx)
    {
        let target_origin = entity_current_origin(target_ent);
        let mut d = vector_subtract(&target_origin, &origin);
        if vector_normalize(&mut d) == 0.0 {
            [1.0, 0.0, 0.0]
        } else {
            d
        }
    } else if ent.movedir != [0.0, 0.0, 0.0] {
        let mut d = ent.movedir;
        if vector_normalize(&mut d) == 0.0 {
            [1.0, 0.0, 0.0]
        } else {
            d
        }
    } else {
        let mut angles = entity_angles(ent);
        set_movedir(&mut angles)
    };

    let up = perpendicular_vector(&dir);
    let right = cross_product(&up, &dir);

    let deg_up = q_crandom(rng_seed) * ent.random;
    dir = vector_ma(&dir, deg_up, &up);

    let deg_right = q_crandom(rng_seed) * ent.random;
    dir = vector_ma(&dir, deg_right, &right);

    let _ = vector_normalize(&mut dir);

    let projectile = match kind {
        ShooterKind::Rocket => fire_rocket(ent.s.number, origin, dir, now_ms),
        ShooterKind::Plasma => fire_plasma(ent.s.number, origin, dir, now_ms),
        ShooterKind::Grenade => fire_grenade(ent.s.number, origin, dir, now_ms),
    };

    add_entity_event(ent, EV_FIRE_WEAPON, 0);
    vec![TargetEffect::FireProjectile(projectile)]
}

/// Dispatches entity activation (`ent->use`) for any `target_*` or `shooter_*`
/// entity, mutating `ent` and `activator_ps` as in `code/game/g_target.c` and
/// `code/game/g_misc.c` and returning all resulting [`TargetEffect`] events.
pub fn use_target_entity(
    ent: &mut GEntity,
    all_entities: &[GEntity],
    activator_ps: &mut PlayerState,
    now_ms: i32,
    rng_seed: &mut i32,
) -> Vec<TargetEffect> {
    let Some(kind) = TargetKind::from_classname(&ent.classname) else {
        return Vec::new();
    };

    match kind {
        TargetKind::Give => use_target_give(ent, all_entities, activator_ps, now_ms, rng_seed),
        TargetKind::RemovePowerups => use_target_remove_powerups(activator_ps),
        TargetKind::Delay => use_target_delay(ent, now_ms, rng_seed),
        TargetKind::Score => use_target_score(ent, activator_ps),
        TargetKind::Print => use_target_print(ent),
        TargetKind::Speaker => use_target_speaker(ent, activator_ps, now_ms),
        TargetKind::Laser => use_target_laser(ent, all_entities, now_ms),
        TargetKind::Teleporter => use_target_teleporter(ent, all_entities, activator_ps, rng_seed),
        TargetKind::Relay => use_target_relay(ent, all_entities, activator_ps, rng_seed),
        TargetKind::Kill => use_target_kill(activator_ps),
        TargetKind::ShooterRocket => {
            use_shooter(ent, all_entities, now_ms, rng_seed, ShooterKind::Rocket)
        }
        TargetKind::ShooterPlasma => {
            use_shooter(ent, all_entities, now_ms, rng_seed, ShooterKind::Plasma)
        }
        TargetKind::ShooterGrenade => {
            use_shooter(ent, all_entities, now_ms, rng_seed, ShooterKind::Grenade)
        }
        TargetKind::Position
        | TargetKind::Location
        | TargetKind::MiscTeleporterDest
        | TargetKind::MiscModel
        | TargetKind::MiscPortalSurface
        | TargetKind::MiscPortalCamera => Vec::new(),
    }
}

fn portal_camera_direction_and_angles(
    camera: &GEntity,
    entities: &[GEntity],
) -> ([f32; 3], [f32; 3]) {
    let camera_origin = entity_origin(camera);
    let roll_offset = if camera.s.client_num != 0 {
        int_to_float(camera.s.client_num) * 360.0 / 256.0
    } else {
        entity_angles(camera)[2]
    };

    let dir = if !camera.target.is_empty()
        && let Some(aim_idx) = find_by_targetname(entities, &camera.target, 0)
        && let Some(aim_ent) = entities.get(aim_idx)
    {
        let aim_origin = entity_origin(aim_ent);
        let mut d = vector_subtract(&aim_origin, &camera_origin);
        let _ = vector_normalize(&mut d);
        d
    } else {
        let mut raw_angles = entity_angles(camera);
        set_movedir(&mut raw_angles)
    };

    let mut angles = normalize_zero_angles(vectoangles(&dir));
    angles[2] = roll_offset;
    (dir, angles)
}

fn resolve_single_portal(
    surface: &GEntity,
    entities: &[GEntity],
) -> Option<(PortalPair, [f32; 3], i32)> {
    let surface_origin = entity_origin(surface);
    if surface.target.is_empty() {
        let pair = PortalPair {
            surface_origin,
            camera_origin: surface_origin,
            camera_angles: normalize_zero_angles(entity_angles(surface)),
            roll_speed: 0.0,
            sway_enabled: false,
            is_mirror: true,
        };
        return Some((pair, [1.0, 0.0, 0.0], 0));
    }

    let camera_idx = find_by_targetname(entities, &surface.target, 0)?;
    let camera = entities.get(camera_idx)?;
    let camera_origin = entity_origin(camera);

    let roll_speed = if (camera.spawnflags & PORTAL_CAMERA_SLOW_ROTATE) != 0 {
        PORTAL_ROTATE_SPEED_SLOW
    } else if (camera.spawnflags & PORTAL_CAMERA_FAST_ROTATE) != 0 {
        PORTAL_ROTATE_SPEED_FAST
    } else {
        0.0
    };
    let sway_enabled = (camera.spawnflags & PORTAL_CAMERA_NO_SWING) == 0;
    let (dir, camera_angles) = portal_camera_direction_and_angles(camera, entities);

    let pair = PortalPair {
        surface_origin,
        camera_origin,
        camera_angles,
        roll_speed,
        sway_enabled,
        is_mirror: false,
    };
    Some((pair, dir, camera.s.client_num))
}

/// Resolves all active `misc_portal_surface` entities into [`PortalPair`]
/// records, linking each targeted surface to its `misc_portal_camera` and
/// optional camera aim target (`SP_misc_portal_surface` + `locateCamera`).
///
/// Untargeted surfaces produce mirror pairs (`is_mirror == true`); targeted
/// surfaces whose camera target cannot be found are omitted (matching C
/// `locateCamera` freeing the surface).
#[must_use]
pub fn resolve_portal_pairs(entities: &[GEntity]) -> Vec<PortalPair> {
    let mut pairs = Vec::new();
    for ent in entities {
        if !ent.inuse || !ent.classname.eq_ignore_ascii_case("misc_portal_surface") {
            continue;
        }
        if let Some((pair, _, _)) = resolve_single_portal(ent, entities) {
            pairs.push(pair);
        }
    }
    pairs
}

/// `locateCamera`: resolves `entities[surface_index]` (a `misc_portal_surface`),
/// updates its `ET_PORTAL` network state (`s.origin2`, `s.frame`, `s.powerups`,
/// `s.client_num`, `s.event_parm`), and returns the [`PortalPair`].
///
/// If a targeted portal's camera is missing, frees `entities[surface_index]`
/// (`inuse = false`) and returns `None`, matching `code/game/g_misc.c`.
pub fn locate_camera(entities: &mut [GEntity], surface_index: usize) -> Option<PortalPair> {
    let resolved = {
        let surface = entities.get(surface_index)?;
        if !surface.inuse
            || !surface
                .classname
                .eq_ignore_ascii_case("misc_portal_surface")
        {
            return None;
        }
        resolve_single_portal(surface, entities)
    };

    let Some((pair, dir, roll_byte)) = resolved else {
        if let Some(surface) = entities.get_mut(surface_index) {
            surface.inuse = false;
        }
        return None;
    };

    if let Some(surface) = entities.get_mut(surface_index) {
        surface.s.e_type = ET_PORTAL;
        surface.s.origin2 = pair.camera_origin;
        surface.s.frame = float_to_int(pair.roll_speed);
        surface.s.powerups = i32::from(pair.sway_enabled);
        surface.s.client_num = roll_byte;
        if !pair.is_mirror {
            surface.s.event_parm = dir_to_byte(Some(&dir));
        }
    }

    Some(pair)
}

/// Computes the midpoint of an entity's world bounding box (`origin + 0.5*(mins + maxs)`),
/// used by `target_laser` when aiming at a targeted entity.
#[must_use]
pub fn entity_bounds_midpoint(ent: &GEntity) -> [f32; 3] {
    let half_bounds = vector_scale(&vector_add(&ent.mins, &ent.maxs), 0.5);
    vector_add(&entity_origin(ent), &half_bounds)
}
