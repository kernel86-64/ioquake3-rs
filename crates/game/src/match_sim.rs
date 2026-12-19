//! Native headless Quake III Arena match simulation harness wiring `bg_pmove`,
//! `g_spawn`, `g_client`, `g_weapon`, `g_missile`, `g_combat`, `g_items`,
//! `g_trigger`, `g_team`, `g_main`, `g_bot`, and `ai_main` against real IBSP
//! v46 [`ClipMap`] collision worlds.

use std::collections::VecDeque;
use std::fmt;

use ioq3_qcommon::cm_load::{CPlane, ClipMap, CmError, SURFACE_CLIP_EPSILON};
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, bounds_intersect, dot_product, q_crandom, q_rand, vector_add, vector_length,
    vector_ma, vector_normalize, vector_scale, vector_subtract,
};

use crate::ai_main::{
    BotBrain, BotEnemyObservation, BotGoalTarget, BotSkillProfile, BotWorldPerception,
};
use crate::bg_misc::{bg_player_touches_item, delta, item_index};
use crate::bg_pmove::{BUTTON_ATTACK, ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove};
use crate::bg_public::{
    CONTENTS_BODY, CONTENTS_LAVA, CONTENTS_SLIME, CONTENTS_SOLID, DEFAULT_GRAVITY, EF_DEAD,
    EF_NODRAW, ET_ITEM, EV_FALL_FAR, EV_FALL_MEDIUM, EV_FIRE_WEAPON, IT_AMMO, IT_ARMOR, IT_HEALTH,
    IT_POWERUP, IT_TEAM, IT_WEAPON, MASK_DEADSOLID, MASK_PLAYERSOLID, MASK_SHOT, MAX_CLIENTS,
    MAX_PS_EVENTS, PERS_CAPTURES, PERS_KILLED, PERS_RANK, PERS_SCORE, PM_DEAD, PM_INTERMISSION,
    PM_NORMAL, PMF_RESPAWNED, PMF_TIME_KNOCKBACK, PW_BATTLESUIT, PW_FLIGHT, PW_HASTE, PW_INVIS,
    PW_QUAD, PW_REGEN, Pmove, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS, TEAM_FREE,
    WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN,
    WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use crate::g_active::{
    FALL_FAR_DAMAGE, FALL_MEDIUM_DAMAGE, LAVA_DAMAGE_PER_LEVEL, SLIME_DAMAGE_PER_LEVEL,
};
use crate::g_bot::clamp_bot_skill;
use crate::g_client::{
    ClientUserInfo, DEFAULT_HANDICAP, PLAYER_MAXS, PLAYER_MINS, SpawnPoint, clean_client_name,
    client_respawn, client_spawn, collect_spawn_points, select_initial_spawn_point,
    select_random_furthest_spawn_point, select_spawn_point, spot_would_telefrag,
};
use crate::g_combat::{
    DAMAGE_NO_ARMOR, DAMAGE_NO_KNOCKBACK, DAMAGE_NO_PROTECTION, DAMAGE_RADIUS, DEFAULT_PLAYER_MASS,
    can_damage, compute_damage, f64_to_i32_trunc, radius_damage_points,
};
use crate::g_items::{
    ItemRules, PickupPredictMode, finish_spawning_item, item_for_entity, respawn_item, touch_item,
};
use crate::g_main::{
    DEFAULT_CAPTURE_LIMIT, DEFAULT_FRAG_LIMIT, ExitDecision, ExitReason, GameType, MatchLimits,
    PlayerScoreRow, calculate_ranks_for_gametype, check_exit_rules,
};
use crate::g_missile::{
    MissileSpec, MissileStepOutcome, fire_bfg, fire_grenade, fire_plasma, fire_rocket, step_missile,
};
use crate::g_spawn::{
    parse_entity_lump, should_spawn_entity_for_gametype, spawn_map_entities_for_gametype,
};
use crate::g_team::{
    CtfMapEntities, CtfSpawnKind, CtfSpawnPoint, CtfTouchOutcome, FlagCarryState, FlagStatus,
    FragBonusContext, FragBonusKind, PlayerTeamState, Team, TeamGameState,
    extract_ctf_map_entities, on_same_team, select_ctf_spawn_point, team_check_hurt_carrier,
    team_frag_bonuses, touch_flag,
};
use crate::g_trigger::{
    JumpPadEventStatus, TriggerHurtState, TriggerPushOutcome, aim_at_target, entity_abs_bounds,
    spawn_trigger_entity, trigger_hurt_touch, trigger_push_touch, trigger_teleport_touch,
};
use crate::g_utils::GEntity;
use crate::g_weapon::{
    ClipMapHost, DEFAULT_SHOTGUN_DAMAGE, GAUNTLET_DAMAGE, GAUNTLET_DISTANCE, LIGHTNING_DAMAGE,
    MACHINEGUN_DAMAGE, MACHINEGUN_SPREAD, MACHINEGUN_TEAM_DAMAGE, RAILGUN_DAMAGE,
    calc_muzzle_point, i32_to_f32, lightning_trace_endpoint, machinegun_spread_end,
    railgun_trace_endpoints, shotgun_pattern,
};

/// Default match frame step in milliseconds (20 Hz, matching `sv_fps 20`).
pub const DEFAULT_FRAME_MSEC: i32 = 50;

/// Default deterministic PRNG seed for [`MatchConfig`].
pub const DEFAULT_MATCH_SEED: i32 = 1_337;

/// Delay in milliseconds between death and player respawn.
const RESPAWN_DELAY_MS: i32 = 1_000;

/// Maximum enemy perception range in world units before line-of-sight filtering.
const MAX_BOT_SIGHT_RANGE: f32 = 2_600.0;

/// Maximum horizontal distance for direct walkable navigation graph edges.
const NAV_MAX_EDGE_DIST_XY: f32 = 820.0;

/// Maximum upward step height between directly connected waypoints.
const NAV_MAX_STEP_UP: f32 = 96.0;

/// Maximum safe drop height between directly connected waypoints.
const NAV_MAX_DROP_DOWN: f32 = 192.0;

/// Minimum distance between distinct navigation graph nodes when deduplicating.
const NAV_DEDUP_DIST: f32 = 28.0;

/// Horizontal arrival threshold for advancing along a navigation path.
const NAV_ARRIVAL_RADIUS_XY: f32 = 42.0;

/// Vertical tolerance for waypoint arrival checks.
const NAV_ARRIVAL_RADIUS_Z: f32 = 64.0;

/// Maximum horizontal distance for opportunistic nearby (`NBG`) item pickups.
const NBG_MAX_DIST_XY: f32 = 220.0;

/// Maximum vertical delta for opportunistic nearby (`NBG`) item pickups.
const NBG_MAX_DELTA_Z: f32 = 40.0;

/// Number of low-displacement movement frames before triggering unstuck recovery.
const STUCK_FRAME_THRESHOLD: u32 = 6;

/// Half-extent used for CTF flag touch checks around a flag's origin.
const FLAG_TOUCH_HALF_EXTENT_XY: f32 = 28.0;

/// Vertical half-extent used for CTF flag touch checks around a flag's origin.
const FLAG_TOUCH_HALF_EXTENT_Z: f32 = 40.0;

/// Minimum knockback lock duration in milliseconds (`PMF_TIME_KNOCKBACK`).
const MIN_KNOCKBACK_TIME_MS: i32 = 50;

/// Maximum knockback lock duration in milliseconds (`PMF_TIME_KNOCKBACK`).
const MAX_KNOCKBACK_TIME_MS: i32 = 200;

/// Interval in milliseconds between environmental lava/slime damage ticks.
const HAZARD_TICK_MS: i32 = 500;

/// Powerup slots checked for expiration each simulation frame.
const TIMED_POWERUP_SLOTS: [usize; 6] = [
    PW_QUAD,
    PW_BATTLESUIT,
    PW_HASTE,
    PW_INVIS,
    PW_REGEN,
    PW_FLIGHT,
];

/// Configuration parameters for a headless [`NativeMatchSim`] match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchConfig {
    /// Active Quake III Arena gametype (`Ffa`, `Team`, `Ctf`, etc.).
    pub gametype: GameType,
    /// Score target for FFA/Tournament/TDM (`<= 0` disables).
    pub frag_limit: i32,
    /// Capture target for CTF (`<= 0` disables).
    pub capture_limit: i32,
    /// Match time limit in minutes (`<= 0` disables).
    pub time_limit_minutes: i32,
    /// Simulation tick duration in milliseconds (`>= 1`, default `50` ms).
    pub frame_msec: i32,
    /// Deterministic PRNG seed for spawns, weapon spread, and bot controllers.
    pub seed: i32,
}

impl Default for MatchConfig {
    fn default() -> Self {
        Self {
            gametype: GameType::Ffa,
            frag_limit: DEFAULT_FRAG_LIMIT,
            capture_limit: DEFAULT_CAPTURE_LIMIT,
            time_limit_minutes: 0,
            frame_msec: DEFAULT_FRAME_MSEC,
            seed: DEFAULT_MATCH_SEED,
        }
    }
}

/// Errors returned when constructing a [`NativeMatchSim`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchSimError {
    /// Failed to parse the IBSP v46 collision map.
    InvalidBsp(CmError),
    /// Frame step duration (`frame_msec`) must be at least `1` ms.
    InvalidFrameDuration {
        /// The invalid `frame_msec` supplied in [`MatchConfig`].
        frame_msec: i32,
    },
    /// Map contained neither deathmatch nor CTF spawn points.
    NoSpawnPoints,
}

impl fmt::Display for MatchSimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBsp(err) => write!(f, "failed to load BSP collision map: {err}"),
            Self::InvalidFrameDuration { frame_msec } => {
                write!(f, "invalid frame_msec {frame_msec}: expected >= 1")
            }
            Self::NoSpawnPoints => f.write_str("map contains no usable player spawn points"),
        }
    }
}

impl std::error::Error for MatchSimError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidBsp(err) => Some(err),
            Self::InvalidFrameDuration { .. } | Self::NoSpawnPoints => None,
        }
    }
}

impl From<CmError> for MatchSimError {
    fn from(err: CmError) -> Self {
        Self::InvalidBsp(err)
    }
}

/// CTF flag interaction recorded by [`MatchEvent::FlagEvent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlagAction {
    /// Player picked up the opposing team's flag.
    PickedUp,
    /// Player dropped a carried flag upon death.
    Dropped,
    /// Player returned their own team's dropped flag to home base.
    Returned,
    /// Player captured the enemy flag at their own home base.
    Captured,
}

/// Discrete match events emitted by [`NativeMatchSim::step_frame`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchEvent {
    /// One player fragged another player.
    Frag {
        /// Client slot of the killer.
        killer: usize,
        /// Client slot of the fragged victim.
        victim: usize,
        /// `WP_*` weapon index that dealt the killing blow (`WP_NONE` for non-weapon kills).
        weapon: usize,
    },
    /// A player died to self-damage or a world hazard (`trigger_hurt`, lava, falling).
    Suicide {
        /// Client slot of the victim.
        victim: usize,
        /// `WP_*` weapon index (`WP_NONE` for environmental hazards).
        weapon: usize,
    },
    /// A player picked up a map item.
    ItemPickup {
        /// Client slot of the player who grabbed the item.
        client_num: usize,
        /// Item entity classname (e.g. `"weapon_rocketlauncher"`, `"item_health"`).
        classname: String,
    },
    /// A player was launched by a `trigger_push` jump pad.
    JumpPadLaunch {
        /// Client slot of the launched player.
        client_num: usize,
    },
    /// A player passed through a `trigger_teleport` volume.
    Teleported {
        /// Client slot of the teleported player.
        client_num: usize,
    },
    /// A player interacted with a CTF flag (`team` identifies the flag's owning team).
    FlagEvent {
        /// Client slot of the acting player.
        client_num: usize,
        /// Team owning the affected flag.
        team: Team,
        /// Flag transition that occurred.
        action: FlagAction,
    },
    /// The match reached a configured exit condition and entered intermission.
    MatchEnded {
        /// Match limit that concluded the game.
        reason: ExitReason,
    },
}

/// Simulated player or bot participating in a [`NativeMatchSim`] match.
#[derive(Clone, Debug)]
pub struct SimPlayer {
    /// Zero-based client slot index.
    pub client_num: usize,
    /// Cleaned player display name.
    pub name: String,
    /// Assigned team affiliation.
    pub team: Team,
    /// `true` for AI-controlled bots, `false` for human-controlled players.
    pub is_bot: bool,
    /// Stateful AI controller (`Some` for bots, `None` for humans).
    pub brain: Option<BotBrain>,
    /// Bot skill and combat personality profile.
    pub skill_profile: BotSkillProfile,
    /// Authoritative Quake III Arena [`PlayerState`].
    pub ps: PlayerState,
    /// Accumulated player score / frags.
    pub frags: i32,
    /// Total deaths suffered during the match.
    pub deaths: i32,
    /// Earliest server timestamp (ms) when this player can fire again.
    pub next_fire_ms: i32,
    /// Server timestamp (ms) when a dead player will respawn, if dead.
    pub respawn_at_ms: Option<i32>,
    /// Enemy flag team currently carried by this player in CTF, if any.
    pub carrying_flag: Option<Team>,
}

/// Aggregate snapshot of match state and ranked scoreboard standings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchSnapshotSummary {
    /// Current server match clock in milliseconds.
    pub time_ms: i32,
    /// Total simulation frames stepped so far.
    pub frame_count: u64,
    /// Total player-on-player frags scored during the match.
    pub total_frags: u32,
    /// Total weapon fire actions executed during the match.
    pub total_shots: u32,
    /// Total map item pickups completed during the match.
    pub total_pickups: u32,
    /// Number of projectiles currently in flight.
    pub active_missiles: usize,
    /// Ranked scoreboard rows as `(client_num, name, frags, deaths)`.
    pub standings: Vec<(usize, String, i32, i32)>,
    /// Match exit reason if the match has ended.
    pub ended: Option<ExitReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayerKind {
    Human,
    Bot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TraceBehavior {
    MovementSweep,
    WeaponTrace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CtfFlagsPresence {
    Absent,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavNodeKind {
    Item(usize),
    JumpPad(usize),
    Teleporter(usize),
    Waypoint,
    RedFlag,
    BlueFlag,
}

#[derive(Clone, Debug)]
struct NavNode {
    origin: [f32; 3],
    kind: NavNodeKind,
    neighbors: Vec<usize>,
}

#[derive(Clone, Debug)]
struct PlayerAux {
    userinfo: ClientUserInfo,
    enter_time_ms: i32,
    human_cmd: UserCmd,
    last_cmd: UserCmd,
    team_state: PlayerTeamState,
    nav_goal_node: Option<usize>,
    nav_retarget_at_ms: i32,
    prev_origin: [f32; 3],
    stuck_ticks: u32,
    unstuck_until_ms: i32,
    unstuck_yaw_dir: i8,
    next_hazard_damage_ms: i32,
}

#[derive(Clone, Debug)]
struct ActiveMissile {
    ent: GEntity,
    owner: usize,
    spec: MissileSpec,
    quad_mult: i32,
}

#[derive(Clone, Copy, Debug)]
struct PlayerCollider {
    entity_num: i32,
    mins: [f32; 3],
    maxs: [f32; 3],
    center: [f32; 3],
}

#[derive(Clone, Debug)]
struct WorldTriggers {
    entities: Vec<GEntity>,
    jump_pad_indices: Vec<usize>,
    teleporter_indices: Vec<usize>,
    hurt_triggers: Vec<(usize, TriggerHurtState)>,
}

#[derive(Clone, Copy, Debug)]
struct ShotContext {
    attacker: usize,
    attacker_i32: i32,
    muzzle: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    quad_mult: i32,
}

#[derive(Clone, Copy, Debug)]
struct DamageRequest {
    attacker: Option<usize>,
    victim: usize,
    damage: i32,
    knockback: i32,
    dir: [f32; 3],
    dflags: i32,
    weapon: usize,
}

struct MatchCollisionHost<'a> {
    clip_map: &'a ClipMap,
    colliders: &'a [PlayerCollider],
    behavior: TraceBehavior,
}

impl<'a> MatchCollisionHost<'a> {
    const fn new(
        clip_map: &'a ClipMap,
        colliders: &'a [PlayerCollider],
        behavior: TraceBehavior,
    ) -> Self {
        Self {
            clip_map,
            colliders,
            behavior,
        }
    }
}

impl PmoveHost for MatchCollisionHost<'_> {
    fn trace(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        let mut best_tr = box_trace(self.clip_map, start, end, mins, maxs, 0, mask, false);
        let mut best_ent = if best_tr.fraction < 1.0 || best_tr.startsolid || best_tr.allsolid {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };

        if (mask & CONTENTS_BODY) == 0 {
            return (best_tr, best_ent);
        }

        for collider in self.colliders {
            if collider.entity_num == pass {
                continue;
            }
            if let Some(hit) = sweep_box_against_aabb(
                start,
                end,
                mins,
                maxs,
                collider,
                best_tr.fraction,
                self.behavior,
            ) {
                best_tr = hit;
                best_ent = collider.entity_num;
            }
        }

        (best_tr, best_ent)
    }

    fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
        self.clip_map.point_contents(point, 0)
    }
}

fn plane_signbits(normal: [f32; 3]) -> u8 {
    let mut bits = 0_u8;
    for (axis, &c) in normal.iter().enumerate() {
        if c < 0.0 {
            bits |= 1_u8 << axis;
        }
    }
    bits
}

fn sweep_box_against_aabb(
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    collider: &PlayerCollider,
    max_fraction: f32,
    behavior: TraceBehavior,
) -> Option<TraceResult> {
    let exp_min = [
        collider.mins[0] - maxs[0],
        collider.mins[1] - maxs[1],
        collider.mins[2] - maxs[2],
    ];
    let exp_max = [
        collider.maxs[0] - mins[0],
        collider.maxs[1] - mins[1],
        collider.maxs[2] - mins[2],
    ];

    let delta = vector_subtract(&end, &start);
    let starts_inside = (0..3).all(|a| start[a] >= exp_min[a] && start[a] <= exp_max[a]);
    if starts_inside {
        if behavior == TraceBehavior::MovementSweep {
            let to_center = vector_subtract(&collider.center, &start);
            if dot_product(&delta, &to_center) <= 0.0 {
                return None;
            }
        }
        let ends_inside = (0..3).all(|a| end[a] >= exp_min[a] && end[a] <= exp_max[a]);
        return Some(TraceResult {
            allsolid: ends_inside,
            startsolid: true,
            fraction: 0.0,
            endpos: start,
            plane: CPlane::default(),
            surface_flags: 0,
            contents: CONTENTS_BODY,
        });
    }

    let mut t_enter = -1.0_f32;
    let mut t_exit = max_fraction;
    let mut hit_normal = [0.0_f32; 3];
    let mut hit_dist = 0.0_f32;

    for axis in 0..3 {
        let d = delta[axis];
        if d.abs() < 1.0e-7_f32 {
            if start[axis] < exp_min[axis] || start[axis] > exp_max[axis] {
                return None;
            }
            continue;
        }

        let inv_d = 1.0_f32 / d;
        let (t0, t1, axis_normal, axis_dist) = if d > 0.0 {
            (
                (exp_min[axis] - start[axis]) * inv_d,
                (exp_max[axis] - start[axis]) * inv_d,
                -1.0_f32,
                -exp_min[axis],
            )
        } else {
            (
                (exp_max[axis] - start[axis]) * inv_d,
                (exp_min[axis] - start[axis]) * inv_d,
                1.0_f32,
                exp_max[axis],
            )
        };

        if t0 > t_enter {
            t_enter = t0;
            hit_normal = [0.0; 3];
            hit_normal[axis] = axis_normal;
            hit_dist = axis_dist;
        }
        if t1 < t_exit {
            t_exit = t1;
        }
        if t_enter > t_exit {
            return None;
        }
    }

    if t_enter < 0.0 || t_enter >= max_fraction {
        return None;
    }

    let frac = if behavior == TraceBehavior::MovementSweep {
        let ray_len = vector_length(&delta);
        let backoff = if ray_len > SURFACE_CLIP_EPSILON {
            SURFACE_CLIP_EPSILON / ray_len
        } else {
            0.0
        };
        (t_enter - backoff).clamp(0.0, max_fraction)
    } else {
        t_enter.clamp(0.0, max_fraction)
    };

    let endpos = vector_ma(&start, frac, &delta);
    Some(TraceResult {
        allsolid: false,
        startsolid: false,
        fraction: frac,
        endpos,
        plane: CPlane {
            normal: hit_normal,
            dist: hit_dist,
            signbits: plane_signbits(hit_normal),
        },
        surface_flags: 0,
        contents: CONTENTS_BODY,
    })
}

/// Complete native headless Quake III Arena match simulator.
///
/// Wires together real IBSP v46 [`ClipMap`] collision, [`pmove`] player physics,
/// `trigger_push` jump pads, `trigger_teleport` teleporters, `trigger_hurt`
/// damage volumes, timed [`g_items`](crate::g_items) pickups and respawns,
/// [`g_weapon`](crate::g_weapon) hitscan and [`g_missile`](crate::g_missile)
/// projectiles, [`g_combat`](crate::g_combat) damage and knockback,
/// [`g_team`](crate::g_team) CTF flags, [`g_main`](crate::g_main) exit rules,
/// and [`BotBrain`] AI controllers.
#[derive(Debug)]
pub struct NativeMatchSim {
    config: MatchConfig,
    clip_map: ClipMap,
    dm_spawns: Vec<SpawnPoint>,
    ctf_entities: CtfMapEntities,
    ctf_flags: CtfFlagsPresence,
    team_game: TeamGameState,
    world_entities: Vec<GEntity>,
    jump_pad_indices: Vec<usize>,
    teleporter_indices: Vec<usize>,
    hurt_triggers: Vec<(usize, TriggerHurtState)>,
    items: Vec<GEntity>,
    item_rules: ItemRules,
    nav_nodes: Vec<NavNode>,
    players: Vec<SimPlayer>,
    player_aux: Vec<PlayerAux>,
    missiles: Vec<ActiveMissile>,
    time_ms: i32,
    frame_count: u64,
    total_frags: u32,
    total_shots: u32,
    total_pickups: u32,
    ended: Option<ExitReason>,
    prng_seed: i32,
}

impl NativeMatchSim {
    /// Loads a Quake III Arena IBSP v46 map from raw bytes and initializes a
    /// match simulation with `config`.
    ///
    /// Parses deathmatch and CTF spawn points, `trigger_push` jump pads,
    /// `trigger_teleport` teleporters, `trigger_hurt` volumes, and all
    /// `bg_itemlist` map pickups.
    ///
    /// # Errors
    ///
    /// Returns [`MatchSimError::InvalidFrameDuration`] if `config.frame_msec < 1`,
    /// [`MatchSimError::InvalidBsp`] if `bsp_bytes` fails IBSP v46 parsing, or
    /// [`MatchSimError::NoSpawnPoints`] if the map contains no usable spawn points.
    pub fn from_bsp_bytes(bsp_bytes: &[u8], config: MatchConfig) -> Result<Self, MatchSimError> {
        if config.frame_msec < 1 {
            return Err(MatchSimError::InvalidFrameDuration {
                frame_msec: config.frame_msec,
            });
        }
        let clip_map = ClipMap::load(bsp_bytes)?;
        Self::from_clip_map(clip_map, config)
    }

    /// Initializes a match simulation from a previously loaded [`ClipMap`].
    ///
    /// # Errors
    ///
    /// Returns [`MatchSimError::InvalidFrameDuration`] if `config.frame_msec < 1`
    /// or [`MatchSimError::NoSpawnPoints`] if the map contains no usable spawns.
    pub fn from_clip_map(clip_map: ClipMap, config: MatchConfig) -> Result<Self, MatchSimError> {
        if config.frame_msec < 1 {
            return Err(MatchSimError::InvalidFrameDuration {
                frame_msec: config.frame_msec,
            });
        }

        let mut prng_seed = if config.seed == 0 {
            DEFAULT_MATCH_SEED
        } else {
            config.seed
        };

        let gametype_id = config.gametype.as_i32();
        let raw_vars: Vec<_> = parse_entity_lump(&clip_map.entity_string)
            .into_iter()
            .filter(|vars| should_spawn_entity_for_gametype(vars, gametype_id))
            .collect();
        let spawned = spawn_map_entities_for_gametype(&clip_map.entity_string, gametype_id);
        let dm_spawns: Vec<SpawnPoint> = collect_spawn_points(&spawned)
            .into_iter()
            .filter(SpawnPoint::is_deathmatch)
            .collect();
        let ctf_entities = extract_ctf_map_entities(&raw_vars);

        let has_any_ctf_spawn = !ctf_entities.red_players.is_empty()
            || !ctf_entities.blue_players.is_empty()
            || !ctf_entities.red_spawns.is_empty()
            || !ctf_entities.blue_spawns.is_empty();
        if dm_spawns.is_empty() && !has_any_ctf_spawn {
            return Err(MatchSimError::NoSpawnPoints);
        }

        let (ctf_flags, team_game) =
            match (ctf_entities.red_flag_origin, ctf_entities.blue_flag_origin) {
                (Some(red_origin), Some(blue_origin)) => (
                    CtfFlagsPresence::Present,
                    TeamGameState::new(red_origin, blue_origin, config.capture_limit),
                ),
                _ => (
                    CtfFlagsPresence::Absent,
                    TeamGameState::new([0.0; 3], [0.0; 3], config.capture_limit),
                ),
            };

        let triggers = build_world_triggers(&clip_map, &raw_vars, &spawned, &mut prng_seed);

        let items = build_map_items(&clip_map, &spawned, &mut prng_seed);

        let nav_nodes = build_navigation_graph(
            &clip_map,
            &dm_spawns,
            &ctf_entities,
            ctf_flags,
            &triggers,
            &items,
        );

        let item_rules = ItemRules {
            gametype: config.gametype.as_i32(),
            ..ItemRules::default()
        };

        Ok(Self {
            config,
            clip_map,
            dm_spawns,
            ctf_entities,
            ctf_flags,
            team_game,
            world_entities: triggers.entities,
            jump_pad_indices: triggers.jump_pad_indices,
            teleporter_indices: triggers.teleporter_indices,
            hurt_triggers: triggers.hurt_triggers,
            items,
            item_rules,
            nav_nodes,
            players: Vec::new(),
            player_aux: Vec::new(),
            missiles: Vec::new(),
            time_ms: 0,
            frame_count: 0,
            total_frags: 0,
            total_shots: 0,
            total_pickups: 0,
            ended: None,
            prng_seed,
        })
    }

    /// Spawns an AI-controlled bot on `team` with `skill` clamped to `1.0..=5.0`
    /// and returns its `client_num`.
    pub fn add_bot(&mut self, name: &str, skill: f32, team: Team) -> usize {
        self.add_participant(name, clamp_bot_skill(skill), team, PlayerKind::Bot)
    }

    /// Spawns a human-controlled player on `team` and returns its `client_num`.
    pub fn add_human(&mut self, name: &str, team: Team) -> usize {
        self.add_participant(name, 4.0, team, PlayerKind::Human)
    }

    /// Updates the pending [`UserCmd`] consumed by human player `client_num` on
    /// subsequent simulation frames.
    pub fn set_human_cmd(&mut self, client_num: usize, cmd: UserCmd) {
        if let Some(aux) = self.player_aux.get_mut(client_num) {
            aux.human_cmd = cmd;
        }
    }

    /// Advances the match simulation by one `config.frame_msec` tick and returns
    /// all [`MatchEvent`] values emitted during that frame.
    pub fn step_frame(&mut self) -> Vec<MatchEvent> {
        if self.ended.is_some() {
            return Vec::new();
        }

        self.time_ms = self.time_ms.saturating_add(self.config.frame_msec);
        self.frame_count = self.frame_count.saturating_add(1);
        let mut events = Vec::new();

        self.respawn_ready_players();
        self.expire_powerups();
        self.respawn_ready_items();

        let cmds = self.build_frame_commands();
        let (fire_requests, hazard_damage) = self.step_players_pmove(&cmds);

        for req in hazard_damage {
            self.apply_damage(req, &mut events);
        }

        self.process_triggers(&mut events);
        self.process_item_pickups(&mut events);
        self.process_ctf_flags(&mut events);

        for (shooter, weapon) in fire_requests {
            self.execute_weapon_fire(shooter, weapon, &mut events);
        }

        self.step_missiles(&mut events);
        self.update_ranks_and_exit_rules(&mut events);

        events
    }

    /// Runs the simulation for up to `frames` ticks, stopping early if a match
    /// exit condition triggers, and returns a [`MatchSnapshotSummary`].
    pub fn run_for_frames(&mut self, frames: usize) -> MatchSnapshotSummary {
        for _ in 0..frames {
            if self.ended.is_some() {
                break;
            }
            let _ = self.step_frame();
        }
        self.summary()
    }

    /// Builds a [`MatchSnapshotSummary`] reflecting the current simulation state.
    #[must_use]
    pub fn summary(&self) -> MatchSnapshotSummary {
        let mut rows = self.build_score_rows();
        let rank_summary = calculate_ranks_for_gametype(
            &mut rows,
            self.config.gametype,
            self.team_game.red_score,
            self.team_game.blue_score,
        );

        let standings = rank_summary
            .sorted_clients
            .iter()
            .filter_map(|&cid| usize::try_from(cid).ok())
            .filter_map(|idx| {
                self.players
                    .get(idx)
                    .map(|p| (p.client_num, p.name.clone(), p.frags, p.deaths))
            })
            .collect();

        MatchSnapshotSummary {
            time_ms: self.time_ms,
            frame_count: self.frame_count,
            total_frags: self.total_frags,
            total_shots: self.total_shots,
            total_pickups: self.total_pickups,
            active_missiles: self.missiles.len(),
            standings,
            ended: self.ended,
        }
    }

    /// Returns the active [`MatchConfig`].
    #[must_use]
    pub const fn config(&self) -> &MatchConfig {
        &self.config
    }

    /// Returns the current match clock in milliseconds.
    #[must_use]
    pub const fn time_ms(&self) -> i32 {
        self.time_ms
    }

    /// Returns the number of simulation frames executed so far.
    #[must_use]
    pub const fn frame_count(&self) -> u64 {
        self.frame_count
    }

    /// Returns the [`ExitReason`] if the match has ended.
    #[must_use]
    pub const fn ended(&self) -> Option<ExitReason> {
        self.ended
    }

    /// Returns a slice of all connected simulated players.
    #[must_use]
    pub fn players(&self) -> &[SimPlayer] {
        &self.players
    }

    /// Returns an immutable reference to player `client_num`.
    #[must_use]
    pub fn player(&self, client_num: usize) -> Option<&SimPlayer> {
        self.players.get(client_num)
    }

    /// Returns a mutable reference to player `client_num`.
    pub fn player_mut(&mut self, client_num: usize) -> Option<&mut SimPlayer> {
        self.players.get_mut(client_num)
    }

    /// Returns the active [`TeamGameState`] tracking CTF flags and team scores.
    #[must_use]
    pub const fn team_game(&self) -> &TeamGameState {
        &self.team_game
    }

    /// Returns the loaded BSP [`ClipMap`].
    #[must_use]
    pub const fn clip_map(&self) -> &ClipMap {
        &self.clip_map
    }

    /// Returns the total number of parsed deathmatch and CTF spawn points.
    #[must_use]
    pub fn spawn_point_count(&self) -> usize {
        self.dm_spawns.len()
            + self.ctf_entities.red_players.len()
            + self.ctf_entities.blue_players.len()
            + self.ctf_entities.red_spawns.len()
            + self.ctf_entities.blue_spawns.len()
    }

    /// Returns the number of active map pickup items loaded from the BSP.
    #[must_use]
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Returns the number of loaded `trigger_push` jump pads.
    #[must_use]
    pub fn jump_pad_count(&self) -> usize {
        self.jump_pad_indices.len()
    }

    /// Returns the number of loaded `trigger_teleport` volumes.
    #[must_use]
    pub fn teleporter_count(&self) -> usize {
        self.teleporter_indices.len()
    }

    /// Returns the number of loaded `trigger_hurt` damage volumes.
    #[must_use]
    pub fn hurt_trigger_count(&self) -> usize {
        self.hurt_triggers.len()
    }

    /// Returns the number of projectiles currently in flight.
    #[must_use]
    pub fn active_missile_count(&self) -> usize {
        self.missiles.len()
    }

    /// Returns `true` if both `team_CTF_redflag` and `team_CTF_blueflag` loaded.
    #[must_use]
    pub const fn has_ctf_flags(&self) -> bool {
        matches!(self.ctf_flags, CtfFlagsPresence::Present)
    }

    fn add_participant(&mut self, name: &str, skill: f32, team: Team, kind: PlayerKind) -> usize {
        let client_num = self.players.len();
        let client_num_i32 = i32::try_from(client_num).unwrap_or(0);
        let cleaned_name = clean_client_name(name);
        let is_bot = matches!(kind, PlayerKind::Bot);

        let userinfo = ClientUserInfo {
            name: cleaned_name.clone(),
            handicap: DEFAULT_HANDICAP,
            is_bot,
            ..ClientUserInfo::default()
        };

        let spot = self.choose_spawn_point(team, SpawnKind::Initial, None);
        let mut ps = client_spawn(
            client_num_i32,
            &userinfo,
            team.to_i32(),
            self.config.gametype.as_i32(),
            &spot,
            self.time_ms,
        );
        // Allow newly joined players to act immediately without holding an extra
        // attack-release frame on match start.
        ps.pm_flags &= !PMF_RESPAWNED;
        ps.pm_time = 0;

        let skill_profile = BotSkillProfile::for_skill(skill);
        let brain = match kind {
            PlayerKind::Bot => {
                let bot_seed = q_rand(&mut self.prng_seed)
                    .wrapping_mul(1_664_525)
                    .wrapping_add(client_num_i32.wrapping_add(1));
                Some(BotBrain::with_seed(skill_profile, bot_seed))
            }
            PlayerKind::Human => None,
        };

        let default_cmd = UserCmd {
            server_time: self.time_ms,
            weapon: u8::try_from(ps.weapon).unwrap_or(0),
            ..UserCmd::default()
        };

        self.players.push(SimPlayer {
            client_num,
            name: cleaned_name,
            team,
            is_bot,
            brain,
            skill_profile,
            ps,
            frags: 0,
            deaths: 0,
            next_fire_ms: self.time_ms,
            respawn_at_ms: None,
            carrying_flag: None,
        });

        self.player_aux.push(PlayerAux {
            userinfo,
            enter_time_ms: self.time_ms,
            human_cmd: default_cmd,
            last_cmd: default_cmd,
            team_state: PlayerTeamState::default(),
            nav_goal_node: None,
            nav_retarget_at_ms: 0,
            prev_origin: spot.origin,
            stuck_ticks: 0,
            unstuck_until_ms: 0,
            unstuck_yaw_dir: if client_num.is_multiple_of(2) { 1 } else { -1 },
            next_hazard_damage_ms: 0,
        });

        client_num
    }

    fn occupied_player_origins(&self, ignore_client: Option<usize>) -> Vec<[f32; 3]> {
        self.players
            .iter()
            .filter(|p| {
                ignore_client != Some(p.client_num)
                    && p.team != Team::Spectator
                    && p.ps.stats[STAT_HEALTH] > 0
            })
            .map(|p| p.ps.origin)
            .collect()
    }

    fn choose_spawn_point(
        &mut self,
        team: Team,
        kind: SpawnKind,
        avoid_point: Option<[f32; 3]>,
    ) -> SpawnPoint {
        let occupied = self.occupied_player_origins(None);

        if self.config.gametype.is_ctf() && team.is_playing_team() {
            let (primary, fallback) = match (team, kind) {
                (Team::Blue, SpawnKind::Initial) => (
                    &self.ctf_entities.blue_players,
                    &self.ctf_entities.blue_spawns,
                ),
                (Team::Blue, SpawnKind::Respawn) => (
                    &self.ctf_entities.blue_spawns,
                    &self.ctf_entities.blue_players,
                ),
                (Team::Red, SpawnKind::Respawn) => (
                    &self.ctf_entities.red_spawns,
                    &self.ctf_entities.red_players,
                ),
                _ => (
                    &self.ctf_entities.red_players,
                    &self.ctf_entities.red_spawns,
                ),
            };

            if let Some(spot) =
                pick_unoccupied_ctf_spawn(primary, team, &occupied, &mut self.prng_seed).or_else(
                    || pick_unoccupied_ctf_spawn(fallback, team, &occupied, &mut self.prng_seed),
                )
            {
                return spot;
            }
        }

        let chosen = match (kind, avoid_point) {
            (SpawnKind::Initial, _) if self.players.is_empty() => {
                select_initial_spawn_point(&self.dm_spawns, &occupied, &mut self.prng_seed)
            }
            (SpawnKind::Respawn, Some(avoid)) => {
                select_spawn_point(&self.dm_spawns, avoid, &occupied, &mut self.prng_seed)
            }
            _ => {
                select_random_furthest_spawn_point(&self.dm_spawns, &occupied, &mut self.prng_seed)
            }
        };

        if let Some(spot) = chosen {
            return spot;
        }

        // Fall back to any CTF spawn pad if a CTF-only map is launched in FFA/TDM.
        let any_ctf = self
            .ctf_entities
            .red_players
            .first()
            .or_else(|| self.ctf_entities.blue_players.first())
            .or_else(|| self.ctf_entities.red_spawns.first())
            .or_else(|| self.ctf_entities.blue_spawns.first());

        if let Some(pad) = any_ctf {
            return SpawnPoint {
                origin: [pad.origin[0], pad.origin[1], pad.origin[2] + 9.0],
                angles: pad.angles,
                spawnflags: 0,
                classname: "info_player_deathmatch".to_owned(),
            };
        }

        SpawnPoint::default()
    }

    fn respawn_ready_players(&mut self) {
        let ready: Vec<(usize, Team, [f32; 3])> = self
            .players
            .iter()
            .filter_map(|p| {
                let ready_at = p.respawn_at_ms?;
                (self.time_ms >= ready_at).then_some((p.client_num, p.team, p.ps.origin))
            })
            .collect();

        for (idx, team, death_origin) in ready {
            let spot = self.choose_spawn_point(team, SpawnKind::Respawn, Some(death_origin));
            let client_num_i32 = i32::try_from(idx).unwrap_or(0);
            let Some(userinfo) = self.player_aux.get(idx).map(|aux| aux.userinfo.clone()) else {
                continue;
            };

            if let Some(player) = self.players.get_mut(idx) {
                let mut new_ps = client_respawn(
                    &player.ps,
                    client_num_i32,
                    &userinfo,
                    team.to_i32(),
                    self.config.gametype.as_i32(),
                    &spot,
                    self.time_ms,
                );
                new_ps.pm_flags &= !PMF_RESPAWNED;
                new_ps.pm_time = 0;
                player.ps = new_ps;
                player.respawn_at_ms = None;
                player.carrying_flag = None;
                player.next_fire_ms = self.time_ms;
            }
            if let Some(aux) = self.player_aux.get_mut(idx) {
                aux.prev_origin = spot.origin;
                aux.stuck_ticks = 0;
                aux.unstuck_until_ms = 0;
                aux.nav_goal_node = None;
                aux.nav_retarget_at_ms = 0;
            }
        }
    }

    fn expire_powerups(&mut self) {
        for player in &mut self.players {
            for slot in TIMED_POWERUP_SLOTS {
                if let Some(until) = player.ps.powerups.get_mut(slot)
                    && *until > 0
                    && *until <= self.time_ms
                {
                    *until = 0;
                }
            }
        }
    }

    fn respawn_ready_items(&mut self) {
        for ent in &mut self.items {
            if ent.inuse && ent.nextthink > 0 && self.time_ms >= ent.nextthink {
                let _ = respawn_item(ent);
            }
        }
    }

    fn build_frame_commands(&mut self) -> Vec<UserCmd> {
        let count = self.players.len();
        let mut cmds = Vec::with_capacity(count);

        for idx in 0..count {
            let is_bot = self.players[idx].is_bot;
            if !is_bot {
                let mut cmd = self.player_aux[idx].human_cmd;
                cmd.server_time = self.time_ms;
                if cmd.weapon == 0 {
                    cmd.weapon = u8::try_from(self.players[idx].ps.weapon).unwrap_or(0);
                }
                self.player_aux[idx].last_cmd = cmd;
                cmds.push(cmd);
                continue;
            }

            let perception = self.build_bot_perception(idx);
            let mut cmd = if let Some(brain) = self.players[idx].brain.as_mut() {
                let decision = brain.think(&perception, Some(&self.clip_map));
                let mut usercmd = decision.usercmd;
                usercmd.server_time = self.time_ms;
                // Match C `BotInputToUserCommand`: compensate for `ps.delta_angles` so
                // `pm_update_view_angles` lands on the bot's intended world angles.
                for axis in 0..3 {
                    usercmd.angles[axis] =
                        usercmd.angles[axis].wrapping_sub(self.players[idx].ps.delta_angles[axis]);
                }
                usercmd
            } else {
                UserCmd {
                    server_time: self.time_ms,
                    weapon: u8::try_from(self.players[idx].ps.weapon).unwrap_or(0),
                    ..UserCmd::default()
                }
            };

            self.apply_bot_stuck_recovery(idx, &mut cmd);
            self.player_aux[idx].last_cmd = cmd;
            cmds.push(cmd);
        }

        cmds
    }

    fn build_bot_perception(&mut self, bot_idx: usize) -> BotWorldPerception {
        let bot_origin = self.players[bot_idx].ps.origin;
        let bot_velocity = self.players[bot_idx].ps.velocity;
        let bot_viewangles = self.players[bot_idx].ps.viewangles;
        let bot_health = self.players[bot_idx].ps.stats[STAT_HEALTH];
        let bot_armor = self.players[bot_idx].ps.stats[STAT_ARMOR];
        let bot_weapon = usize::try_from(self.players[bot_idx].ps.weapon).unwrap_or(WP_MACHINEGUN);
        let bot_weapons_mask = self.players[bot_idx].ps.stats[STAT_WEAPONS];
        let bot_ammo = self.players[bot_idx].ps.ammo;
        let bot_team = self.players[bot_idx].team;
        let carrying_flag = self.players[bot_idx].carrying_flag;

        let mut enemies = Vec::new();
        for other in &self.players {
            if other.client_num == bot_idx || other.team == Team::Spectator {
                continue;
            }
            if on_same_team(self.config.gametype.as_i32(), bot_team, other.team) {
                continue;
            }
            let dist = distance_3d(bot_origin, other.ps.origin);
            let alive = other.ps.stats[STAT_HEALTH] > 0 && other.ps.pm_type == PM_NORMAL;
            let visible = alive && dist <= MAX_BOT_SIGHT_RANGE;
            enemies.push(BotEnemyObservation {
                entity_num: i32::try_from(other.client_num).unwrap_or(0),
                origin: other.ps.origin,
                velocity: other.ps.velocity,
                visible,
                health_estimate: other.ps.stats[STAT_HEALTH],
                distance: dist,
                last_seen_ms: self.time_ms,
            });
        }

        let (ltg_goal, nbg_goal) = if bot_health > 0 {
            self.select_bot_goals(bot_idx, bot_origin, bot_team, carrying_flag)
        } else {
            (None, None)
        };

        BotWorldPerception {
            origin: bot_origin,
            velocity: bot_velocity,
            viewangles: bot_viewangles,
            health: bot_health,
            armor: bot_armor,
            weapon: bot_weapon,
            weapons_mask: bot_weapons_mask,
            ammo: bot_ammo,
            now_ms: self.time_ms,
            enemies,
            ltg_goal,
            nbg_goal,
            in_intermission: self.ended.is_some(),
        }
    }

    fn select_bot_goals(
        &mut self,
        bot_idx: usize,
        origin: [f32; 3],
        team: Team,
        carrying_flag: Option<Team>,
    ) -> (Option<BotGoalTarget>, Option<BotGoalTarget>) {
        // Check for an opportunistic, directly walkable nearby item on the same floor.
        let nbg_goal = self.find_nearby_item_goal(bot_idx, origin);

        if self.nav_nodes.is_empty() {
            return (nbg_goal, None);
        }

        let start_node = self.nearest_nav_node(origin);
        let need_new_goal = self.player_aux[bot_idx]
            .nav_goal_node
            .is_none_or(|goal_idx| {
                self.time_ms >= self.player_aux[bot_idx].nav_retarget_at_ms
                    || self.has_reached_nav_node(origin, goal_idx)
                    || !self.is_nav_goal_desirable(goal_idx)
            });

        if need_new_goal {
            let chosen = self.choose_nav_goal_node(bot_idx, start_node, team, carrying_flag);
            self.player_aux[bot_idx].nav_goal_node = chosen;
            self.player_aux[bot_idx].nav_retarget_at_ms = self.time_ms.saturating_add(4_500);
        }

        let goal_node = self.player_aux[bot_idx].nav_goal_node;
        let ltg_goal = goal_node.and_then(|target_idx| {
            let next_idx = self
                .next_hop_toward(start_node, target_idx)
                .unwrap_or(target_idx);
            let node = self.nav_nodes.get(next_idx)?;
            let target_origin = if self.has_reached_nav_node(origin, next_idx) {
                self.nav_nodes
                    .get(target_idx)
                    .map_or(node.origin, |g| g.origin)
            } else {
                node.origin
            };
            Some(BotGoalTarget {
                origin: target_origin,
                item_importance: 75.0,
                is_nearby: false,
            })
        });

        (ltg_goal, nbg_goal)
    }

    fn find_nearby_item_goal(&self, bot_idx: usize, origin: [f32; 3]) -> Option<BotGoalTarget> {
        let ps = &self.players[bot_idx].ps;
        let mut best: Option<(f32, [f32; 3], f32)> = None;

        for ent in &self.items {
            if !ent.inuse || (ent.s.e_flags & EF_NODRAW) != 0 {
                continue;
            }
            let Some((_, item)) = item_for_entity(ent) else {
                continue;
            };
            if !bot_wants_item(ps, item) {
                continue;
            }
            let delta = vector_subtract(&ent.current_origin, &origin);
            let dist_xy = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
            if dist_xy <= 28.0 || dist_xy > NBG_MAX_DIST_XY || delta[2].abs() > NBG_MAX_DELTA_Z {
                continue;
            }
            if !is_direct_segment_clear(&self.clip_map, origin, ent.current_origin) {
                continue;
            }
            let importance = item_priority(item);
            let score = importance / (dist_xy + 40.0);
            if best.is_none_or(|(best_score, _, _)| score > best_score) {
                best = Some((score, ent.current_origin, importance));
            }
        }

        best.map(|(_, item_origin, importance)| BotGoalTarget {
            origin: item_origin,
            item_importance: importance,
            is_nearby: true,
        })
    }

    fn nearest_nav_node(&self, origin: [f32; 3]) -> usize {
        let mut best_idx = 0_usize;
        let mut best_cost = f32::INFINITY;

        for (idx, node) in self.nav_nodes.iter().enumerate() {
            let dx = node.origin[0] - origin[0];
            let dy = node.origin[1] - origin[1];
            let dz = node.origin[2] - origin[2];
            // Prefer nodes on the same vertical level.
            let cost = (dx * dx + dy * dy).sqrt() + dz.abs() * 2.5;
            if cost < best_cost {
                best_cost = cost;
                best_idx = idx;
            }
        }

        best_idx
    }

    fn has_reached_nav_node(&self, origin: [f32; 3], node_idx: usize) -> bool {
        let Some(node) = self.nav_nodes.get(node_idx) else {
            return true;
        };
        let dx = node.origin[0] - origin[0];
        let dy = node.origin[1] - origin[1];
        let dz = (node.origin[2] - origin[2]).abs();
        (dx * dx + dy * dy).sqrt() <= NAV_ARRIVAL_RADIUS_XY && dz <= NAV_ARRIVAL_RADIUS_Z
    }

    fn is_nav_goal_desirable(&self, node_idx: usize) -> bool {
        let Some(node) = self.nav_nodes.get(node_idx) else {
            return false;
        };
        match node.kind {
            NavNodeKind::Item(item_idx) => self
                .items
                .get(item_idx)
                .is_some_and(|e| e.inuse && (e.s.e_flags & EF_NODRAW) == 0),
            NavNodeKind::JumpPad(_)
            | NavNodeKind::Teleporter(_)
            | NavNodeKind::Waypoint
            | NavNodeKind::RedFlag
            | NavNodeKind::BlueFlag => true,
        }
    }

    fn choose_nav_goal_node(
        &mut self,
        bot_idx: usize,
        start_node: usize,
        team: Team,
        carrying_flag: Option<Team>,
    ) -> Option<usize> {
        let reachable = self.reachable_distances(start_node);

        // In CTF, prioritize flag objectives when carrying or attacking/recovering.
        if self.config.gametype.is_ctf() && self.ctf_flags == CtfFlagsPresence::Present {
            let desired_flag_kind = if carrying_flag.is_some() {
                match team {
                    Team::Red => Some(NavNodeKind::RedFlag),
                    Team::Blue => Some(NavNodeKind::BlueFlag),
                    Team::Free | Team::Spectator => None,
                }
            } else if self.team_game.flag_status(team) == Some(FlagStatus::Dropped) {
                match team {
                    Team::Red => Some(NavNodeKind::RedFlag),
                    Team::Blue => Some(NavNodeKind::BlueFlag),
                    Team::Free | Team::Spectator => None,
                }
            } else {
                match team.other_team() {
                    Team::Red => Some(NavNodeKind::RedFlag),
                    Team::Blue => Some(NavNodeKind::BlueFlag),
                    Team::Free | Team::Spectator => None,
                }
            };

            if let Some(flag_kind) = desired_flag_kind
                && let Some(idx) = self
                    .nav_nodes
                    .iter()
                    .position(|node| node.kind == flag_kind)
                && idx != start_node
            {
                return Some(idx);
            }
        }

        let ps = &self.players[bot_idx].ps;
        let mut candidates: Vec<(f32, usize)> = Vec::new();

        for (idx, node) in self.nav_nodes.iter().enumerate() {
            if idx == start_node {
                continue;
            }
            let hops = reachable.get(idx).copied().flatten();
            let reach_scale = match hops {
                Some(h) => 1.0 / (1.0 + i32_to_f32(i32::try_from(h).unwrap_or(10)) * 0.35),
                None => 0.05,
            };

            let base_weight = match node.kind {
                NavNodeKind::Item(item_idx) => {
                    let Some(ent) = self.items.get(item_idx) else {
                        continue;
                    };
                    if !ent.inuse || (ent.s.e_flags & EF_NODRAW) != 0 {
                        continue;
                    }
                    let Some((_, item)) = item_for_entity(ent) else {
                        continue;
                    };
                    if !bot_wants_item(ps, item) {
                        continue;
                    }
                    item_priority(item)
                }
                NavNodeKind::JumpPad(_) => 68.0,
                NavNodeKind::Teleporter(_) => 48.0,
                NavNodeKind::Waypoint => 22.0,
                NavNodeKind::RedFlag | NavNodeKind::BlueFlag => 40.0,
            };

            let jitter = 0.75 + 0.5 * (i32_to_f32(q_rand(&mut self.prng_seed) & 0x3ff) / 1024.0);
            let score = base_weight * reach_scale * jitter;
            candidates.push((score, idx));
        }

        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        candidates.first().map(|&(_, idx)| idx)
    }

    fn reachable_distances(&self, start: usize) -> Vec<Option<usize>> {
        let mut dist = vec![None; self.nav_nodes.len()];
        if start >= self.nav_nodes.len() {
            return dist;
        }
        let mut queue = VecDeque::new();
        dist[start] = Some(0);
        queue.push_back(start);

        while let Some(curr) = queue.pop_front() {
            let next_d = dist[curr].unwrap_or(0).saturating_add(1);
            for &nbr in &self.nav_nodes[curr].neighbors {
                if dist.get(nbr).is_some_and(Option::is_none) {
                    dist[nbr] = Some(next_d);
                    queue.push_back(nbr);
                }
            }
        }
        dist
    }

    fn next_hop_toward(&self, start: usize, goal: usize) -> Option<usize> {
        if start == goal || start >= self.nav_nodes.len() || goal >= self.nav_nodes.len() {
            return None;
        }
        let mut parent: Vec<Option<usize>> = vec![None; self.nav_nodes.len()];
        let mut visited = vec![false; self.nav_nodes.len()];
        let mut queue = VecDeque::new();
        visited[start] = true;
        queue.push_back(start);

        while let Some(curr) = queue.pop_front() {
            if curr == goal {
                let mut hop = goal;
                while let Some(prev) = parent[hop] {
                    if prev == start {
                        return Some(hop);
                    }
                    hop = prev;
                }
                return Some(goal);
            }
            for &nbr in &self.nav_nodes[curr].neighbors {
                if !visited[nbr] {
                    visited[nbr] = true;
                    parent[nbr] = Some(curr);
                    queue.push_back(nbr);
                }
            }
        }
        None
    }

    fn apply_bot_stuck_recovery(&mut self, idx: usize, cmd: &mut UserCmd) {
        let ps = &self.players[idx].ps;
        if ps.stats[STAT_HEALTH] <= 0 || ps.pm_type != PM_NORMAL {
            self.player_aux[idx].stuck_ticks = 0;
            return;
        }

        let prev = self.player_aux[idx].prev_origin;
        let moved_xy = ((ps.origin[0] - prev[0]).powi(2) + (ps.origin[1] - prev[1]).powi(2)).sqrt();
        self.player_aux[idx].prev_origin = ps.origin;

        let wants_move = cmd.forward_move != 0 || cmd.right_move != 0;
        let on_ground = ps.ground_entity_num != ENTITYNUM_NONE;
        if wants_move && on_ground && moved_xy < 2.5 {
            self.player_aux[idx].stuck_ticks = self.player_aux[idx].stuck_ticks.saturating_add(1);
        } else {
            self.player_aux[idx].stuck_ticks = 0;
        }

        if self.player_aux[idx].stuck_ticks >= STUCK_FRAME_THRESHOLD {
            self.player_aux[idx].stuck_ticks = 0;
            self.player_aux[idx].unstuck_until_ms = self.time_ms.saturating_add(450);
            self.player_aux[idx].unstuck_yaw_dir = -self.player_aux[idx].unstuck_yaw_dir;
            self.player_aux[idx].nav_goal_node = None;
            self.player_aux[idx].nav_retarget_at_ms = self.time_ms;
        }

        if self.time_ms < self.player_aux[idx].unstuck_until_ms {
            cmd.right_move = self.player_aux[idx].unstuck_yaw_dir.saturating_mul(110);
            cmd.forward_move = 90;
            cmd.up_move = 127;
        }
    }

    fn collect_player_colliders(&self) -> Vec<PlayerCollider> {
        self.players
            .iter()
            .filter(|p| p.team != Team::Spectator && p.ps.stats[STAT_HEALTH] > 0)
            .map(|p| {
                let mins = vector_add(&p.ps.origin, &PLAYER_MINS);
                let maxs = vector_add(&p.ps.origin, &PLAYER_MAXS);
                let center = [
                    f32::midpoint(mins[0], maxs[0]),
                    f32::midpoint(mins[1], maxs[1]),
                    f32::midpoint(mins[2], maxs[2]),
                ];
                PlayerCollider {
                    entity_num: i32::try_from(p.client_num).unwrap_or(0),
                    mins,
                    maxs,
                    center,
                }
            })
            .collect()
    }

    fn step_players_pmove(
        &mut self,
        cmds: &[UserCmd],
    ) -> (Vec<(usize, usize)>, Vec<DamageRequest>) {
        let mut fire_requests = Vec::new();
        let mut hazard_damage = Vec::new();

        for idx in 0..self.players.len() {
            let Some(&cmd) = cmds.get(idx) else {
                continue;
            };
            let colliders = self.collect_player_colliders();
            let ps_snapshot = self.players[idx].ps;
            let alive = ps_snapshot.stats[STAT_HEALTH] > 0 && ps_snapshot.pm_type == PM_NORMAL;

            let gauntlet_hit = if alive
                && usize::try_from(ps_snapshot.weapon).ok() == Some(WP_GAUNTLET)
                && (cmd.buttons & BUTTON_ATTACK) != 0
                && ps_snapshot.weapon_time <= 0
            {
                let mut host =
                    MatchCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
                check_gauntlet_hit(&mut host, &ps_snapshot).is_some()
            } else {
                false
            };

            let mut pm = Pmove {
                ps: ps_snapshot,
                cmd,
                tracemask: if alive {
                    MASK_PLAYERSOLID
                } else {
                    MASK_DEADSOLID
                },
                gauntlet_hit,
                mins: PLAYER_MINS,
                maxs: PLAYER_MAXS,
                ..Pmove::default()
            };

            let prev_event_seq = pm.ps.event_sequence;
            let mut move_host =
                MatchCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::MovementSweep);
            pmove(&mut pm, &mut move_host);

            // Clear `jumppad_ent` once landed on solid ground so the pad can be reused.
            if pm.ps.ground_entity_num != ENTITYNUM_NONE {
                pm.ps.jumppad_ent = 0;
            }

            let new_events = extract_recent_events(&pm.ps, prev_event_seq);
            let watertype = pm.watertype;
            let waterlevel = pm.waterlevel;
            self.players[idx].ps = pm.ps;

            if alive {
                self.collect_pmove_events_and_hazards(
                    idx,
                    &new_events,
                    watertype,
                    waterlevel,
                    &mut fire_requests,
                    &mut hazard_damage,
                );
            }
        }

        (fire_requests, hazard_damage)
    }

    fn collect_pmove_events_and_hazards(
        &mut self,
        idx: usize,
        new_events: &[i32],
        watertype: i32,
        waterlevel: i32,
        fire_requests: &mut Vec<(usize, usize)>,
        hazard_damage: &mut Vec<DamageRequest>,
    ) {
        for &ev in new_events {
            match ev {
                EV_FIRE_WEAPON => {
                    if self.time_ms >= self.players[idx].next_fire_ms {
                        let weapon =
                            usize::try_from(self.players[idx].ps.weapon).unwrap_or(WP_NONE);
                        if weapon != WP_NONE {
                            self.players[idx].next_fire_ms = self
                                .time_ms
                                .saturating_add(self.players[idx].ps.weapon_time.max(0));
                            fire_requests.push((idx, weapon));
                        }
                    }
                }
                EV_FALL_MEDIUM => {
                    hazard_damage.push(DamageRequest {
                        attacker: None,
                        victim: idx,
                        damage: FALL_MEDIUM_DAMAGE,
                        knockback: 0,
                        dir: [0.0; 3],
                        dflags: DAMAGE_NO_ARMOR | DAMAGE_NO_KNOCKBACK,
                        weapon: WP_NONE,
                    });
                }
                EV_FALL_FAR => {
                    hazard_damage.push(DamageRequest {
                        attacker: None,
                        victim: idx,
                        damage: FALL_FAR_DAMAGE,
                        knockback: 0,
                        dir: [0.0; 3],
                        dflags: DAMAGE_NO_ARMOR | DAMAGE_NO_KNOCKBACK,
                        weapon: WP_NONE,
                    });
                }
                _ => {}
            }
        }

        if waterlevel <= 0 || self.time_ms < self.player_aux[idx].next_hazard_damage_ms {
            return;
        }
        let hazard_dmg = if (watertype & CONTENTS_LAVA) != 0 {
            Some(LAVA_DAMAGE_PER_LEVEL.saturating_mul(waterlevel))
        } else if (watertype & CONTENTS_SLIME) != 0 {
            Some(SLIME_DAMAGE_PER_LEVEL.saturating_mul(waterlevel))
        } else {
            None
        };
        if let Some(damage) = hazard_dmg {
            self.player_aux[idx].next_hazard_damage_ms =
                self.time_ms.saturating_add(HAZARD_TICK_MS);
            hazard_damage.push(DamageRequest {
                attacker: None,
                victim: idx,
                damage,
                knockback: 0,
                dir: [0.0; 3],
                dflags: DAMAGE_NO_KNOCKBACK,
                weapon: WP_NONE,
            });
        }
    }

    fn process_triggers(&mut self, events: &mut Vec<MatchEvent>) {
        let mut trigger_damage = Vec::new();

        for idx in 0..self.players.len() {
            if self.players[idx].ps.stats[STAT_HEALTH] <= 0
                || self.players[idx].ps.pm_type != PM_NORMAL
            {
                continue;
            }

            let mut p_mins = vector_add(&self.players[idx].ps.origin, &PLAYER_MINS);
            let mut p_maxs = vector_add(&self.players[idx].ps.origin, &PLAYER_MAXS);

            self.process_player_jump_pads(idx, p_mins, p_maxs, events);
            self.process_player_teleporters(
                idx,
                &mut p_mins,
                &mut p_maxs,
                events,
                &mut trigger_damage,
            );
            self.process_player_hurt_triggers(idx, p_mins, p_maxs, &mut trigger_damage);
        }

        for req in trigger_damage {
            self.apply_damage(req, events);
        }
    }

    fn process_player_jump_pads(
        &mut self,
        idx: usize,
        p_mins: [f32; 3],
        p_maxs: [f32; 3],
        events: &mut Vec<MatchEvent>,
    ) {
        for &pad_ent_idx in &self.jump_pad_indices {
            let Some(trig) = self.world_entities.get(pad_ent_idx) else {
                continue;
            };
            if !trig.inuse {
                continue;
            }
            let (t_mins, t_maxs) = entity_abs_bounds(trig);
            if bounds_intersect(&p_mins, &p_maxs, &t_mins, &t_maxs) {
                let outcome = trigger_push_touch(trig, &mut self.players[idx].ps);
                if let TriggerPushOutcome::Pushed {
                    event_status: JumpPadEventStatus::Emitted,
                    ..
                } = outcome
                {
                    self.players[idx].ps.ground_entity_num = ENTITYNUM_NONE;
                    self.player_aux[idx].nav_goal_node = None;
                    events.push(MatchEvent::JumpPadLaunch { client_num: idx });
                }
            }
        }
    }

    fn process_player_teleporters(
        &mut self,
        idx: usize,
        p_mins: &mut [f32; 3],
        p_maxs: &mut [f32; 3],
        events: &mut Vec<MatchEvent>,
        trigger_damage: &mut Vec<DamageRequest>,
    ) {
        for &tele_ent_idx in &self.teleporter_indices {
            let Some(trig) = self.world_entities.get(tele_ent_idx) else {
                continue;
            };
            if !trig.inuse {
                continue;
            }
            let (t_mins, t_maxs) = entity_abs_bounds(trig);
            if !bounds_intersect(p_mins, p_maxs, &t_mins, &t_maxs) {
                continue;
            }
            let cmd_angles = self.player_aux[idx].last_cmd.angles;
            let team_i32 = self.players[idx].team.to_i32();
            let Some(outcome) = trigger_teleport_touch(
                trig,
                &self.world_entities,
                &mut self.players[idx].ps,
                cmd_angles,
                team_i32,
                &mut self.prng_seed,
            ) else {
                continue;
            };

            self.player_aux[idx].prev_origin = outcome.destination_origin;
            self.player_aux[idx].nav_goal_node = None;
            *p_mins = vector_add(&outcome.destination_origin, &PLAYER_MINS);
            *p_maxs = vector_add(&outcome.destination_origin, &PLAYER_MAXS);
            events.push(MatchEvent::Teleported { client_num: idx });

            for (other_idx, other) in self.players.iter().enumerate() {
                if other_idx == idx || other.ps.stats[STAT_HEALTH] <= 0 {
                    continue;
                }
                let o_mins = vector_add(&other.ps.origin, &PLAYER_MINS);
                let o_maxs = vector_add(&other.ps.origin, &PLAYER_MAXS);
                if bounds_intersect(p_mins, p_maxs, &o_mins, &o_maxs) {
                    trigger_damage.push(DamageRequest {
                        attacker: Some(idx),
                        victim: other_idx,
                        damage: 100_000,
                        knockback: 0,
                        dir: [0.0; 3],
                        dflags: DAMAGE_NO_PROTECTION | DAMAGE_NO_ARMOR,
                        weapon: WP_NONE,
                    });
                }
            }
            break;
        }
    }

    fn process_player_hurt_triggers(
        &mut self,
        idx: usize,
        p_mins: [f32; 3],
        p_maxs: [f32; 3],
        trigger_damage: &mut Vec<DamageRequest>,
    ) {
        let target_dummy = GEntity {
            inuse: true,
            takedamage: true,
            ..GEntity::default()
        };
        for (hurt_ent_idx, hurt_state) in &mut self.hurt_triggers {
            let Some(trig) = self.world_entities.get(*hurt_ent_idx) else {
                continue;
            };
            if !trig.inuse {
                continue;
            }
            let (t_mins, t_maxs) = entity_abs_bounds(trig);
            if bounds_intersect(&p_mins, &p_maxs, &t_mins, &t_maxs)
                && let Some(hurt) =
                    trigger_hurt_touch(trig, hurt_state, &target_dummy, self.time_ms)
            {
                trigger_damage.push(DamageRequest {
                    attacker: None,
                    victim: idx,
                    damage: hurt.damage,
                    knockback: 0,
                    dir: [0.0; 3],
                    dflags: hurt.dflags | DAMAGE_NO_KNOCKBACK,
                    weapon: WP_NONE,
                });
            }
        }
    }

    fn process_item_pickups(&mut self, events: &mut Vec<MatchEvent>) {
        for idx in 0..self.players.len() {
            if self.players[idx].ps.stats[STAT_HEALTH] <= 0
                || self.players[idx].ps.pm_type != PM_NORMAL
            {
                continue;
            }

            for item_ent in &mut self.items {
                if !item_ent.inuse || (item_ent.s.e_flags & EF_NODRAW) != 0 {
                    continue;
                }
                if !bg_player_touches_item(&self.players[idx].ps, &item_ent.s, self.time_ms) {
                    continue;
                }
                if let Some(outcome) = touch_item(
                    item_ent,
                    &mut self.players[idx].ps,
                    self.time_ms,
                    &self.item_rules,
                    PickupPredictMode::Predictable,
                    &mut self.prng_seed,
                ) {
                    self.total_pickups = self.total_pickups.saturating_add(1);
                    events.push(MatchEvent::ItemPickup {
                        client_num: idx,
                        classname: outcome.classname.to_owned(),
                    });
                }
            }
        }
    }

    fn process_ctf_flags(&mut self, events: &mut Vec<MatchEvent>) {
        if !self.config.gametype.is_ctf() || self.ctf_flags != CtfFlagsPresence::Present {
            return;
        }

        let _ = self.team_game.check_dropped_flag_timeouts(self.time_ms);

        for idx in 0..self.players.len() {
            if self.players[idx].ps.stats[STAT_HEALTH] <= 0
                || self.players[idx].ps.pm_type != PM_NORMAL
            {
                continue;
            }

            let player_team = self.players[idx].team;
            if !player_team.is_playing_team() {
                continue;
            }

            let player_origin = self.players[idx].ps.origin;
            for flag_team in [Team::Red, Team::Blue] {
                if self.team_game.flag_status(flag_team) == Some(FlagStatus::Taken) {
                    continue;
                }
                let Some(flag_origin) = self.team_game.flag_origin(flag_team) else {
                    continue;
                };
                if !player_touches_flag(player_origin, flag_origin) {
                    continue;
                }

                let carry_state = if self.players[idx].carrying_flag.is_some() {
                    FlagCarryState::CarryingEnemyFlag
                } else {
                    FlagCarryState::NotCarrying
                };

                let outcome = touch_flag(
                    &mut self.team_game,
                    player_team,
                    flag_team,
                    carry_state,
                    self.time_ms,
                );

                match outcome {
                    CtfTouchOutcome::PickedUp { bonus } => {
                        self.players[idx].carrying_flag = Some(flag_team);
                        if let Some(pw) = flag_team.flag_powerup() {
                            self.players[idx].ps.powerups[pw] = i32::MAX;
                        }
                        self.players[idx].frags = self.players[idx].frags.saturating_add(bonus);
                        self.players[idx].ps.persistant[PERS_SCORE] = self.players[idx].frags;
                        self.player_aux[idx].team_state.flag_since = Some(self.time_ms);
                        self.player_aux[idx].nav_goal_node = None;
                        events.push(MatchEvent::FlagEvent {
                            client_num: idx,
                            team: flag_team,
                            action: FlagAction::PickedUp,
                        });
                    }
                    CtfTouchOutcome::Returned { bonus } => {
                        self.players[idx].frags = self.players[idx].frags.saturating_add(bonus);
                        self.players[idx].ps.persistant[PERS_SCORE] = self.players[idx].frags;
                        self.player_aux[idx].team_state.flag_recovery += 1;
                        self.player_aux[idx].team_state.last_returned_flag = Some(self.time_ms);
                        self.player_aux[idx].nav_goal_node = None;
                        events.push(MatchEvent::FlagEvent {
                            client_num: idx,
                            team: flag_team,
                            action: FlagAction::Returned,
                        });
                    }
                    CtfTouchOutcome::Captured { scorer_bonus, .. } => {
                        let captured_flag = self.players[idx]
                            .carrying_flag
                            .take()
                            .unwrap_or_else(|| player_team.other_team());
                        if let Some(pw) = captured_flag.flag_powerup() {
                            self.players[idx].ps.powerups[pw] = 0;
                        }
                        self.players[idx].frags =
                            self.players[idx].frags.saturating_add(scorer_bonus);
                        self.players[idx].ps.persistant[PERS_SCORE] = self.players[idx].frags;
                        self.players[idx].ps.persistant[PERS_CAPTURES] += 1;
                        self.player_aux[idx].team_state.captures += 1;
                        self.player_aux[idx].team_state.flag_since = None;
                        self.player_aux[idx].nav_goal_node = None;
                        events.push(MatchEvent::FlagEvent {
                            client_num: idx,
                            team: captured_flag,
                            action: FlagAction::Captured,
                        });
                    }
                    CtfTouchOutcome::NoAction => {}
                }
            }
        }
    }

    fn execute_weapon_fire(
        &mut self,
        attacker: usize,
        weapon: usize,
        events: &mut Vec<MatchEvent>,
    ) {
        let Some(shooter) = self.players.get(attacker) else {
            return;
        };
        if shooter.ps.stats[STAT_HEALTH] <= 0 || shooter.ps.pm_type != PM_NORMAL {
            return;
        }

        self.total_shots = self.total_shots.saturating_add(1);
        let shooter_ps = shooter.ps;
        let (forward, right, up) = angle_vectors(&shooter_ps.viewangles);
        let muzzle =
            calc_muzzle_point(shooter_ps.origin, shooter_ps.viewheight, forward, right, up);
        let quad_mult = if shooter_ps.powerups[PW_QUAD] > self.time_ms {
            3
        } else {
            1
        };
        let shot = ShotContext {
            attacker,
            attacker_i32: i32::try_from(attacker).unwrap_or(0),
            muzzle,
            forward,
            right,
            up,
            quad_mult,
        };

        if matches!(
            weapon,
            WP_ROCKET_LAUNCHER | WP_PLASMAGUN | WP_GRENADE_LAUNCHER | WP_BFG
        ) {
            self.spawn_missile_weapon(weapon, shot);
            return;
        }

        let damage_queue = self.trace_hitscan_weapon(weapon, &shooter_ps, shot);
        for req in damage_queue {
            self.apply_damage(req, events);
        }
    }

    fn spawn_missile_weapon(&mut self, weapon: usize, shot: ShotContext) {
        let (ent, spec) = match weapon {
            WP_ROCKET_LAUNCHER => (
                fire_rocket(shot.attacker_i32, shot.muzzle, shot.forward, self.time_ms),
                MissileSpec::ROCKET,
            ),
            WP_PLASMAGUN => (
                fire_plasma(shot.attacker_i32, shot.muzzle, shot.forward, self.time_ms),
                MissileSpec::PLASMA,
            ),
            WP_GRENADE_LAUNCHER => {
                let mut dir = shot.forward;
                dir[2] += 0.2;
                let _ = vector_normalize(&mut dir);
                (
                    fire_grenade(shot.attacker_i32, shot.muzzle, dir, self.time_ms),
                    MissileSpec::GRENADE,
                )
            }
            WP_BFG => (
                fire_bfg(shot.attacker_i32, shot.muzzle, shot.forward, self.time_ms),
                MissileSpec::BFG,
            ),
            _ => return,
        };
        self.missiles.push(ActiveMissile {
            ent,
            owner: shot.attacker,
            spec,
            quad_mult: shot.quad_mult,
        });
    }

    fn trace_hitscan_weapon(
        &mut self,
        weapon: usize,
        shooter_ps: &PlayerState,
        shot: ShotContext,
    ) -> Vec<DamageRequest> {
        let mut damage_queue = Vec::new();
        let colliders = self.collect_player_colliders();
        let mut host =
            MatchCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);

        match weapon {
            WP_GAUNTLET => {
                if let Some(victim) = check_gauntlet_hit(&mut host, shooter_ps) {
                    damage_queue.push(hitscan_damage(
                        shot,
                        victim,
                        GAUNTLET_DAMAGE,
                        shot.forward,
                        WP_GAUNTLET,
                    ));
                }
            }
            WP_MACHINEGUN => {
                trace_machinegun(
                    &mut host,
                    &mut self.prng_seed,
                    &self.players,
                    self.config.gametype,
                    shot,
                    &mut damage_queue,
                );
            }
            WP_SHOTGUN => {
                trace_shotgun(
                    &mut host,
                    &mut self.prng_seed,
                    &self.players,
                    shot,
                    &mut damage_queue,
                );
            }
            WP_LIGHTNING => {
                let tr = lightning_trace_endpoint(
                    &mut host,
                    shot.muzzle,
                    shot.forward,
                    shot.attacker_i32,
                );
                if tr.trace.fraction < 1.0
                    && let Some(victim) = self.live_player_index(tr.entity_num)
                {
                    damage_queue.push(hitscan_damage(
                        shot,
                        victim,
                        LIGHTNING_DAMAGE,
                        shot.forward,
                        WP_LIGHTNING,
                    ));
                }
            }
            WP_RAILGUN => {
                let rail = railgun_trace_endpoints(
                    &mut host,
                    shot.muzzle,
                    shot.forward,
                    shot.right,
                    shot.up,
                    shot.attacker_i32,
                );
                for hit_ent in rail.hit_entities {
                    if let Some(victim) = self.live_player_index(hit_ent) {
                        damage_queue.push(hitscan_damage(
                            shot,
                            victim,
                            RAILGUN_DAMAGE,
                            shot.forward,
                            WP_RAILGUN,
                        ));
                    }
                }
            }
            _ => {}
        }

        damage_queue
    }
}

fn live_player_index_in(players: &[SimPlayer], entity_num: i32) -> Option<usize> {
    let idx = usize::try_from(entity_num).ok()?;
    let p = players.get(idx)?;
    (p.team != Team::Spectator && p.ps.stats[STAT_HEALTH] > 0).then_some(idx)
}

fn trace_machinegun(
    host: &mut impl PmoveHost,
    prng_seed: &mut i32,
    players: &[SimPlayer],
    gametype: GameType,
    shot: ShotContext,
    damage_queue: &mut Vec<DamageRequest>,
) {
    let r = q_crandom(prng_seed);
    let u = q_crandom(prng_seed);
    let end = machinegun_spread_end(
        shot.muzzle,
        shot.forward,
        shot.right,
        shot.up,
        MACHINEGUN_SPREAD,
        r,
        u,
    );
    let (tr, hit_ent) = host.trace(
        shot.muzzle,
        end,
        [0.0; 3],
        [0.0; 3],
        shot.attacker_i32,
        MASK_SHOT,
    );
    if tr.fraction < 1.0
        && let Some(victim) = live_player_index_in(players, hit_ent)
    {
        let base = if gametype.is_team_game() {
            MACHINEGUN_TEAM_DAMAGE
        } else {
            MACHINEGUN_DAMAGE
        };
        damage_queue.push(hitscan_damage(
            shot,
            victim,
            base,
            shot.forward,
            WP_MACHINEGUN,
        ));
    }
}

fn trace_shotgun(
    host: &mut impl PmoveHost,
    prng_seed: &mut i32,
    players: &[SimPlayer],
    shot: ShotContext,
    damage_queue: &mut Vec<DamageRequest>,
) {
    let seed = q_rand(prng_seed) & 255;
    let origin2 = vector_scale(&shot.forward, 4096.0);
    for end in shotgun_pattern(shot.muzzle, origin2, seed) {
        let (tr, hit_ent) = host.trace(
            shot.muzzle,
            end,
            [0.0; 3],
            [0.0; 3],
            shot.attacker_i32,
            MASK_SHOT,
        );
        if tr.fraction < 1.0
            && let Some(victim) = live_player_index_in(players, hit_ent)
        {
            let mut dir = vector_subtract(&end, &shot.muzzle);
            let _ = vector_normalize(&mut dir);
            damage_queue.push(hitscan_damage(
                shot,
                victim,
                DEFAULT_SHOTGUN_DAMAGE,
                dir,
                WP_SHOTGUN,
            ));
        }
    }
}

impl NativeMatchSim {
    fn step_missiles(&mut self, events: &mut Vec<MatchEvent>) {
        if self.missiles.is_empty() {
            return;
        }

        let colliders = self.collect_player_colliders();
        let active_missiles = std::mem::take(&mut self.missiles);
        let mut remaining = Vec::with_capacity(active_missiles.len());
        let mut damage_queue = Vec::new();

        for mut missile in active_missiles {
            let owner_i32 = i32::try_from(missile.owner).unwrap_or(-1);
            let clipmask = missile.spec.clipmask;
            // Capture flight velocity before `step_missile` calls `set_origin` on impact,
            // which zeroes `s.pos.tr_delta`.
            let pre_step_velocity = delta(&missile.ent.s.pos, self.time_ms);
            let mut host =
                MatchCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
            let outcome = step_missile(&mut missile.ent, self.time_ms, |start, end| {
                host.trace(start, end, [0.0; 3], [0.0; 3], owner_i32, clipmask)
            });

            match outcome {
                MissileStepOutcome::InFlight { .. } | MissileStepOutcome::Bounced { .. } => {
                    remaining.push(missile);
                }
                MissileStepOutcome::NoImpact { .. } => {}
                MissileStepOutcome::Impact {
                    pos, entity_num, ..
                } => {
                    let weapon = usize::try_from(missile.spec.weapon).unwrap_or(WP_NONE);
                    let direct_victim = self.live_player_index(entity_num);
                    if let Some(victim) = direct_victim {
                        let mut dir = pre_step_velocity;
                        let _ = vector_normalize(&mut dir);
                        let dmg = missile.spec.damage.saturating_mul(missile.quad_mult);
                        damage_queue.push(DamageRequest {
                            attacker: Some(missile.owner),
                            victim,
                            damage: dmg,
                            knockback: dmg,
                            dir,
                            dflags: 0,
                            weapon,
                        });
                    }
                    self.collect_splash_damage(
                        pos,
                        missile.owner,
                        missile.spec,
                        missile.quad_mult,
                        direct_victim,
                        &mut damage_queue,
                    );
                }
                MissileStepOutcome::Expired { pos } => {
                    self.collect_splash_damage(
                        pos,
                        missile.owner,
                        missile.spec,
                        missile.quad_mult,
                        None,
                        &mut damage_queue,
                    );
                }
            }
        }

        self.missiles = remaining;
        for req in damage_queue {
            self.apply_damage(req, events);
        }
    }

    fn collect_splash_damage(
        &self,
        origin: [f32; 3],
        owner: usize,
        spec: MissileSpec,
        quad_mult: i32,
        ignore_victim: Option<usize>,
        damage_queue: &mut Vec<DamageRequest>,
    ) {
        if spec.splash_damage <= 0 || spec.splash_radius <= 0 {
            return;
        }
        let weapon = usize::try_from(spec.weapon).unwrap_or(WP_NONE);
        let splash_dmg_f = i32_to_f32(spec.splash_damage.saturating_mul(quad_mult));
        let splash_radius_f = i32_to_f32(spec.splash_radius);
        let mut world_host = ClipMapHost::new(&self.clip_map);

        for victim in &self.players {
            if ignore_victim == Some(victim.client_num)
                || victim.team == Team::Spectator
                || victim.ps.stats[STAT_HEALTH] <= 0
            {
                continue;
            }
            let Some((mut points, dir)) = radius_damage_points(
                origin,
                victim.ps.origin,
                PLAYER_MINS,
                PLAYER_MAXS,
                splash_dmg_f,
                splash_radius_f,
            ) else {
                continue;
            };

            let absmin = vector_add(&victim.ps.origin, &PLAYER_MINS);
            let absmax = vector_add(&victim.ps.origin, &PLAYER_MAXS);
            let victim_i32 = i32::try_from(victim.client_num).unwrap_or(0);
            if !can_damage(&mut world_host, victim_i32, absmin, absmax, origin) {
                continue;
            }

            if victim.client_num == owner {
                points *= 0.5;
            }
            let dmg = f64_to_i32_trunc(f64::from(points));
            if dmg > 0 {
                damage_queue.push(DamageRequest {
                    attacker: Some(owner),
                    victim: victim.client_num,
                    damage: dmg,
                    knockback: dmg,
                    dir,
                    dflags: DAMAGE_RADIUS,
                    weapon,
                });
            }
        }
    }

    fn apply_damage(&mut self, req: DamageRequest, events: &mut Vec<MatchEvent>) {
        let Some(victim_snap) = self.players.get(req.victim) else {
            return;
        };
        if victim_snap.team == Team::Spectator || victim_snap.ps.stats[STAT_HEALTH] <= 0 {
            return;
        }

        if (req.dflags & DAMAGE_NO_PROTECTION) == 0
            && let Some(att) = req.attacker
            && att != req.victim
            && let Some(attacker_snap) = self.players.get(att)
            && on_same_team(
                self.config.gametype.as_i32(),
                attacker_snap.team,
                victim_snap.team,
            )
        {
            return;
        }

        let mut eff_damage = req.damage;
        if (req.dflags & DAMAGE_NO_PROTECTION) == 0
            && victim_snap.ps.powerups[PW_BATTLESUIT] > self.time_ms
        {
            if (req.dflags & DAMAGE_RADIUS) != 0 {
                return;
            }
            eff_damage /= 2;
        }

        let outcome = compute_damage(
            victim_snap.ps.stats[STAT_HEALTH],
            victim_snap.ps.stats[STAT_ARMOR],
            eff_damage,
            req.knockback,
            req.dir,
            req.dflags,
            DEFAULT_PLAYER_MASS,
        );

        let victim_team = victim_snap.team;
        let victim_origin = victim_snap.ps.origin;
        let victim_carrying_flag = victim_snap.carrying_flag;

        if self.config.gametype.is_ctf()
            && let Some(att) = req.attacker
            && let Some(att_team) = self.players.get(att).map(|p| p.team)
        {
            let carry_state = if victim_carrying_flag.is_some() {
                FlagCarryState::CarryingEnemyFlag
            } else {
                FlagCarryState::NotCarrying
            };
            if let Some(hurt_ts) =
                team_check_hurt_carrier(att_team, victim_team, carry_state, self.time_ms)
                && let Some(aux) = self.player_aux.get_mut(att)
            {
                aux.team_state.last_hurt_carrier = Some(hurt_ts);
            }
        }

        if let Some(victim) = self.players.get_mut(req.victim) {
            victim.ps.stats[STAT_HEALTH] =
                victim.ps.stats[STAT_HEALTH].saturating_add(outcome.health_delta);
            victim.ps.stats[STAT_ARMOR] =
                victim.ps.stats[STAT_ARMOR].saturating_add(outcome.armor_delta);
            victim.ps.velocity = vector_add(&victim.ps.velocity, &outcome.knockback_vel);

            let kb_mag = vector_length(&outcome.knockback_vel);
            if kb_mag > 1.0 {
                let kb_ms = f64_to_i32_trunc(f64::from(req.knockback) * 2.0)
                    .clamp(MIN_KNOCKBACK_TIME_MS, MAX_KNOCKBACK_TIME_MS);
                victim.ps.pm_flags |= PMF_TIME_KNOCKBACK;
                victim.ps.pm_time = victim.ps.pm_time.max(kb_ms);
            }
        }

        if outcome.killed {
            self.handle_player_death(
                req.attacker,
                req.victim,
                req.weapon,
                victim_team,
                victim_origin,
                victim_carrying_flag,
                events,
            );
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "passes pre-snapshotted victim fields to avoid borrow conflicts during death resolution"
    )]
    fn handle_player_death(
        &mut self,
        attacker: Option<usize>,
        victim: usize,
        weapon: usize,
        victim_team: Team,
        victim_origin: [f32; 3],
        victim_carrying_flag: Option<Team>,
        events: &mut Vec<MatchEvent>,
    ) {
        if let Some(v) = self.players.get_mut(victim) {
            v.deaths = v.deaths.saturating_add(1);
            v.ps.pm_type = PM_DEAD;
            v.ps.e_flags |= EF_DEAD;
            v.ps.persistant[PERS_KILLED] = v.deaths;
            v.respawn_at_ms = Some(self.time_ms.saturating_add(RESPAWN_DELAY_MS));
            v.carrying_flag = None;
            if let Some(flag_team) = victim_carrying_flag
                && let Some(pw) = flag_team.flag_powerup()
            {
                v.ps.powerups[pw] = 0;
            }
        }

        if let Some(flag_team) = victim_carrying_flag
            && self.ctf_flags == CtfFlagsPresence::Present
            && self
                .team_game
                .drop_flag(flag_team, victim_origin, self.time_ms)
        {
            events.push(MatchEvent::FlagEvent {
                client_num: victim,
                team: flag_team,
                action: FlagAction::Dropped,
            });
        }

        match attacker {
            Some(killer) if killer != victim => {
                let ctf_bonus = self.evaluate_ctf_frag_bonus(
                    killer,
                    victim,
                    victim_team,
                    victim_origin,
                    victim_carrying_flag,
                );
                if let Some(k) = self.players.get_mut(killer) {
                    k.frags = k.frags.saturating_add(1).saturating_add(ctf_bonus);
                    k.ps.persistant[PERS_SCORE] = k.frags;
                    if self.config.gametype == GameType::Team {
                        let _ = self.team_game.add_team_score(k.team, 1);
                    }
                }
                self.total_frags = self.total_frags.saturating_add(1);
                events.push(MatchEvent::Frag {
                    killer,
                    victim,
                    weapon,
                });
            }
            _ => {
                if let Some(v) = self.players.get_mut(victim) {
                    v.frags = v.frags.saturating_sub(1);
                    v.ps.persistant[PERS_SCORE] = v.frags;
                    if self.config.gametype == GameType::Team {
                        let _ = self.team_game.add_team_score(v.team, -1);
                    }
                }
                events.push(MatchEvent::Suicide { victim, weapon });
            }
        }
    }

    fn evaluate_ctf_frag_bonus(
        &mut self,
        killer: usize,
        victim: usize,
        victim_team: Team,
        victim_origin: [f32; 3],
        victim_carrying_flag: Option<Team>,
    ) -> i32 {
        if !self.config.gametype.is_ctf() || self.ctf_flags != CtfFlagsPresence::Present {
            return 0;
        }
        let Some(k) = self.players.get(killer) else {
            return 0;
        };
        let attacker_team = k.team;
        let attacker_origin = k.ps.origin;
        let attacker_carrying = if k.carrying_flag.is_some() {
            FlagCarryState::CarryingEnemyFlag
        } else {
            FlagCarryState::NotCarrying
        };
        let target_carrying = if victim_carrying_flag.is_some() {
            FlagCarryState::CarryingEnemyFlag
        } else {
            FlagCarryState::NotCarrying
        };
        let target_last_hurt = self
            .player_aux
            .get(victim)
            .and_then(|a| a.team_state.last_hurt_carrier);
        let friendly_carrier_origin = self
            .players
            .iter()
            .find(|p| {
                p.client_num != killer && p.team == attacker_team && p.carrying_flag.is_some()
            })
            .map(|p| p.ps.origin);

        let ctx = FragBonusContext {
            attacker_id: i32::try_from(killer).unwrap_or(0),
            attacker_team,
            attacker_origin,
            attacker_carrying_enemy_flag: attacker_carrying,
            target_id: i32::try_from(victim).unwrap_or(0),
            target_team: victim_team,
            target_origin: victim_origin,
            target_carrying_enemy_flag: target_carrying,
            target_last_hurt_carrier_ms: target_last_hurt,
            own_flag_origin: self.team_game.base_origin(attacker_team),
            friendly_carrier_origin,
            now_ms: self.time_ms,
        };

        let outcome = team_frag_bonuses(&ctx, Some(&self.clip_map));
        if outcome.kind == FragBonusKind::FragCarrier {
            self.team_game
                .record_carrier_frag(attacker_team, self.time_ms);
            if let Some(aux) = self.player_aux.get_mut(killer) {
                aux.team_state.frag_carrier += 1;
                aux.team_state.last_fragged_carrier = Some(self.time_ms);
            }
        }
        outcome.score_bonus
    }

    fn live_player_index(&self, entity_num: i32) -> Option<usize> {
        let idx = usize::try_from(entity_num).ok()?;
        let p = self.players.get(idx)?;
        (p.team != Team::Spectator && p.ps.stats[STAT_HEALTH] > 0).then_some(idx)
    }

    fn build_score_rows(&self) -> Vec<PlayerScoreRow> {
        self.players
            .iter()
            .zip(&self.player_aux)
            .map(|(player, aux)| {
                let effective_team =
                    if !self.config.gametype.is_team_game() && player.team != Team::Spectator {
                        TEAM_FREE
                    } else {
                        player.team.to_i32()
                    };
                PlayerScoreRow {
                    client_num: i32::try_from(player.client_num).unwrap_or(0),
                    connected: true,
                    team: effective_team,
                    score: player.frags,
                    ping: player.ps.ping,
                    enter_time: aux.enter_time_ms,
                    is_bot: player.is_bot,
                    rank: 0,
                }
            })
            .collect()
    }

    fn update_ranks_and_exit_rules(&mut self, events: &mut Vec<MatchEvent>) {
        let mut rows = self.build_score_rows();
        let _ = calculate_ranks_for_gametype(
            &mut rows,
            self.config.gametype,
            self.team_game.red_score,
            self.team_game.blue_score,
        );

        for row in &rows {
            if let Ok(idx) = usize::try_from(row.client_num)
                && let Some(player) = self.players.get_mut(idx)
            {
                player.ps.persistant[PERS_RANK] = row.rank;
            }
        }

        let limits = MatchLimits {
            frag_limit: self.config.frag_limit,
            time_limit_minutes: self.config.time_limit_minutes,
            capture_limit: self.config.capture_limit,
            warmup_seconds: 0,
            gametype: self.config.gametype,
        };

        if let ExitDecision::ExitMatch { reason } = check_exit_rules(
            &limits,
            self.time_ms,
            0,
            &rows,
            self.team_game.red_score,
            self.team_game.blue_score,
        ) {
            self.ended = Some(reason);
            for player in &mut self.players {
                player.ps.pm_type = PM_INTERMISSION;
                player.ps.velocity = [0.0; 3];
            }
            events.push(MatchEvent::MatchEnded { reason });
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnKind {
    Initial,
    Respawn,
}

fn pick_unoccupied_ctf_spawn(
    spawns: &[CtfSpawnPoint],
    team: Team,
    occupied: &[[f32; 3]],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    if spawns.is_empty() {
        return None;
    }

    let kind = spawns.first()?.kind;
    let free: Vec<CtfSpawnPoint> = spawns
        .iter()
        .copied()
        .filter(|s| !spot_would_telefrag(s.origin, occupied))
        .collect();
    let pool = if free.is_empty() { spawns } else { &free };

    let (origin, angles) = select_ctf_spawn_point(pool, team, kind, prng_seed)?;
    Some(SpawnPoint {
        origin,
        angles,
        spawnflags: 0,
        classname: match (team, kind) {
            (Team::Red, CtfSpawnKind::InitialPlayer) => "team_CTF_redplayer".to_owned(),
            (Team::Blue, CtfSpawnKind::InitialPlayer) => "team_CTF_blueplayer".to_owned(),
            (Team::Red, CtfSpawnKind::Respawn) => "team_CTF_redspawn".to_owned(),
            (Team::Blue, CtfSpawnKind::Respawn) => "team_CTF_bluespawn".to_owned(),
            _ => "info_player_deathmatch".to_owned(),
        },
    })
}

fn build_world_triggers(
    clip_map: &ClipMap,
    raw_vars: &[crate::g_spawn::SpawnVars],
    spawned: &[GEntity],
    prng_seed: &mut i32,
) -> WorldTriggers {
    let mut entities = Vec::new();
    let mut next_ent_num = MAX_CLIENTS;

    for ent in spawned {
        if ent.inuse
            && !ent.targetname.is_empty()
            && !matches!(
                ent.classname.as_str(),
                "trigger_push"
                    | "target_push"
                    | "trigger_teleport"
                    | "trigger_hurt"
                    | "trigger_multiple"
                    | "trigger_always"
                    | "func_timer"
            )
        {
            let mut copy = ent.clone();
            copy.s.number = next_ent_num;
            next_ent_num += 1;
            entities.push(copy);
        }
    }

    let mut jump_pad_indices = Vec::new();
    let mut teleporter_indices = Vec::new();
    let mut hurt_triggers = Vec::new();

    for vars in raw_vars {
        let Some(mut trig) = spawn_trigger_entity(vars, Some(clip_map), 0) else {
            continue;
        };
        trig.s.number = next_ent_num;
        next_ent_num += 1;
        let ent_idx = entities.len();

        match trig.classname.as_str() {
            "trigger_push" => {
                entities.push(trig);
                jump_pad_indices.push(ent_idx);
            }
            "trigger_teleport" => {
                entities.push(trig);
                teleporter_indices.push(ent_idx);
            }
            "trigger_hurt" => {
                let state = TriggerHurtState::from_entity(&trig);
                entities.push(trig);
                hurt_triggers.push((ent_idx, state));
            }
            _ => {}
        }
    }

    for &pad_idx in &jump_pad_indices {
        let _ = aim_at_target(&mut entities, pad_idx, DEFAULT_GRAVITY, prng_seed);
    }

    WorldTriggers {
        entities,
        jump_pad_indices,
        teleporter_indices,
        hurt_triggers,
    }
}

fn build_map_items(clip_map: &ClipMap, spawned: &[GEntity], prng_seed: &mut i32) -> Vec<GEntity> {
    let mut items = Vec::new();
    let mut next_ent_num = MAX_CLIENTS + 512;

    for ent in spawned {
        if ent.s.e_type != ET_ITEM {
            continue;
        }
        let Some((_, item)) = item_for_entity(ent) else {
            continue;
        };
        if item.gi_type == IT_TEAM {
            continue;
        }
        let mut copy = ent.clone();
        copy.s.number = next_ent_num;
        next_ent_num += 1;
        let _ = finish_spawning_item(&mut copy, Some(clip_map), 0, prng_seed);
        if copy.inuse {
            items.push(copy);
        }
    }

    items
}

fn build_navigation_graph(
    clip_map: &ClipMap,
    dm_spawns: &[SpawnPoint],
    ctf_entities: &CtfMapEntities,
    ctf_flags: CtfFlagsPresence,
    triggers: &WorldTriggers,
    items: &[GEntity],
) -> Vec<NavNode> {
    let (mut nodes, trigger_links) = collect_nav_nodes(
        clip_map,
        dm_spawns,
        ctf_entities,
        ctf_flags,
        triggers,
        items,
    );
    connect_nav_edges(clip_map, &mut nodes, trigger_links);
    nodes
}

fn collect_nav_nodes(
    clip_map: &ClipMap,
    dm_spawns: &[SpawnPoint],
    ctf_entities: &CtfMapEntities,
    ctf_flags: CtfFlagsPresence,
    triggers: &WorldTriggers,
    items: &[GEntity],
) -> (Vec<NavNode>, Vec<(usize, [f32; 3])>) {
    let mut nodes: Vec<NavNode> = items
        .iter()
        .enumerate()
        .map(|(item_idx, ent)| NavNode {
            origin: ent.current_origin,
            kind: NavNodeKind::Item(item_idx),
            neighbors: Vec::new(),
        })
        .collect();

    let trigger_links = collect_trigger_nav_nodes(clip_map, triggers, &mut nodes);

    if ctf_flags == CtfFlagsPresence::Present {
        if let Some(red) = ctf_entities.red_flag_origin {
            nodes.push(NavNode {
                origin: red,
                kind: NavNodeKind::RedFlag,
                neighbors: Vec::new(),
            });
        }
        if let Some(blue) = ctf_entities.blue_flag_origin {
            nodes.push(NavNode {
                origin: blue,
                kind: NavNodeKind::BlueFlag,
                neighbors: Vec::new(),
            });
        }
    }

    let mut push_waypoint = |origin: [f32; 3]| {
        if nodes
            .iter()
            .all(|n| distance_3d(n.origin, origin) > NAV_DEDUP_DIST)
        {
            nodes.push(NavNode {
                origin,
                kind: NavNodeKind::Waypoint,
                neighbors: Vec::new(),
            });
        }
    };

    for spot in dm_spawns {
        push_waypoint([spot.origin[0], spot.origin[1], spot.origin[2] + 9.0]);
    }
    for spot in ctf_entities
        .red_players
        .iter()
        .chain(&ctf_entities.blue_players)
        .chain(&ctf_entities.red_spawns)
        .chain(&ctf_entities.blue_spawns)
    {
        push_waypoint([spot.origin[0], spot.origin[1], spot.origin[2] + 9.0]);
    }
    for loc in &ctf_entities.locations {
        push_waypoint(drop_to_floor(clip_map, loc.origin, 256.0));
    }

    (nodes, trigger_links)
}

fn collect_trigger_nav_nodes(
    clip_map: &ClipMap,
    triggers: &WorldTriggers,
    nodes: &mut Vec<NavNode>,
) -> Vec<(usize, [f32; 3])> {
    let mut links = Vec::new();

    for &pad_ent_idx in &triggers.jump_pad_indices {
        let Some(pad) = triggers.entities.get(pad_ent_idx) else {
            continue;
        };
        if !pad.inuse {
            continue;
        }
        let (absmin, absmax) = entity_abs_bounds(pad);
        let mid = [
            f32::midpoint(absmin[0], absmax[0]),
            f32::midpoint(absmin[1], absmax[1]),
            absmin[2] + 24.0,
        ];
        let node_idx = nodes.len();
        nodes.push(NavNode {
            origin: mid,
            kind: NavNodeKind::JumpPad(pad_ent_idx),
            neighbors: Vec::new(),
        });
        if !pad.target.is_empty()
            && let Some(dest) = triggers
                .entities
                .iter()
                .find(|e| e.inuse && e.targetname.eq_ignore_ascii_case(&pad.target))
        {
            links.push((node_idx, drop_to_floor(clip_map, dest.s.origin, 768.0)));
        }
    }

    for &tele_ent_idx in &triggers.teleporter_indices {
        let Some(tele) = triggers.entities.get(tele_ent_idx) else {
            continue;
        };
        if !tele.inuse {
            continue;
        }
        let (absmin, absmax) = entity_abs_bounds(tele);
        let mid = [
            f32::midpoint(absmin[0], absmax[0]),
            f32::midpoint(absmin[1], absmax[1]),
            absmin[2] + 24.0,
        ];
        let node_idx = nodes.len();
        nodes.push(NavNode {
            origin: mid,
            kind: NavNodeKind::Teleporter(tele_ent_idx),
            neighbors: Vec::new(),
        });
        if !tele.target.is_empty()
            && let Some(dest) = triggers
                .entities
                .iter()
                .find(|e| e.inuse && e.targetname.eq_ignore_ascii_case(&tele.target))
        {
            links.push((node_idx, dest.s.origin));
        }
    }

    links
}

fn hitscan_damage(
    shot: ShotContext,
    victim: usize,
    base_damage: i32,
    dir: [f32; 3],
    weapon: usize,
) -> DamageRequest {
    let damage = base_damage.saturating_mul(shot.quad_mult);
    DamageRequest {
        attacker: Some(shot.attacker),
        victim,
        damage,
        knockback: damage,
        dir,
        dflags: 0,
        weapon,
    }
}

fn connect_nav_edges(
    clip_map: &ClipMap,
    nodes: &mut Vec<NavNode>,
    trigger_links: Vec<(usize, [f32; 3])>,
) {
    let mut directed_edges: Vec<(usize, usize)> = Vec::new();
    for (src_idx, dest_origin) in trigger_links {
        let existing_dest = nodes
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                distance_3d(a.origin, dest_origin).total_cmp(&distance_3d(b.origin, dest_origin))
            })
            .filter(|(_, n)| distance_3d(n.origin, dest_origin) <= 128.0)
            .map(|(idx, _)| idx);
        let dest_idx = if let Some(idx) = existing_dest {
            idx
        } else {
            let idx = nodes.len();
            nodes.push(NavNode {
                origin: dest_origin,
                kind: NavNodeKind::Waypoint,
                neighbors: Vec::new(),
            });
            idx
        };
        directed_edges.push((src_idx, dest_idx));
    }

    let node_count = nodes.len();
    for i in 0..node_count {
        for j in (i + 1)..node_count {
            let a = nodes[i].origin;
            let b = nodes[j].origin;
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let dist_xy = (dx * dx + dy * dy).sqrt();
            if dist_xy > NAV_MAX_EDGE_DIST_XY {
                continue;
            }
            let dz = b[2] - a[2];
            let a_to_b = (-NAV_MAX_DROP_DOWN..=NAV_MAX_STEP_UP).contains(&dz);
            let b_to_a = (-NAV_MAX_DROP_DOWN..=NAV_MAX_STEP_UP).contains(&(-dz));
            if !a_to_b && !b_to_a {
                continue;
            }
            if !is_walkable_segment(clip_map, a, b) {
                continue;
            }
            if a_to_b {
                nodes[i].neighbors.push(j);
            }
            if b_to_a {
                nodes[j].neighbors.push(i);
            }
        }
    }

    for (src, dst) in directed_edges {
        if src != dst && !nodes[src].neighbors.contains(&dst) {
            nodes[src].neighbors.push(dst);
        }
    }
}

fn drop_to_floor(clip_map: &ClipMap, origin: [f32; 3], max_drop: f32) -> [f32; 3] {
    let end = [origin[0], origin[1], origin[2] - max_drop];
    let tr = box_trace(
        clip_map,
        origin,
        end,
        [-12.0, -12.0, -24.0],
        [12.0, 12.0, 16.0],
        0,
        MASK_PLAYERSOLID,
        false,
    );
    if !tr.startsolid && tr.fraction < 1.0 {
        tr.endpos
    } else {
        origin
    }
}

fn is_direct_segment_clear(clip_map: &ClipMap, a: [f32; 3], b: [f32; 3]) -> bool {
    let start = [a[0], a[1], a[2] + 22.0];
    let end = [b[0], b[1], b[2] + 22.0];
    let tr = box_trace(
        clip_map,
        start,
        end,
        [-8.0, -8.0, -8.0],
        [8.0, 8.0, 8.0],
        0,
        CONTENTS_SOLID,
        false,
    );
    !tr.startsolid && !tr.allsolid && tr.fraction >= 0.95
}

fn is_walkable_segment(clip_map: &ClipMap, a: [f32; 3], b: [f32; 3]) -> bool {
    if !is_direct_segment_clear(clip_map, a, b) {
        return false;
    }

    // Verify floor support along the segment so bots do not route across voids.
    for t in [0.25_f32, 0.50_f32, 0.75_f32] {
        let sample = [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t + 40.0,
        ];
        let floor_end = [sample[0], sample[1], sample[2] - 200.0];
        let tr = box_trace(
            clip_map,
            sample,
            floor_end,
            [-4.0, -4.0, -4.0],
            [4.0, 4.0, 4.0],
            0,
            MASK_PLAYERSOLID,
            false,
        );
        if tr.fraction >= 1.0 {
            return false;
        }
    }
    true
}

fn check_gauntlet_hit(host: &mut impl PmoveHost, ps: &PlayerState) -> Option<usize> {
    let (forward, _, _) = angle_vectors(&ps.viewangles);
    let eye = [
        ps.origin[0],
        ps.origin[1],
        ps.origin[2] + i32_to_f32(ps.viewheight),
    ];
    let end = vector_ma(&eye, GAUNTLET_DISTANCE + 16.0, &forward);
    let (tr, hit_ent) = host.trace(eye, end, [0.0; 3], [0.0; 3], ps.client_num, MASK_SHOT);
    if tr.fraction < 1.0 && (0..ENTITYNUM_WORLD).contains(&hit_ent) {
        usize::try_from(hit_ent).ok()
    } else {
        None
    }
}

fn extract_recent_events(ps: &PlayerState, prev_sequence: i32) -> Vec<i32> {
    let delta = ps.event_sequence.wrapping_sub(prev_sequence);
    if delta <= 0 {
        return Vec::new();
    }
    let count = delta.min(MAX_PS_EVENTS);
    let start_seq = ps.event_sequence.wrapping_sub(count);
    let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    for offset in 0..count {
        let seq = start_seq.wrapping_add(offset);
        let slot = usize::try_from(seq & (MAX_PS_EVENTS - 1)).unwrap_or(0);
        if let Some(&ev) = ps.events.get(slot) {
            out.push(ev);
        }
    }
    out
}

fn player_touches_flag(player_origin: [f32; 3], flag_origin: [f32; 3]) -> bool {
    let p_mins = vector_add(&player_origin, &PLAYER_MINS);
    let p_maxs = vector_add(&player_origin, &PLAYER_MAXS);
    let f_mins = [
        flag_origin[0] - FLAG_TOUCH_HALF_EXTENT_XY,
        flag_origin[1] - FLAG_TOUCH_HALF_EXTENT_XY,
        flag_origin[2] - FLAG_TOUCH_HALF_EXTENT_Z,
    ];
    let f_maxs = [
        flag_origin[0] + FLAG_TOUCH_HALF_EXTENT_XY,
        flag_origin[1] + FLAG_TOUCH_HALF_EXTENT_XY,
        flag_origin[2] + FLAG_TOUCH_HALF_EXTENT_Z,
    ];
    bounds_intersect(&p_mins, &p_maxs, &f_mins, &f_maxs)
}

fn distance_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let delta = vector_subtract(&b, &a);
    vector_length(&delta)
}

fn bot_wants_item(ps: &PlayerState, item: &crate::bg_public::GItem) -> bool {
    match item.gi_type {
        IT_WEAPON | IT_POWERUP => true,
        IT_ARMOR => ps.stats[STAT_ARMOR] < ps.stats[STAT_MAX_HEALTH].saturating_mul(2),
        IT_HEALTH => {
            let cap = if item.quantity == 5 || item.quantity == 100 {
                ps.stats[STAT_MAX_HEALTH].saturating_mul(2)
            } else {
                ps.stats[STAT_MAX_HEALTH]
            };
            ps.stats[STAT_HEALTH] < cap
        }
        IT_AMMO => usize::try_from(item.gi_tag)
            .ok()
            .and_then(|wp| ps.ammo.get(wp))
            .is_some_and(|&count| (0..200).contains(&count)),
        _ => item_index(item).is_some(),
    }
}

fn item_priority(item: &crate::bg_public::GItem) -> f32 {
    match item.gi_type {
        IT_POWERUP => 120.0,
        IT_WEAPON => 95.0,
        IT_ARMOR => 80.0,
        IT_HEALTH => {
            if item.quantity >= 100 {
                100.0
            } else {
                65.0
            }
        }
        IT_AMMO => 45.0,
        _ => 30.0,
    }
}
