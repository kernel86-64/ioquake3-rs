//! Native 100%-Rust Quake III Arena game backend (`sv_native_game`).
//!
//! Enables `ioq3-server` and `ioq3ded` to host live multiplayer FFA, TDM, and
//! CTF matches with real [`ioq3_game::bg_pmove::pmove`] physics, weapons,
//! projectiles, pickups, jump pads, teleporters, hurt triggers, AI bots,
//! client commands, and Protocol 68/71 UDP cross-play **without** loading
//! `vm/qagame.qvm`.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;

use ioq3_game::ai_main::{
    BotBrain, BotEnemyObservation, BotGoalTarget, BotSkillProfile, BotWorldPerception,
};
use ioq3_game::bg_misc::{
    BG_NUM_ITEMS, TR_GRAVITY, TR_INTERPOLATE, TR_LINEAR, TR_SINE, TR_STATIONARY,
    bg_add_predictable_event_to_playerstate, bg_itemlist, bg_player_touches_item, delta,
    item_index,
};
use ioq3_game::bg_pmove::{
    BUTTON_ATTACK, BUTTON_USE_HOLDABLE, ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove,
};
use ioq3_game::bg_public::{
    ANIM_TOGGLEBIT, CONTENTS_BODY, CONTENTS_CORPSE, CONTENTS_LAVA, CONTENTS_SLIME, CONTENTS_SOLID,
    CROUCH_HEIGHT, DEAD_HEIGHT, DEFAULT_GRAVITY, EF_DEAD, EF_NODRAW, ET_EVENTS, ET_INVISIBLE,
    ET_ITEM, ET_MISSILE, ET_MOVER, ET_PLAYER, ET_PORTAL, ET_TEAM, ET_TELEPORT_TRIGGER,
    EV_BULLET_HIT_FLESH, EV_BULLET_HIT_WALL, EV_DEATH1, EV_FALL_FAR, EV_FALL_MEDIUM,
    EV_FIRE_WEAPON, EV_GIB_PLAYER, EV_GRENADE_BOUNCE, EV_INVUL_IMPACT, EV_JUICED, EV_KAMIKAZE,
    EV_MISSILE_HIT, EV_MISSILE_MISS, EV_OBELISKEXPLODE, EV_OBELISKPAIN, EV_OBITUARY,
    EV_POWERUP_REGEN, EV_PROXIMITY_MINE_STICK, EV_PROXIMITY_MINE_TRIGGER, EV_RAILTRAIL, EV_SHOTGUN,
    EV_USE_ITEM0, EVENT_VALID_MSEC, GIB_HEALTH, GT_CTF, HI_INVULNERABILITY, HI_KAMIKAZE, HI_MEDKIT,
    IT_AMMO, IT_ARMOR, IT_HEALTH, IT_POWERUP, IT_TEAM, IT_WEAPON, MASK_DEADSOLID, MASK_PLAYERSOLID,
    MASK_SHOT, MAX_PS_EVENTS, MOD_BFG, MOD_BFG_SPLASH, MOD_FALLING, MOD_GAUNTLET, MOD_GRAPPLE,
    MOD_GRENADE, MOD_GRENADE_SPLASH, MOD_LAVA, MOD_LIGHTNING, MOD_MACHINEGUN, MOD_PLASMA,
    MOD_PLASMA_SPLASH, MOD_RAILGUN, MOD_ROCKET, MOD_ROCKET_SPLASH, MOD_SHOTGUN, MOD_SLIME,
    MOD_SUICIDE, MOD_TRIGGER_HURT, MOD_UNKNOWN, PERS_ASSIST_COUNT, PERS_CAPTURES,
    PERS_DEFEND_COUNT, PERS_EXCELLENT_COUNT, PERS_GAUNTLET_FRAG_COUNT, PERS_HITS,
    PERS_IMPRESSIVE_COUNT, PERS_KILLED, PERS_RANK, PERS_SCORE, PM_DEAD, PM_INTERMISSION, PM_NORMAL,
    PMF_ALL_TIMES, PMF_DUCKED, PMF_RESPAWNED, PMF_TIME_KNOCKBACK, PW_BATTLESUIT, PW_FLIGHT,
    PW_HASTE, PW_INVIS, PW_INVULNERABILITY, PW_NEUTRALFLAG, PW_QUAD, PW_REGEN, Pmove, STAT_ARMOR,
    STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS, WP_BFG, WP_GAUNTLET, WP_GRAPPLING_HOOK,
    WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_NONE, WP_PLASMAGUN, WP_RAILGUN,
    WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_active::{
    FALL_FAR_DAMAGE, FALL_MEDIUM_DAMAGE, LAVA_DAMAGE_PER_LEVEL, SLIME_DAMAGE_PER_LEVEL,
};
use ioq3_game::g_bot::clamp_bot_skill;
use ioq3_game::g_client::{
    ClientUserInfo, DEFAULT_GRAVITY_INT, DEFAULT_HANDICAP, DEFAULT_PLAYER_SPEED,
    DEFAULT_VIEWHEIGHT_INT, MACHINEGUN_AMMO_FFA, MACHINEGUN_AMMO_TEAM, PLAYER_MAXS, PLAYER_MINS,
    SpawnPoint, build_player_configstring, clean_client_name, client_respawn, client_spawn,
    collect_spawn_points, parse_client_userinfo, select_initial_spawn_point,
    select_random_furthest_spawn_point, select_spawn_point, spot_would_telefrag,
};
use ioq3_game::g_cmd_handlers::{
    ChatScope, CheatPolicy as GameCheatPolicy, ClientSummary, KillOutcome, PlayerCheatFlags,
    PlayerLifeState, TeamBalancePolicy, TeamSwitchOutcome, apply_give_command,
    apply_noclip_to_player_state, check_team_switch_cooldown, cmd_kill, cmd_setviewpos,
    cmd_team_query, cmd_tell, cmd_where, format_broadcast_team_change, format_chat_command,
    parse_give_target, resolve_team_switch, toggle_god, toggle_noclip,
};
use ioq3_game::g_combat::{
    DAMAGE_NO_ARMOR, DAMAGE_NO_KNOCKBACK, DAMAGE_NO_PROTECTION, DAMAGE_RADIUS, DEFAULT_PLAYER_MASS,
    can_damage, compute_damage, radius_damage_points,
};
use ioq3_game::g_items::{
    GlobalPickupBroadcast, ItemRules, PickupPredictMode, finish_spawning_item, item_for_entity,
    respawn_item, touch_item,
};
use ioq3_game::g_main::{
    DEFAULT_CAPTURE_LIMIT, DEFAULT_FRAG_LIMIT, ExitDecision, ExitReason, GameType, MatchLimits,
    PlayerScoreRow, SCORE_NOT_PRESENT, calculate_ranks_for_gametype, check_exit_rules,
};
use ioq3_game::g_missile::{
    MissileSpec, MissileStepOutcome, fire_bfg, fire_grenade, fire_plasma, fire_rocket, step_missile,
};
use ioq3_game::g_mover::{
    MoverState, init_func_bobbing, init_func_door, init_func_plat, init_func_rotating,
    run_mover_step, set_mover_state,
};
use ioq3_game::g_session::{PortalSurfaceSpec, resolve_portal_surfaces};
use ioq3_game::g_spawn::{
    SpawnVars, parse_entity_lump, should_spawn_entity_for_gametype, spawn_float, spawn_int,
    spawn_map_entities_for_gametype, spawn_vector,
};
use ioq3_game::g_team::{
    CtfMapEntities, CtfSpawnPoint, CtfTouchOutcome, FlagCarryState, FlagStatus, FragBonusContext,
    FragBonusKind, PlayerTeamState, Team, TeamGameState, extract_ctf_map_entities, on_same_team,
    pick_team, team_check_hurt_carrier, team_frag_bonuses, touch_flag,
};
use ioq3_game::g_team_arena::{
    CombatantLife, CombatantSnapshot, FireAim, HarvesterEvent, HasteState, MOD_CHAINGUN,
    MOD_JUICED, MOD_KAMIKAZE, MOD_NAIL, MOD_PROXIMITY_MINE, NAILGUN_LIFETIME_MS, OBELISK_MAXS,
    OBELISK_MINS, OneFlagEvent, OneFlagState, OverloadDamageOutcome, PROX_LAUNCHER_SPEED,
    PROX_MINE_SPLASH_DAMAGE, ProxMineEvent, QuadState, ShieldDamageOutcome, TeamArenaHoldable,
    TeamArenaModeState, TeamArenaObjectiveEvent, TeamArenaState, TeamRune, WP_CHAINGUN, WP_NAILGUN,
    WP_PROX_LAUNCHER, is_team_arena_gametype,
};
use ioq3_game::g_trigger::{
    CONTENTS_TRIGGER, JumpPadEventStatus, TRIGGER_TELEPORT_SPECTATOR, TeleportEffects,
    TeleportOutcome, TriggerHurtState, TriggerPushOutcome, aim_at_target, entity_abs_bounds,
    spawn_trigger_entity, trigger_hurt_touch, trigger_push_touch, trigger_teleport_touch,
};
use ioq3_game::g_utils::{GEntity, set_movedir};
use ioq3_game::g_weapon::{
    DEFAULT_SHOTGUN_DAMAGE, GAUNTLET_DAMAGE, GAUNTLET_DISTANCE, LIGHTNING_DAMAGE,
    MACHINEGUN_DAMAGE, MACHINEGUN_SPREAD, MACHINEGUN_TEAM_DAMAGE, RAILGUN_DAMAGE, SURF_NOIMPACT,
    calc_muzzle_point, lightning_trace_endpoint, machinegun_spread_end, railgun_trace_endpoints,
    shotgun_pattern, snap_vector, snap_vector_towards,
};
use ioq3_qcommon::cm_load::{CPlane, ClipMap, SURFACE_CLIP_EPSILON};
use ioq3_qcommon::cm_test::flood_area_connections;
use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::common::info_print;
use ioq3_qcommon::cvar::{CVAR_ARCHIVE, CVAR_LATCH, CVAR_ROM, CVAR_SERVERINFO, CVAR_SYSTEMINFO};
use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::md4;
use ioq3_qcommon::msg::{Msg, UserCmd};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChanError, NetSrc};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::player_state::{MAX_POWERUPS, PlayerState};
use ioq3_qcommon::q_math::{
    angle_vectors, bounds_intersect, dir_to_byte, dot_product, q_crandom, q_rand, vector_add,
    vector_length, vector_ma, vector_scale, vector_subtract,
};
use ioq3_qcommon::q_shared::info_value_for_key;

use crate::dedicated::{
    DedicatedError, DedicatedTickStats, FLATLINE_TOKEN, HEARTBEAT_TOKEN, MASTER_HEARTBEAT_MSEC,
    MAX_UDP_PACKET_SIZE, bind_udp_with_port_fallback, net_adr_to_socket_addr,
    socket_addr_to_net_adr,
};
use crate::sv_bot_chat::{
    ActiveChatParticipant, BotChatPace, BotChatPolicy, ServerBotChat, strip_color_codes,
};
use crate::sv_ccmds::{
    BanKind, ClientSlotState, ClientSlotSummary, GT_FFA, GT_SINGLE_PLAYER, MAX_CLIENTS,
    MapCommandPlan, SERVER_MAXBANS, ServerAdminAction, ServerCmdError, dispatch_server_command,
    format_console_say, format_console_tell, format_dump_user, format_status_table,
};
use crate::sv_client::{
    ChallengeConfig, ChallengeError, ChallengeTable, ClientParseError, ClientState, ConnectParams,
    PROTOCOL_VERSION, ProtocolCompat, RateLimitSpec, SvClient, UserinfoConfig,
    parse_connect_request,
};
use crate::sv_game::{ClientType, ConnectTiming};
use crate::sv_init::{
    CS_GAME_VERSION, CS_INTERMISSION, CS_ITEMS, CS_LEVEL_START_TIME, CS_MESSAGE, CS_PLAYERS,
    CS_SCORES1, CS_SCORES2, CS_SERVERINFO, CS_SYSTEMINFO, InfoStringKind, ServerLifecycleState,
    SvConfigStrings, WorldSectorTree, format_configstring_commands, format_info_string,
};
use crate::sv_loopback::{
    CheatPolicy, ClientSnapshotHistory, DEFAULT_HOSTNAME, DEFAULT_SERVER_ID, LocalServerConfig,
    LocalServerError, OutboundDatagram, PureMode, ServerBan, SnapshotEntityPool,
    SnapshotHistoryEntry,
};
use crate::sv_main::{
    AddressRateLimiter, OOB_ADDR_RATE_BURST, OOB_ADDR_RATE_PERIOD_MS, OobRequest, RateBucket,
    RateDecision, ServerFrameTimer, ServerInfo, StatusPlayer, SvNetchanQueue, TimeoutStatus,
    format_heartbeat_packet, format_info_response, format_oob_packet, format_status_response,
    is_oob_packet, parse_oob_packet, sv_netchan_encode,
};
use crate::sv_snapshot::{
    ClientSnapshot, SNAPFLAG_NOT_ACTIVE, SNAPFLAG_RATE_DELAYED, SNAPFLAG_SERVERCOUNT,
    SVF_BROADCAST, SVF_PORTAL, build_client_snapshot, write_snapshot_to_msg,
};
use crate::sv_voip::{
    ClientVoipCapability, ClientVoipPacket, ServerVoip, VOIP_PROTOCOL_OPUS, VoipMode,
};
use crate::sv_world::SOLID_BMODEL;

/// Legacy Quake III Arena 1.32b/c network protocol version (`68`).
pub const PROTOCOL_LEGACY_68: i32 = PROTOCOL_VERSION;

/// Modern ioquake3 network protocol version (`71`).
pub const PROTOCOL_MODERN_71: i32 = 71;

/// Configstring index for CTF flag status (`CS_FLAGSTATUS` in `bg_public.h`).
pub const CS_FLAGSTATUS: usize = 23;

const MAX_GENTITIES_USIZE: usize = 1024;
const TEMP_EVENT_SLOT_START: usize = 768;
const TEMP_EVENT_SLOT_END: usize = 960;
const PACKET_BACKUP_I32: i32 = 32;
const RELIABLE_COMMAND_MASK: i32 = 63;
const DEFAULT_NATIVE_SEED: i32 = 0x51a7_3c19;
/// Minimum death delay before manual respawn (`client->respawnTime = level.time + 1700`
/// in `player_die`, `code/game/g_combat.c`).
const MIN_RESPAWN_DELAY_MS: i32 = 1_700;
/// Default `g_forcerespawn` auto-respawn timeout in seconds (`g_main.c`, `"20"`).
const DEFAULT_FORCE_RESPAWN_SECS: i32 = 20;
const HAZARD_TICK_MS: i32 = 500;
const MIN_KNOCKBACK_TIME_MS: i32 = 50;
const MAX_KNOCKBACK_TIME_MS: i32 = 200;
const MAX_BOT_SIGHT_RANGE: f32 = 2_600.0;
const NAV_MAX_EDGE_DIST_XY: f32 = 820.0;
const NAV_MAX_STEP_UP: f32 = 96.0;
const NAV_MAX_DROP_DOWN: f32 = 192.0;
const NAV_DEDUP_DIST: f32 = 28.0;
const NAV_ARRIVAL_RADIUS_XY: f32 = 42.0;
const NAV_ARRIVAL_RADIUS_Z: f32 = 64.0;
const NBG_MAX_DIST_XY: f32 = 220.0;
const NBG_MAX_DELTA_Z: f32 = 40.0;
const STUCK_FRAME_THRESHOLD: u32 = 6;
const FLAG_TOUCH_HALF_EXTENT_XY: f32 = 28.0;
const FLAG_TOUCH_HALF_EXTENT_Z: f32 = 40.0;
const MAX_PACKETS_PER_POLL: usize = 2_048;
const RCON_OUTPUT_MAX_BYTES: usize = 1_008;
const SERVER_FULL_PRINT: &str = "print\nServer is full.\n";
const DEFAULT_BOT_NAMES: [&str; 8] = [
    "Sarge", "Visor", "Mynx", "Crash", "Anarki", "Klesk", "Slash", "Xaero",
];
const TIMED_POWERUP_SLOTS: [usize; 6] = [
    PW_QUAD,
    PW_BATTLESUIT,
    PW_HASTE,
    PW_INVIS,
    PW_REGEN,
    PW_FLIGHT,
];

// ============================================================================
// Configuration, Policies, Events, Side Effects & Backend Trait
// ============================================================================

/// Configuration for the native Rust game backend ([`NativeGameBackend`]).
#[derive(Clone, Debug, PartialEq)]
pub struct NativeGameConfig {
    /// Active map name (e.g. `"q3dm1"`, `"q3dm17"`).
    pub map_name: String,
    /// Quake III Arena gametype (`0` = FFA, `1` = Tourney, `3` = TDM, `4` = CTF).
    pub gametype: i32,
    /// Score target before entering intermission (`<= 0` disables).
    pub frag_limit: i32,
    /// Match time limit in minutes (`<= 0` disables).
    pub time_limit_minutes: i32,
    /// Maximum simultaneous client slots (`1..=64`).
    pub max_clients: usize,
    /// Number of AI bots spawned automatically into the arena.
    pub bot_count: usize,
    /// AI bot skill level (`1.0..=5.0`).
    pub bot_skill: f32,
}

impl Default for NativeGameConfig {
    fn default() -> Self {
        Self {
            map_name: String::new(),
            gametype: GT_FFA,
            frag_limit: DEFAULT_FRAG_LIMIT,
            time_limit_minutes: 0,
            max_clients: 8,
            bot_count: 0,
            bot_skill: 3.0,
        }
    }
}

impl NativeGameConfig {
    fn normalized(mut self, map_name: &str) -> Self {
        if !map_name.is_empty() {
            map_name.clone_into(&mut self.map_name);
        }
        self.max_clients = self.max_clients.clamp(1, MAX_CLIENTS);
        self.bot_count = self.bot_count.min(self.max_clients);
        self.bot_skill = clamp_bot_skill(self.bot_skill);
        self
    }
}

/// Network protocol negotiation policy for [`NativeLocalServer`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ProtocolPolicy {
    /// Accept both Protocol 68 (Legacy XOR) and Protocol 71 (Modern checksum) clients
    /// simultaneously, negotiating each client's [`ProtocolCompat`] automatically.
    #[default]
    CrossPlay68And71,
    /// Require an exact protocol version (e.g. `68` or `71`).
    Exact(i32),
}

/// CTF flag transition emitted by [`NativeGameEvent::FlagEvent`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NativeFlagAction {
    /// Player picked up the opposing team's flag.
    PickedUp,
    /// Player dropped a carried flag on death or disconnect.
    Dropped,
    /// Player returned their own dropped flag to base.
    Returned,
    /// Player captured the enemy flag at home base.
    Captured,
}

/// Discrete gameplay events recorded by [`NativeGameBackend`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeGameEvent {
    /// A player fired a weapon.
    WeaponFired {
        /// Client slot of the shooter.
        client_num: usize,
        /// `WP_*` weapon index that fired.
        weapon: usize,
    },
    /// One player fragged another player.
    Frag {
        /// Client slot of the killer.
        killer: usize,
        /// Client slot of the victim.
        victim: usize,
        /// `WP_*` weapon index (`WP_NONE` for environmental/non-weapon frags).
        weapon: usize,
    },
    /// A player died to self-damage, `kill`, or a map hazard.
    Suicide {
        /// Client slot of the victim.
        victim: usize,
        /// `WP_*` weapon index (`WP_NONE` for hazards/commands).
        weapon: usize,
    },
    /// A player picked up a map item.
    ItemPickup {
        /// Client slot of the player.
        client_num: usize,
        /// Picked-up item classname (e.g. `"item_health"`, `"weapon_rocketlauncher"`).
        classname: String,
    },
    /// A player was launched by a `trigger_push` jump pad.
    JumpPadLaunch {
        /// Client slot of the launched player.
        client_num: usize,
    },
    /// A player was teleported by a `trigger_teleport` volume.
    Teleported {
        /// Client slot of the teleported player.
        client_num: usize,
    },
    /// A player interacted with a CTF flag.
    FlagEvent {
        /// Client slot of the acting player.
        client_num: usize,
        /// Team owning the flag.
        team: Team,
        /// Action performed on the flag.
        action: NativeFlagAction,
    },
    /// The match met an exit condition and entered intermission.
    MatchEnded {
        /// Exit reason that ended the match.
        reason: ExitReason,
    },
}

/// Side effects returned by [`ServerGameBackend`] lifecycle callbacks for the
/// hosting server to broadcast to connected clients.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeGameSideEffects {
    /// Server-to-client reliable commands (`-1` = broadcast, `>= 0` = single slot).
    pub server_commands: Vec<(i32, String)>,
    /// Modified configstring `(index, value)` pairs to mirror and broadcast.
    pub changed_configstrings: Vec<(usize, String)>,
    /// Server console log lines emitted by game logic.
    pub prints: Vec<String>,
}

impl NativeGameSideEffects {
    fn extend_from(&mut self, mut other: Self) {
        self.server_commands.append(&mut other.server_commands);
        self.changed_configstrings
            .append(&mut other.changed_configstrings);
        self.prints.append(&mut other.prints);
    }

    fn broadcast_cmd(&mut self, text: String) {
        self.server_commands.push((-1, text));
    }

    fn send_cmd(&mut self, client_num: usize, text: String) {
        if let Ok(slot) = i32::try_from(client_num) {
            self.server_commands.push((slot, text));
        }
    }

    fn set_cs(&mut self, index: usize, value: String) {
        self.changed_configstrings.push((index, value));
    }
}

/// World-linked snapshot entity exported by [`ServerGameBackend::snapshot_entities`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeWorldEntity {
    /// Network entity number (`0..MAX_GENTITIES`).
    pub number: usize,
    /// Serialized Quake III [`EntityState`].
    pub state: EntityState,
    /// Local bounding box minimum for BSP leaf linking.
    pub mins: [f32; 3],
    /// Local bounding box maximum for BSP leaf linking.
    pub maxs: [f32; 3],
    /// Collision contents flags (`CONTENTS_*`).
    pub contents: i32,
    /// Server visibility flags (`SVF_*`).
    pub sv_flags: i32,
}

/// Server game backend interface implemented by [`NativeGameBackend`].
///
/// Mirrors the `gameExport_t` lifecycle (`GAME_CLIENT_CONNECT`,
/// `GAME_CLIENT_BEGIN`, `GAME_CLIENT_USERINFO_CHANGED`, `GAME_CLIENT_THINK`,
/// `GAME_CLIENT_COMMAND`, `GAME_CLIENT_DISCONNECT`, `GAME_RUN_FRAME`) directly
/// in safe Rust without any QVM bytecode boundary.
pub trait ServerGameBackend: fmt::Debug {
    /// Validate and initialize a connecting client slot.
    ///
    /// # Errors
    ///
    /// Returns a denial message string if the client cannot be admitted.
    fn client_connect(
        &mut self,
        client_num: usize,
        userinfo: &str,
        timing: ConnectTiming,
        client_type: ClientType,
    ) -> Result<NativeGameSideEffects, String>;

    /// Spawn a connected client into the active world (`ClientBegin`).
    fn client_begin(&mut self, client_num: usize) -> NativeGameSideEffects;

    /// Apply updated client userinfo and refresh `CS_PLAYERS + client_num`.
    fn client_userinfo_changed(
        &mut self,
        client_num: usize,
        userinfo: &str,
    ) -> NativeGameSideEffects;

    /// Process one [`UserCmd`] for `client_num` (`ClientThink_real`).
    fn client_think(&mut self, client_num: usize, cmd: UserCmd) -> NativeGameSideEffects;

    /// Execute a reliable client command (`say`, `kill`, `team`, `god`, `noclip`, `give`, etc.).
    fn client_command(
        &mut self,
        client_num: usize,
        command_line: &str,
        cheats: CheatPolicy,
    ) -> NativeGameSideEffects;

    /// Clean up a disconnecting client slot (`ClientDisconnect`).
    fn client_disconnect(&mut self, client_num: usize) -> NativeGameSideEffects;

    /// Advance world simulation to `level_time_ms` (`G_RunFrame`).
    fn run_frame(&mut self, level_time_ms: i32) -> NativeGameSideEffects;

    /// Borrow the authoritative [`PlayerState`] for `client_num`, if active.
    fn player_state(&self, client_num: usize) -> Option<&PlayerState>;

    /// Export all currently active world entities for snapshot construction.
    fn snapshot_entities(&self) -> Vec<NativeWorldEntity>;

    /// Export initial configstring `(index, value)` pairs for gamestate construction.
    fn initial_configstrings(&self) -> Vec<(usize, String)>;

    /// Return the current scoreboard score for `client_num`.
    fn client_score(&self, client_num: usize) -> i32;
}

// ============================================================================
// Internal Helper Conversions & Collision Host (Zero `as` Casts)
// ============================================================================

/// Bit-exact IEEE-754 round-to-nearest-even conversion from `i32` to `f32`.
fn i32_to_f32(value: i32) -> f32 {
    let abs = value.unsigned_abs();
    if abs == 0 {
        return 0.0;
    }
    let lz = abs.leading_zeros();
    let norm = abs << lz;
    let exp = 158_u32 - lz;
    let sig = norm >> 8;
    let rem = norm & 0xff;
    let round_up = rem > 0x80 || (rem == 0x80 && (sig & 1) != 0);
    let sign = if value < 0 { 0x8000_0000_u32 } else { 0 };
    let bits = sign | ((exp << 23) + (sig & 0x007f_ffff) + u32::from(round_up));
    f32::from_bits(bits)
}

/// Saturating truncating conversion from `f64` to `i32`.
fn f64_to_i32_trunc(value: f64) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let bits = value.to_bits();
    let neg = (bits >> 63) != 0;
    let exp_raw = (bits >> 52) & 0x7ff;
    if exp_raw < 1023 {
        return 0;
    }
    if exp_raw >= 1054 {
        return if neg { i32::MIN } else { i32::MAX };
    }
    let exp = exp_raw - 1023;
    let sig = (bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000;
    let mag = sig >> (52 - exp);
    let signed = i32::try_from(mag).unwrap_or(i32::MAX);
    if neg { -signed } else { signed }
}

fn distance_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = vector_subtract(&a, &b);
    vector_length(&d)
}

fn distance_xy(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx.hypot(dy)
}

fn game_cheat_policy(policy: CheatPolicy) -> GameCheatPolicy {
    match policy {
        CheatPolicy::Disabled => GameCheatPolicy::Disabled,
        CheatPolicy::Enabled => GameCheatPolicy::Enabled,
    }
}

const fn resolve_game_type(raw: i32) -> (GameType, i32) {
    if is_team_arena_gametype(raw) {
        (GameType::Ctf, raw)
    } else if let Some(gt) = GameType::from_i32(raw) {
        (gt, gt.as_i32())
    } else {
        (GameType::Ffa, GT_FFA)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TraceBehavior {
    MovementSweep,
    WeaponTrace,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CtfFlagsPresence {
    Absent,
    Present,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SpawnPhase {
    Initial,
    Respawn,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

#[derive(Clone, Copy, Debug)]
struct PlayerCollider {
    entity_num: i32,
    mins: [f32; 3],
    maxs: [f32; 3],
    center: [f32; 3],
}

#[derive(Clone, Debug)]
struct ActiveMissile {
    ent: GEntity,
    owner: usize,
    spec: MissileSpec,
    quad_mult: i32,
}

#[derive(Clone, Copy, Debug)]
struct NativeTempEvent {
    entity_num: usize,
    created_at_ms: i32,
    sv_flags: i32,
    state: EntityState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ColliderScope {
    LivingOnly,
    LivingAndIntactCorpses,
}

struct MissileDetonation {
    missile: ActiveMissile,
    pos: [f32; 3],
    normal: [f32; 3],
    hit_entity: Option<i32>,
    dir: [f32; 3],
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
    mod_override: Option<i32>,
}

impl DamageRequest {
    const fn means_of_death(&self) -> i32 {
        if let Some(mod_id) = self.mod_override {
            return mod_id;
        }
        let is_splash = (self.dflags & DAMAGE_RADIUS) != 0;
        match (self.weapon, is_splash) {
            (WP_GAUNTLET, _) => MOD_GAUNTLET,
            (WP_MACHINEGUN, _) => MOD_MACHINEGUN,
            (WP_SHOTGUN, _) => MOD_SHOTGUN,
            (WP_GRENADE_LAUNCHER, false) => MOD_GRENADE,
            (WP_GRENADE_LAUNCHER, true) => MOD_GRENADE_SPLASH,
            (WP_ROCKET_LAUNCHER, false) => MOD_ROCKET,
            (WP_ROCKET_LAUNCHER, true) => MOD_ROCKET_SPLASH,
            (WP_PLASMAGUN, false) => MOD_PLASMA,
            (WP_PLASMAGUN, true) => MOD_PLASMA_SPLASH,
            (WP_RAILGUN, _) => MOD_RAILGUN,
            (WP_LIGHTNING, _) => MOD_LIGHTNING,
            (WP_BFG, false) => MOD_BFG,
            (WP_BFG, true) => MOD_BFG_SPLASH,
            (WP_GRAPPLING_HOOK, _) => MOD_GRAPPLE,
            (WP_NAILGUN, _) => MOD_NAIL,
            (WP_CHAINGUN, _) => MOD_CHAINGUN,
            (WP_PROX_LAUNCHER, _) => MOD_PROXIMITY_MINE,
            _ => MOD_UNKNOWN,
        }
    }
}

struct NativeCollisionHost<'a> {
    clip_map: &'a ClipMap,
    colliders: &'a [PlayerCollider],
    behavior: TraceBehavior,
}

impl<'a> NativeCollisionHost<'a> {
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

impl PmoveHost for NativeCollisionHost<'_> {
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

    let move_delta = vector_subtract(&end, &start);
    let starts_inside = (0..3).all(|a| start[a] >= exp_min[a] && start[a] <= exp_max[a]);
    if starts_inside {
        if behavior == TraceBehavior::MovementSweep {
            let to_center = vector_subtract(&collider.center, &start);
            if dot_product(&move_delta, &to_center) <= 0.0 {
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
        let d = move_delta[axis];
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
        let ray_len = vector_length(&move_delta);
        let backoff = if ray_len > SURFACE_CLIP_EPSILON {
            SURFACE_CLIP_EPSILON / ray_len
        } else {
            0.0
        };
        (t_enter - backoff).clamp(0.0, max_fraction)
    } else {
        t_enter.clamp(0.0, max_fraction)
    };

    let endpos = vector_ma(&start, frac, &move_delta);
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

// ============================================================================
// Native Client State & NativeGameBackend
// ============================================================================

/// Tracks manual respawn button edge-latching while a player is dead (`PM_DEAD`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum RespawnInputState {
    /// Attack/Use was still held when killed; wait for release before accepting a fresh press.
    HeldAtDeath,
    /// Attack/Use has been released; a fresh press after `ready_at_ms` triggers respawn.
    #[default]
    WaitingForPress,
    /// Player pressed Attack/Use after `ready_at_ms`; respawn immediately.
    Requested,
}

/// Whether a player's body is still intact or has already exploded into gibs (`GibEntity`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum CorpseState {
    #[default]
    Intact,
    Gibbed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KillTransition {
    Alive,
    Killed,
}

#[derive(Clone, Copy, Debug)]
struct VictimDamageResult {
    origin: [f32; 3],
    dropped_flag: Option<(Team, [f32; 3])>,
    should_gib: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum BotGreetingState {
    #[default]
    Pending,
    Attempted,
}

#[derive(Clone, Debug)]
struct NativeClient {
    slot: usize,
    userinfo: ClientUserInfo,
    team: Team,
    client_type: ClientType,
    in_world: bool,
    ps: PlayerState,
    cheat_flags: PlayerCheatFlags,
    frags: i32,
    deaths: i32,
    accuracy_shots: i32,
    accuracy_hits: i32,
    cached_event: i32,
    cached_event_parm: i32,
    enter_time_ms: i32,
    time_residual_ms: i32,
    last_timer_ms: i32,
    respawn_at_ms: Option<i32>,
    respawn_input: RespawnInputState,
    corpse: CorpseState,
    last_kill_time_ms: Option<i32>,
    switch_team_time_ms: i32,
    next_hazard_damage_ms: i32,
    last_cmd: UserCmd,
    carrying_flag: Option<Team>,
    team_state: PlayerTeamState,
    brain: Option<BotBrain>,
    bot_greeting: BotGreetingState,
    nav_goal_node: Option<usize>,
    nav_retarget_at_ms: i32,
    prev_origin: [f32; 3],
    stuck_ticks: u32,
    unstuck_until_ms: i32,
    unstuck_yaw_dir: i8,
}

/// Packed `EntityState::solid` X/Y half-width for living players (`PLAYER_MAXS[0]`).
const PLAYER_SOLID_HALF_WIDTH: i32 = 15;
/// Packed `EntityState::solid` downward Z extent for living players (`-PLAYER_MINS[2]`).
const PLAYER_SOLID_Z_DOWN: i32 = 24;
/// Standing player bounding-box top Z extent (`PLAYER_MAXS[2]`).
const PLAYER_STAND_MAXS_Z: i32 = 32;
/// Crouching player bounding-box top Z extent (`CROUCH_MAXS_Z` / `CROUCH_HEIGHT`).
const PLAYER_CROUCH_MAXS_Z: i32 = 16;

fn encode_player_solid_and_bounds(client: &NativeClient) -> (i32, [f32; 3], i32) {
    if client.corpse == CorpseState::Gibbed {
        return (0, PLAYER_MAXS, 0);
    }
    if client.ps.stats[STAT_HEALTH] <= 0 {
        return (
            0,
            [PLAYER_MAXS[0], PLAYER_MAXS[1], DEAD_HEIGHT],
            CONTENTS_CORPSE,
        );
    }
    let is_ducked = (client.ps.pm_flags & PMF_DUCKED) != 0;
    let (max_z, max_z_f32) = if is_ducked {
        (PLAYER_CROUCH_MAXS_Z, CROUCH_HEIGHT)
    } else {
        (PLAYER_STAND_MAXS_Z, PLAYER_MAXS[2])
    };
    let x = PLAYER_SOLID_HALF_WIDTH.clamp(1, 255);
    let zd = PLAYER_SOLID_Z_DOWN.clamp(1, 255);
    let zu = (max_z + 32).clamp(1, 255);
    let solid = (zu << 16) | (zd << 8) | x;
    (
        solid,
        [PLAYER_MAXS[0], PLAYER_MAXS[1], max_z_f32],
        CONTENTS_BODY,
    )
}

fn player_snapshot_entity(client: &NativeClient) -> NativeWorldEntity {
    let slot_i32 = i32::try_from(client.slot).unwrap_or(0);
    let mut e_flags = client.ps.e_flags;
    if client.ps.stats[STAT_HEALTH] <= 0 {
        e_flags |= EF_DEAD;
    } else {
        e_flags &= !EF_DEAD;
    }
    let mut powerups = 0_i32;
    for (idx, &timer) in client.ps.powerups.iter().enumerate().take(MAX_POWERUPS) {
        if timer != 0 {
            powerups |= 1_i32 << idx;
        }
    }
    let e_type = if client.corpse == CorpseState::Gibbed {
        ET_INVISIBLE
    } else {
        ET_PLAYER
    };
    let (solid, maxs, contents) = encode_player_solid_and_bounds(client);
    let mut state = EntityState {
        number: slot_i32,
        e_type,
        e_flags,
        client_num: slot_i32,
        origin: client.ps.origin,
        angles: client.ps.viewangles,
        angles2: [0.0, i32_to_f32(client.ps.movement_dir), 0.0],
        modelindex: 0,
        solid,
        weapon: client.ps.weapon,
        legs_anim: client.ps.legs_anim,
        torso_anim: client.ps.torso_anim,
        ground_entity_num: client.ps.ground_entity_num,
        powerups,
        event: client.cached_event,
        event_parm: client.cached_event_parm,
        loop_sound: client.ps.loop_sound,
        generic1: client.ps.generic1,
        ..EntityState::default()
    };
    state.pos.tr_type = TR_INTERPOLATE;
    state.pos.tr_base = client.ps.origin;
    state.pos.tr_delta = client.ps.velocity;
    state.apos.tr_type = TR_INTERPOLATE;
    state.apos.tr_base = client.ps.viewangles;
    NativeWorldEntity {
        number: client.slot,
        state,
        mins: PLAYER_MINS,
        maxs,
        contents,
        sv_flags: 0,
    }
}

#[derive(Clone, Debug)]
struct WorldTriggers {
    entities: Vec<GEntity>,
    jump_pad_indices: Vec<usize>,
    teleporter_indices: Vec<usize>,
    hurt_triggers: Vec<(usize, TriggerHurtState)>,
}

/// Complete 100%-native Rust Quake III Arena game backend (zero QVM).
///
/// Parses real IBSP v46 entity lumps (`info_player_deathmatch`, CTF spawns and
/// flags, `bg_itemlist` items, `trigger_push` jump pads, `trigger_teleport`
/// teleporters, `trigger_hurt` damage volumes) and executes live multiplayer
/// physics (`bg_pmove`), weapons (`g_weapon`, `g_missile`), combat (`g_combat`),
/// pickups (`g_items`), client commands (`g_cmd_handlers`), match rules
/// (`g_main`), and AI bots (`ai_main`) directly against a real [`ClipMap`].
#[derive(Debug)]
pub struct NativeGameBackend {
    config: NativeGameConfig,
    gametype: GameType,
    clip_map: ClipMap,
    dm_spawns: Vec<SpawnPoint>,
    intermission_point: Option<SpawnPoint>,
    ctf_entities: CtfMapEntities,
    ctf_flags: CtfFlagsPresence,
    team_game: TeamGameState,
    team_arena: TeamArenaState,
    world_entities: Vec<GEntity>,
    jump_pad_indices: Vec<usize>,
    teleporter_indices: Vec<usize>,
    hurt_triggers: Vec<(usize, TriggerHurtState)>,
    items: Vec<GEntity>,
    movers: Vec<GEntity>,
    portals: Vec<EntityState>,
    item_rules: ItemRules,
    items_configstring: String,
    nav_nodes: Vec<NavNode>,
    slots: Vec<Option<NativeClient>>,
    missiles: Vec<ActiveMissile>,
    temp_events: Vec<NativeTempEvent>,
    next_temp_event_slot: usize,
    next_death_anim: i32,
    level_time_ms: i32,
    level_start_time_ms: i32,
    force_respawn_secs: i32,
    pmove_fixed: i32,
    pmove_msec: i32,
    ended: Option<ExitReason>,
    prng_seed: i32,
    total_frags: u32,
    total_shots: u32,
    total_pickups: u32,
    events: Vec<NativeGameEvent>,
    bot_chat: ServerBotChat,
}

impl NativeGameBackend {
    /// Load a Quake III Arena IBSP v46 map from bytes and construct a
    /// [`NativeGameBackend`].
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError::ClipMap`] if `bsp_bytes` fails IBSP v46 parsing.
    pub fn from_bsp_bytes(
        bsp_bytes: &[u8],
        config: NativeGameConfig,
    ) -> Result<Self, LocalServerError> {
        let mut clip_map = ClipMap::load(bsp_bytes)?;
        if !config.map_name.is_empty() {
            clip_map.name = format!("maps/{}.bsp", config.map_name);
        }
        flood_area_connections(&mut clip_map);
        Ok(Self::from_clip_map(clip_map, config))
    }

    /// Construct a [`NativeGameBackend`] from an already-loaded [`ClipMap`].
    #[must_use]
    pub fn from_clip_map(clip_map: ClipMap, config: NativeGameConfig) -> Self {
        let map_name = config.map_name.clone();
        let mut config = config.normalized(&map_name);
        let (gametype, gametype_id) = resolve_game_type(config.gametype);
        config.gametype = gametype_id;
        let mut prng_seed = DEFAULT_NATIVE_SEED;

        let raw_vars: Vec<SpawnVars> = parse_entity_lump(&clip_map.entity_string)
            .into_iter()
            .filter(|vars| should_spawn_entity_for_gametype(vars, gametype_id))
            .collect();
        let spawned = spawn_map_entities_for_gametype(&clip_map.entity_string, gametype_id);
        let all_spawns = collect_spawn_points(&spawned);
        let dm_spawns: Vec<SpawnPoint> = all_spawns
            .iter()
            .filter(|s| s.is_deathmatch())
            .cloned()
            .collect();
        let intermission_point = all_spawns.iter().find(|s| s.is_intermission()).cloned();
        let ctf_entities = extract_ctf_map_entities(&raw_vars);
        let team_arena = TeamArenaState::from_map(gametype_id, &raw_vars, &ctf_entities);

        let (ctf_flags, team_game) =
            match (ctf_entities.red_flag_origin, ctf_entities.blue_flag_origin) {
                (Some(red_origin), Some(blue_origin)) => (
                    CtfFlagsPresence::Present,
                    TeamGameState::new(red_origin, blue_origin, DEFAULT_CAPTURE_LIMIT),
                ),
                _ => (
                    CtfFlagsPresence::Absent,
                    TeamGameState::new([0.0; 3], [0.0; 3], DEFAULT_CAPTURE_LIMIT),
                ),
            };

        let mut triggers = build_world_triggers(&clip_map, &raw_vars, &spawned, &mut prng_seed);
        let items = build_map_items(&clip_map, &spawned, &mut prng_seed);
        assign_trigger_snapshot_numbers(
            &mut triggers,
            config.max_clients.saturating_add(items.len()),
        );
        let movers = build_map_movers(&clip_map, &raw_vars);
        let portals = build_map_portals(&raw_vars);
        let items_configstring = build_items_configstring(&items);
        let nav_nodes = build_navigation_graph(
            &clip_map,
            &dm_spawns,
            &ctf_entities,
            ctf_flags,
            &triggers,
            &items,
        );

        let item_rules = ItemRules {
            gametype: gametype_id,
            ..ItemRules::default()
        };

        let slots = (0..config.max_clients).map(|_| None).collect();

        Self {
            config,
            gametype,
            clip_map,
            dm_spawns,
            intermission_point,
            ctf_entities,
            ctf_flags,
            team_game,
            team_arena,
            world_entities: triggers.entities,
            jump_pad_indices: triggers.jump_pad_indices,
            teleporter_indices: triggers.teleporter_indices,
            hurt_triggers: triggers.hurt_triggers,
            items,
            movers,
            portals,
            item_rules,
            items_configstring,
            nav_nodes,
            slots,
            missiles: Vec::new(),
            temp_events: Vec::new(),
            next_temp_event_slot: TEMP_EVENT_SLOT_START,
            next_death_anim: 0,
            level_time_ms: 0,
            level_start_time_ms: 0,
            force_respawn_secs: DEFAULT_FORCE_RESPAWN_SECS,
            pmove_fixed: 0,
            pmove_msec: 8,
            ended: None,
            prng_seed,
            total_frags: 0,
            total_shots: 0,
            total_pickups: 0,
            events: Vec::new(),
            bot_chat: ServerBotChat::new(),
        }
    }

    /// Load `botfiles/` chat tables and `scripts/bots.txt` from `paks` into [`ServerBotChat`],
    /// registering any already-connected AI bots and triggering initial `BotChat_EnterGame`
    /// greetings when at least two participants are in the arena.
    pub fn enable_bot_chat_from_paks(&mut self, paks: Arc<PakSet>) -> bool {
        if !self.bot_chat.attach_paks(paks) {
            return false;
        }
        let existing_bots: Vec<(usize, String, String, f32)> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| c.client_type == ClientType::Bot)
            .map(|c| {
                let skill = c
                    .brain
                    .as_ref()
                    .map_or(self.config.bot_skill, |b| b.profile().skill);
                (
                    c.slot,
                    c.userinfo.name.clone(),
                    c.userinfo.model.clone(),
                    skill,
                )
            })
            .collect();
        for (slot, name, model, skill) in existing_bots {
            let _ = self
                .bot_chat
                .register_bot(slot, &name, &model, skill, self.level_time_ms);
        }
        self.try_trigger_pending_bot_greetings();
        true
    }

    /// Update `bot_nochat` ([`BotChatPolicy`]) and `bot_fastchat` ([`BotChatPace`]) on the
    /// active [`ServerBotChat`] manager.
    pub fn configure_bot_chat(&mut self, policy: BotChatPolicy, pace: BotChatPace) {
        self.bot_chat.set_policy(policy);
        self.bot_chat.set_pace(pace);
    }

    /// Borrow the server-side [`ServerBotChat`] coordinator.
    #[must_use]
    pub const fn bot_chat(&self) -> &ServerBotChat {
        &self.bot_chat
    }

    /// Borrow the active [`NativeGameConfig`].
    #[must_use]
    pub const fn config(&self) -> &NativeGameConfig {
        &self.config
    }

    /// Borrow the parsed BSP [`ClipMap`].
    #[must_use]
    pub const fn clip_map(&self) -> &ClipMap {
        &self.clip_map
    }

    /// Current level simulation timestamp in milliseconds.
    #[must_use]
    pub const fn level_time_ms(&self) -> i32 {
        self.level_time_ms
    }

    /// Match exit reason if the match has entered intermission.
    #[must_use]
    pub const fn ended(&self) -> Option<ExitReason> {
        self.ended
    }

    /// Borrow parsed deathmatch spawn points.
    #[must_use]
    pub fn spawn_points(&self) -> &[SpawnPoint] {
        &self.dm_spawns
    }

    /// Number of loaded map pickup items.
    #[must_use]
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Borrow all map pickup item entities.
    #[must_use]
    pub fn items(&self) -> &[GEntity] {
        &self.items
    }

    /// Number of loaded inline brush mover entities (`func_door`, `func_plat`,
    /// `func_bobbing`, `func_rotating`, `func_static`, `func_button`, `func_pendulum`).
    #[must_use]
    pub fn mover_count(&self) -> usize {
        self.movers.len()
    }

    /// Borrow all loaded inline brush mover entities.
    #[must_use]
    pub fn movers(&self) -> &[GEntity] {
        &self.movers
    }

    /// Number of resolved `misc_portal_surface` portal/mirror entities.
    #[must_use]
    pub fn portal_count(&self) -> usize {
        self.portals.len()
    }

    /// Re-filter and re-spawn map entities, triggers, items, and CTF flags for `gametype`
    /// (called on `map_restart` when `g_gametype` changes).
    pub fn reload_entities_for_gametype(&mut self, gametype_raw: i32) {
        let (gametype, gametype_id) = resolve_game_type(gametype_raw);
        self.config.gametype = gametype_id;
        self.gametype = gametype;
        self.item_rules.gametype = gametype_id;

        let mut prng_seed = DEFAULT_NATIVE_SEED;
        let raw_vars: Vec<SpawnVars> = parse_entity_lump(&self.clip_map.entity_string)
            .into_iter()
            .filter(|vars| should_spawn_entity_for_gametype(vars, gametype_id))
            .collect();
        let spawned = spawn_map_entities_for_gametype(&self.clip_map.entity_string, gametype_id);
        let all_spawns = collect_spawn_points(&spawned);
        self.dm_spawns = all_spawns
            .iter()
            .filter(|s| s.is_deathmatch())
            .cloned()
            .collect();
        self.intermission_point = all_spawns.iter().find(|s| s.is_intermission()).cloned();
        self.ctf_entities = extract_ctf_map_entities(&raw_vars);
        self.team_arena = TeamArenaState::from_map(gametype_id, &raw_vars, &self.ctf_entities);

        let (ctf_flags, team_game) = match (
            self.ctf_entities.red_flag_origin,
            self.ctf_entities.blue_flag_origin,
        ) {
            (Some(red_origin), Some(blue_origin)) => (
                CtfFlagsPresence::Present,
                TeamGameState::new(red_origin, blue_origin, DEFAULT_CAPTURE_LIMIT),
            ),
            _ => (
                CtfFlagsPresence::Absent,
                TeamGameState::new([0.0; 3], [0.0; 3], DEFAULT_CAPTURE_LIMIT),
            ),
        };
        self.ctf_flags = ctf_flags;
        self.team_game = team_game;

        let mut triggers =
            build_world_triggers(&self.clip_map, &raw_vars, &spawned, &mut prng_seed);
        self.items = build_map_items(&self.clip_map, &spawned, &mut prng_seed);
        assign_trigger_snapshot_numbers(
            &mut triggers,
            self.config.max_clients.saturating_add(self.items.len()),
        );
        self.movers = build_map_movers(&self.clip_map, &raw_vars);
        self.portals = build_map_portals(&raw_vars);
        self.items_configstring = build_items_configstring(&self.items);
        self.nav_nodes = build_navigation_graph(
            &self.clip_map,
            &self.dm_spawns,
            &self.ctf_entities,
            self.ctf_flags,
            &triggers,
            &self.items,
        );
        self.world_entities = triggers.entities;
        self.jump_pad_indices = triggers.jump_pad_indices;
        self.teleporter_indices = triggers.teleporter_indices;
        self.hurt_triggers = triggers.hurt_triggers;
        self.prng_seed = prng_seed;
    }

    /// Number of loaded `trigger_push` jump pads.
    #[must_use]
    pub fn jump_pad_count(&self) -> usize {
        self.jump_pad_indices.len()
    }

    /// World-space bounding box `(absmin, absmax)` and launch velocity for jump pad `index`.
    #[must_use]
    pub fn jump_pad_info(&self, index: usize) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
        let ent_idx = *self.jump_pad_indices.get(index)?;
        let ent = self.world_entities.get(ent_idx)?;
        let (absmin, absmax) = entity_abs_bounds(ent);
        Some((absmin, absmax, ent.s.origin2))
    }

    /// Number of loaded `trigger_teleport` volumes.
    #[must_use]
    pub fn teleporter_count(&self) -> usize {
        self.teleporter_indices.len()
    }

    /// World-space bounding box `(absmin, absmax)` for teleporter `index`.
    #[must_use]
    pub fn teleporter_bounds(&self, index: usize) -> Option<([f32; 3], [f32; 3])> {
        let ent_idx = *self.teleporter_indices.get(index)?;
        let ent = self.world_entities.get(ent_idx)?;
        Some(entity_abs_bounds(ent))
    }

    /// Number of loaded `trigger_hurt` volumes.
    #[must_use]
    pub fn hurt_trigger_count(&self) -> usize {
        self.hurt_triggers.len()
    }

    /// Number of active projectiles currently in flight.
    #[must_use]
    pub fn active_missile_count(&self) -> usize {
        self.missiles.len()
    }

    /// Total frags scored during the current match.
    #[must_use]
    pub const fn total_frags(&self) -> u32 {
        self.total_frags
    }

    /// Total weapon shots fired during the current match.
    #[must_use]
    pub const fn total_shots(&self) -> u32 {
        self.total_shots
    }

    /// Total item pickups completed during the current match.
    #[must_use]
    pub const fn total_pickups(&self) -> u32 {
        self.total_pickups
    }

    /// Borrow all recorded [`NativeGameEvent`] entries since the last drain.
    #[must_use]
    pub fn events(&self) -> &[NativeGameEvent] {
        &self.events
    }

    /// Drain and return all accumulated [`NativeGameEvent`] entries.
    pub fn drain_events(&mut self) -> Vec<NativeGameEvent> {
        std::mem::take(&mut self.events)
    }

    /// Mutably borrow `client_num`'s [`PlayerState`] (useful for tests and inspection).
    pub fn player_state_mut(&mut self, client_num: usize) -> Option<&mut PlayerState> {
        self.slots
            .get_mut(client_num)
            .and_then(Option::as_mut)
            .map(|c| &mut c.ps)
    }

    /// Synchronize a client's calculated round-trip ping (`SvClient::ping`) into
    /// `PlayerState::ping` so snapshots and `scores` commands report real pings.
    pub fn set_client_ping(&mut self, client_num: usize, ping_ms: i32) {
        if let Some(Some(client)) = self.slots.get_mut(client_num) {
            client.ps.ping = if client.client_type == ClientType::Bot {
                0
            } else {
                ping_ms.clamp(0, 999)
            };
        }
    }

    /// Reset match state in place for `map_restart 0`, keeping connected clients
    /// and respawning them cleanly at `new_level_time_ms`.
    pub fn reset_for_restart(&mut self, new_level_time_ms: i32) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        self.level_time_ms = new_level_time_ms;
        self.level_start_time_ms = new_level_time_ms;
        self.ended = None;
        self.missiles.clear();
        self.temp_events.clear();
        self.team_game.red_score = 0;
        self.team_game.blue_score = 0;
        self.team_arena.reset();
        self.bot_chat.reset_for_map_restart(new_level_time_ms);
        for item in &mut self.items {
            if item.inuse {
                let _ = respawn_item(item);
            }
        }
        effects.set_cs(CS_LEVEL_START_TIME, new_level_time_ms.to_string());
        effects.set_cs(CS_INTERMISSION, "0".to_owned());

        let active_slots: Vec<(usize, Team, ClientUserInfo)> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .map(|c| (c.slot, c.team, c.userinfo.clone()))
            .collect();
        for (slot, team, userinfo) in active_slots {
            let spot = self.choose_spawn_point(team, SpawnPhase::Initial, None);
            let ps = self.build_spawn_player_state(slot, &userinfo, team, &spot, None);
            if let Some(Some(client)) = self.slots.get_mut(slot) {
                client.ps = ps;
                client.frags = 0;
                client.deaths = 0;
                client.accuracy_shots = 0;
                client.accuracy_hits = 0;
                client.cached_event = 0;
                client.cached_event_parm = 0;
                client.enter_time_ms = new_level_time_ms;
                client.time_residual_ms = 0;
                client.last_timer_ms = new_level_time_ms;
                client.respawn_at_ms = None;
                client.respawn_input = RespawnInputState::WaitingForPress;
                client.corpse = CorpseState::Intact;
                client.carrying_flag = None;
                client.prev_origin = spot.origin;
                client.last_cmd = UserCmd {
                    server_time: new_level_time_ms,
                    weapon: u8::try_from(client.ps.weapon).unwrap_or(0),
                    ..UserCmd::default()
                };
            }
            if let Some(cs) = self.build_player_cs(slot) {
                effects.set_cs(CS_PLAYERS + slot, cs);
            }
        }
        self.update_ranks_and_exit_rules(&mut effects);
        effects
    }

    /// Active [`Team`] assigned to `client_num`, if connected.
    #[must_use]
    pub fn client_team(&self, client_num: usize) -> Option<Team> {
        self.slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map(|c| c.team)
    }

    /// Current frag count for `client_num`.
    #[must_use]
    pub fn client_frags(&self, client_num: usize) -> i32 {
        self.slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map_or(0, |c| c.frags)
    }

    /// Current death count for `client_num`.
    #[must_use]
    pub fn client_deaths(&self, client_num: usize) -> i32 {
        self.slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map_or(0, |c| c.deaths)
    }

    /// Active [`PlayerCheatFlags`] for `client_num`, if connected.
    #[must_use]
    pub fn client_cheat_flags(&self, client_num: usize) -> Option<PlayerCheatFlags> {
        self.slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map(|c| c.cheat_flags)
    }

    /// Returns `true` if `client_num` is an AI-controlled bot.
    #[must_use]
    pub fn is_bot(&self, client_num: usize) -> bool {
        self.slots
            .get(client_num)
            .and_then(Option::as_ref)
            .is_some_and(|c| c.client_type == ClientType::Bot)
    }

    /// Borrow the active [`TeamGameState`] for CTF flag and team-score inspection.
    #[must_use]
    pub const fn team_game(&self) -> &TeamGameState {
        &self.team_game
    }

    /// Borrow the active [`TeamArenaState`] for Team Arena (`missionpack`) inspection.
    #[must_use]
    pub const fn team_arena(&self) -> &TeamArenaState {
        &self.team_arena
    }

    /// Grant a persistent Team Arena rune (`PW_SCOUT`, `PW_GUARD`, `PW_DOUBLER`, `PW_AMMOREGEN`)
    /// to `client_num`, updating `PlayerState` immediately.
    pub fn grant_team_rune(&mut self, client_num: usize, rune: TeamRune) {
        if let Some(Some(client)) = self.slots.get_mut(client_num) {
            let base_max = client.userinfo.handicap.clamp(1, DEFAULT_HANDICAP);
            let _ = self
                .team_arena
                .grant_rune(client_num, &mut client.ps, rune, base_max);
        }
    }

    /// Grant a Team Arena weapon (`WP_NAILGUN`, `WP_PROX_LAUNCHER`, `WP_CHAINGUN`) and ammo
    /// to `client_num`.
    pub fn grant_team_arena_weapon(&mut self, client_num: usize, weapon: usize, ammo: i32) {
        if let Some(Some(client)) = self.slots.get_mut(client_num)
            && weapon < client.ps.ammo.len()
        {
            client.ps.stats[STAT_WEAPONS] |= 1_i32 << weapon;
            client.ps.ammo[weapon] = client.ps.ammo[weapon].saturating_add(ammo).min(200);
        }
    }

    /// Grant a Team Arena holdable (`HI_KAMIKAZE`, `HI_INVULNERABILITY`) to `client_num`.
    pub fn grant_team_arena_holdable(&mut self, client_num: usize, holdable: TeamArenaHoldable) {
        if let Some(Some(client)) = self.slots.get_mut(client_num) {
            holdable.grant_to_player_state(&mut client.ps);
        }
    }

    const fn is_classic_ctf(&self) -> bool {
        self.config.gametype == GT_CTF
    }

    fn count_team_players(&self, team: Team) -> usize {
        self.slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| c.team == team)
            .count()
    }

    fn assign_initial_team(&self) -> Team {
        if self.gametype.is_team_game() {
            let red = self.count_team_players(Team::Red);
            let blue = self.count_team_players(Team::Blue);
            pick_team(
                red,
                blue,
                self.team_game.red_score,
                self.team_game.blue_score,
            )
        } else {
            Team::Free
        }
    }

    fn occupied_player_origins(&self, ignore_client: Option<usize>) -> Vec<[f32; 3]> {
        self.slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| {
                ignore_client != Some(c.slot)
                    && c.in_world
                    && c.team != Team::Spectator
                    && c.ps.stats[STAT_HEALTH] > 0
            })
            .map(|c| c.ps.origin)
            .collect()
    }

    fn choose_spawn_point(
        &mut self,
        team: Team,
        phase: SpawnPhase,
        avoid_point: Option<[f32; 3]>,
    ) -> SpawnPoint {
        let occupied = self.occupied_player_origins(None);

        if self.gametype.is_ctf() && team.is_playing_team() {
            let (primary, fallback) = match (team, phase) {
                (Team::Blue, SpawnPhase::Initial) => (
                    &self.ctf_entities.blue_players,
                    &self.ctf_entities.blue_spawns,
                ),
                (Team::Blue, SpawnPhase::Respawn) => (
                    &self.ctf_entities.blue_spawns,
                    &self.ctf_entities.blue_players,
                ),
                (Team::Red, SpawnPhase::Respawn) => (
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

        let active_players = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| c.in_world)
            .count();

        let chosen = match (phase, avoid_point) {
            (SpawnPhase::Initial, _) if active_players == 0 => {
                select_initial_spawn_point(&self.dm_spawns, &occupied, &mut self.prng_seed)
            }
            (SpawnPhase::Respawn, Some(avoid)) => {
                select_spawn_point(&self.dm_spawns, avoid, &occupied, &mut self.prng_seed)
            }
            _ => {
                select_random_furthest_spawn_point(&self.dm_spawns, &occupied, &mut self.prng_seed)
            }
        };

        if let Some(spot) = chosen {
            return spot;
        }

        if let Some(pad) = self
            .ctf_entities
            .red_players
            .first()
            .or_else(|| self.ctf_entities.blue_players.first())
            .or_else(|| self.ctf_entities.red_spawns.first())
            .or_else(|| self.ctf_entities.blue_spawns.first())
        {
            return SpawnPoint {
                origin: [pad.origin[0], pad.origin[1], pad.origin[2] + 9.0],
                angles: pad.angles,
                spawnflags: 0,
                classname: "info_player_deathmatch".to_owned(),
            };
        }

        SpawnPoint {
            origin: [0.0, 0.0, 32.0],
            angles: [0.0, 0.0, 0.0],
            spawnflags: 0,
            classname: "info_player_deathmatch".to_owned(),
        }
    }

    fn build_spawn_player_state(
        &self,
        slot: usize,
        userinfo: &ClientUserInfo,
        team: Team,
        spawn_point: &SpawnPoint,
        previous: Option<&PlayerState>,
    ) -> PlayerState {
        let slot_i32 = i32::try_from(slot).unwrap_or(0);
        let mut ps = match previous {
            Some(prev) => client_respawn(
                prev,
                slot_i32,
                userinfo,
                team.to_i32(),
                self.gametype.as_i32(),
                spawn_point,
                self.level_time_ms,
            ),
            None => client_spawn(
                slot_i32,
                userinfo,
                team.to_i32(),
                self.gametype.as_i32(),
                spawn_point,
                self.level_time_ms,
            ),
        };

        // Initialize standard 100 HP (or handicap), Gauntlet + Machinegun + 100 ammo.
        let max_health = ps.stats[STAT_MAX_HEALTH].clamp(1, DEFAULT_HANDICAP);
        ps.stats[STAT_MAX_HEALTH] = max_health;
        ps.stats[STAT_HEALTH] = max_health;
        ps.stats[STAT_WEAPONS] = (1_i32 << WP_GAUNTLET) | (1_i32 << WP_MACHINEGUN);
        ps.ammo[WP_GAUNTLET] = -1;
        ps.ammo[WP_MACHINEGUN] = if self.gametype == GameType::Team {
            MACHINEGUN_AMMO_TEAM
        } else {
            MACHINEGUN_AMMO_FFA
        };
        ps.weapon = if team == Team::Spectator {
            i32::try_from(WP_NONE).unwrap_or(0)
        } else {
            i32::try_from(WP_MACHINEGUN).unwrap_or(2)
        };
        // Clear respawn attack latch and all timed pmove flags (`PMF_TIME_KNOCKBACK` must
        // NEVER remain set with `pm_time == 0`, otherwise `PM_DropTimers` never clears it and
        // `PM_Friction` applies zero ground friction, causing indefinite ice-floor sliding!).
        ps.pm_flags &= !(PMF_RESPAWNED | PMF_ALL_TIMES);
        ps.pm_time = 0;
        ps.velocity = [0.0; 3];
        ps.gravity = DEFAULT_GRAVITY_INT;
        ps.speed = DEFAULT_PLAYER_SPEED;
        ps.viewheight = DEFAULT_VIEWHEIGHT_INT;
        // Preserve the client's active command_time across mid-match respawns when within the
        // server's recent clock window so post-respawn usercmds are not dropped for 50ms.
        ps.command_time = match previous {
            Some(prev)
                if prev.command_time > self.level_time_ms.saturating_sub(200)
                    && prev.command_time <= self.level_time_ms =>
            {
                prev.command_time
            }
            _ => self.level_time_ms,
        };

        // Drop cleanly onto a floor immediately below the `+9` spawn clearance offset
        // (matching `ClientSpawn` in `g_client.c`) so players start grounded when spawned over
        // solid geometry while preserving mid-air spawns (e.g. jump pads / high drop-ins).
        if team != Team::Spectator {
            let floor_probe = [ps.origin[0], ps.origin[1], ps.origin[2] - 16.0];
            let tr = box_trace(
                &self.clip_map,
                ps.origin,
                floor_probe,
                PLAYER_MINS,
                PLAYER_MAXS,
                0,
                MASK_PLAYERSOLID,
                false,
            );
            if tr.fraction < 1.0 && !tr.startsolid && !tr.allsolid && tr.plane.normal[2] >= 0.7 {
                ps.origin = tr.endpos;
                ps.ground_entity_num = ENTITYNUM_WORLD;
            }
        }
        ps
    }

    fn build_player_cs(&self, slot: usize) -> Option<String> {
        let client = self.slots.get(slot)?.as_ref()?;
        Some(build_player_configstring(
            &client.userinfo,
            client.team.to_i32(),
            client.frags.max(0),
            client.deaths.max(0),
        ))
    }

    fn build_client_summaries(&self) -> Vec<ClientSummary> {
        self.slots
            .iter()
            .filter_map(Option::as_ref)
            .map(|c| ClientSummary {
                client_num: c.slot,
                name: c.userinfo.name.clone(),
                team: c.team,
                is_connected: true,
                is_spectator: c.team == Team::Spectator,
            })
            .collect()
    }

    fn build_player_colliders(&self, scope: ColliderScope) -> Vec<PlayerCollider> {
        let mut colliders = Vec::new();
        for client in self.slots.iter().flatten() {
            if !client.in_world || client.team == Team::Spectator {
                continue;
            }
            let is_living = client.ps.stats[STAT_HEALTH] > 0 && client.ps.pm_type == PM_NORMAL;
            let is_intact_corpse =
                client.ps.stats[STAT_HEALTH] <= 0 && client.corpse == CorpseState::Intact;
            let local_maxs = if is_living {
                PLAYER_MAXS
            } else if scope == ColliderScope::LivingAndIntactCorpses && is_intact_corpse {
                [PLAYER_MAXS[0], PLAYER_MAXS[1], DEAD_HEIGHT]
            } else {
                continue;
            };
            let mins = vector_add(&client.ps.origin, &PLAYER_MINS);
            let maxs = vector_add(&client.ps.origin, &local_maxs);
            let center = [
                f32::midpoint(mins[0], maxs[0]),
                f32::midpoint(mins[1], maxs[1]),
                f32::midpoint(mins[2], maxs[2]),
            ];
            colliders.push(PlayerCollider {
                entity_num: i32::try_from(client.slot).unwrap_or(0),
                mins,
                maxs,
                center,
            });
        }
        colliders
    }

    fn check_gauntlet_target_in_range(&self, slot: usize, colliders: &[PlayerCollider]) -> bool {
        let Some(client) = self.slots.get(slot).and_then(Option::as_ref) else {
            return false;
        };
        if client.ps.weapon != i32::try_from(WP_GAUNTLET).unwrap_or(1)
            || client.ps.stats[STAT_HEALTH] <= 0
        {
            return false;
        }
        let (forward, right, up) = angle_vectors(&client.ps.viewangles);
        let muzzle = calc_muzzle_point(client.ps.origin, client.ps.viewheight, forward, right, up);
        let end = vector_ma(&muzzle, GAUNTLET_DISTANCE, &forward);
        let mut host =
            NativeCollisionHost::new(&self.clip_map, colliders, TraceBehavior::WeaponTrace);
        let slot_i32 = i32::try_from(slot).unwrap_or(0);
        let (tr, hit_ent) = host.trace(muzzle, end, [0.0; 3], [0.0; 3], slot_i32, MASK_SHOT);
        tr.fraction < 1.0 && hit_ent >= 0 && hit_ent != ENTITYNUM_WORLD && hit_ent != ENTITYNUM_NONE
    }

    fn update_dead_respawn_input(client: &mut NativeClient, cmd_buttons: i32, level_time_ms: i32) {
        if client.ps.pm_type != PM_DEAD {
            return;
        }
        let Some(ready_at) = client.respawn_at_ms else {
            return;
        };
        let pressed = (cmd_buttons & (BUTTON_ATTACK | BUTTON_USE_HOLDABLE)) != 0;
        if !pressed {
            if client.respawn_input == RespawnInputState::HeldAtDeath {
                client.respawn_input = RespawnInputState::WaitingForPress;
            }
        } else if client.respawn_input == RespawnInputState::WaitingForPress
            && level_time_ms >= ready_at
        {
            client.respawn_input = RespawnInputState::Requested;
        }
    }

    fn normalize_client_cmd_time(&self, raw_server_time: i32, prev_cmd_time: i32) -> Option<i32> {
        // Authentic `ClientThink_real` (`code/game/g_active.c:771-803`): clamp serverTime to
        // `[-1000, +200]` around `level.time`, ignore stale/duplicate commands, and apply
        // `pmove_fixed` / `pmove_msec` quantization.
        let clamped = raw_server_time.clamp(
            self.level_time_ms.saturating_sub(1_000),
            self.level_time_ms.saturating_add(200),
        );
        if clamped.wrapping_sub(prev_cmd_time) < 1 {
            return None;
        }
        if self.pmove_fixed != 0 {
            let pmove_msec = self.pmove_msec.clamp(8, 33);
            Some(
                clamped
                    .saturating_add(pmove_msec - 1)
                    .div_euclid(pmove_msec)
                    .saturating_mul(pmove_msec),
            )
        } else {
            Some(clamped)
        }
    }

    fn refresh_client_physics_and_runes(
        team_arena: &TeamArenaState,
        level_time_ms: i32,
        slot: usize,
        client: &mut NativeClient,
    ) {
        client.ps.gravity = DEFAULT_GRAVITY_INT;
        let haste = if client.ps.powerups[PW_HASTE] > level_time_ms {
            HasteState::Active
        } else {
            HasteState::Inactive
        };
        client.ps.speed = team_arena.effective_speed(slot, DEFAULT_PLAYER_SPEED, haste);
        team_arena.sync_rune_powerup(slot, &mut client.ps);
        client.ps.powerups[PW_INVULNERABILITY] = team_arena
            .active_invuln_shield(slot, level_time_ms)
            .map_or(0, |s| s.expires_at_ms);
    }

    fn execute_client_think_inner(
        &mut self,
        slot: usize,
        mut cmd: UserCmd,
        effects: &mut NativeGameSideEffects,
    ) {
        let Some((in_world, is_spectator, cheat_flags, current_weapon, prev_cmd_time)) =
            self.slots.get(slot).and_then(Option::as_ref).map(|c| {
                (
                    c.in_world,
                    c.team == Team::Spectator,
                    c.cheat_flags,
                    c.ps.weapon,
                    c.ps.command_time,
                )
            })
        else {
            return;
        };
        if !in_world {
            return;
        }
        if self.ended.is_some() {
            if let Some(Some(client)) = self.slots.get_mut(slot) {
                client.ps.pm_type = PM_INTERMISSION;
                client.ps.command_time = cmd.server_time.max(self.level_time_ms);
            }
            return;
        }

        if cmd.weapon == 0 && current_weapon > 0 {
            cmd.weapon = u8::try_from(current_weapon).unwrap_or(0);
        }

        let Some(next_server_time) = self.normalize_client_cmd_time(cmd.server_time, prev_cmd_time)
        else {
            return;
        };
        cmd.server_time = next_server_time;
        let pmove_fixed = self.pmove_fixed;
        let pmove_msec = self.pmove_msec.clamp(8, 33);

        let colliders = self.build_player_colliders(ColliderScope::LivingOnly);
        let gauntlet_hit = self.check_gauntlet_target_in_range(slot, &colliders);

        let (old_event_seq, ps_after, watertype, waterlevel) = {
            let Some(Some(client)) = self.slots.get_mut(slot) else {
                return;
            };
            if !is_spectator {
                apply_noclip_to_player_state(&cheat_flags, &mut client.ps);
            }
            // Refresh authoritative physics constants every think (`ClientThink_real`).
            Self::refresh_client_physics_and_runes(
                &self.team_arena,
                self.level_time_ms,
                slot,
                client,
            );
            let old_seq = client.ps.event_sequence;
            let tracemask = if client.ps.pm_type == PM_DEAD {
                MASK_DEADSOLID
            } else {
                MASK_PLAYERSOLID
            };
            let mut pm = Pmove {
                ps: client.ps,
                cmd,
                tracemask,
                gauntlet_hit,
                pmove_fixed,
                pmove_msec,
                ..Pmove::default()
            };
            let mut host =
                NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::MovementSweep);
            pmove(&mut pm, &mut host);
            client.ps = pm.ps;
            client.last_cmd = cmd;
            Self::update_dead_respawn_input(client, cmd.buttons, self.level_time_ms);
            (old_seq, client.ps, pm.watertype, pm.waterlevel)
        };

        if self
            .slots
            .get(slot)
            .and_then(Option::as_ref)
            .is_some_and(|c| c.respawn_input == RespawnInputState::Requested)
        {
            self.respawn_ready_players(effects);
            return;
        }

        // Process newly generated pmove events (`ClientEvents`) and water hazards.
        let fired_weapons = self.process_pmove_events_and_hazards(
            slot,
            old_event_seq,
            &ps_after,
            watertype,
            waterlevel,
            effects,
        );

        // Evaluate triggers, item pickups, CTF flags, and Team Arena objectives for this player.
        self.process_triggers_for_slot(slot, effects);
        self.process_item_pickups_for_slot(slot);
        self.process_ctf_flags_for_slot(slot, effects);
        self.process_team_arena_for_slot(slot, effects);

        // Execute weapon fire emitted by `bg_pmove`.
        for weapon in fired_weapons {
            self.execute_weapon_fire(slot, weapon, effects);
        }
    }

    fn process_pmove_events_and_hazards(
        &mut self,
        slot: usize,
        old_event_seq: i32,
        ps_after: &PlayerState,
        watertype: i32,
        waterlevel: i32,
        effects: &mut NativeGameSideEffects,
    ) -> Vec<usize> {
        let mut fired_weapons = Vec::new();
        let mut fall_damage = 0_i32;
        let event_count = ps_after.event_sequence.wrapping_sub(old_event_seq);
        let clamped_count = event_count.clamp(0, MAX_PS_EVENTS);
        let event_mask = MAX_PS_EVENTS - 1;
        for offset in 0..clamped_count {
            let seq = old_event_seq.wrapping_add(offset);
            let idx = usize::try_from(seq & event_mask).unwrap_or(0);
            let event = ps_after.events[idx];
            if event == EV_FIRE_WEAPON {
                let weapon = usize::try_from(ps_after.weapon).unwrap_or(WP_NONE);
                if weapon != WP_NONE {
                    fired_weapons.push(weapon);
                }
            } else if event == EV_FALL_FAR {
                fall_damage = fall_damage.max(FALL_FAR_DAMAGE);
            } else if event == EV_FALL_MEDIUM {
                fall_damage = fall_damage.max(FALL_MEDIUM_DAMAGE);
            } else if event == EV_USE_ITEM0 + i32::try_from(HI_MEDKIT).unwrap_or(2)
                && let Some(Some(client)) = self.slots.get_mut(slot)
            {
                let cap = client.ps.stats[STAT_MAX_HEALTH].saturating_add(25);
                client.ps.stats[STAT_HEALTH] = cap;
            } else if event == EV_USE_ITEM0 + i32::try_from(HI_KAMIKAZE).unwrap_or(3) {
                self.activate_kamikaze_for_slot(slot, effects);
            } else if event == EV_USE_ITEM0 + i32::try_from(HI_INVULNERABILITY).unwrap_or(5)
                && let Some(Some(client)) = self.slots.get_mut(slot)
            {
                let _ = self.team_arena.activate_invulnerability(
                    slot,
                    &mut client.ps,
                    self.level_time_ms,
                );
            }
        }

        if fall_damage > 0 {
            self.apply_damage(
                DamageRequest {
                    attacker: None,
                    victim: slot,
                    damage: fall_damage,
                    knockback: 0,
                    dir: [0.0, 0.0, 1.0],
                    dflags: DAMAGE_NO_ARMOR | DAMAGE_NO_KNOCKBACK,
                    weapon: WP_NONE,
                    mod_override: Some(MOD_FALLING),
                },
                effects,
            );
        }

        if waterlevel > 0 && (watertype & (CONTENTS_LAVA | CONTENTS_SLIME)) != 0 {
            let should_hurt = self
                .slots
                .get(slot)
                .and_then(Option::as_ref)
                .is_some_and(|c| {
                    c.ps.stats[STAT_HEALTH] > 0 && self.level_time_ms >= c.next_hazard_damage_ms
                });
            if should_hurt {
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.next_hazard_damage_ms =
                        self.level_time_ms.saturating_add(HAZARD_TICK_MS);
                }
                let (per_level, hazard_mod) = if (watertype & CONTENTS_LAVA) != 0 {
                    (LAVA_DAMAGE_PER_LEVEL, MOD_LAVA)
                } else {
                    (SLIME_DAMAGE_PER_LEVEL, MOD_SLIME)
                };
                self.apply_damage(
                    DamageRequest {
                        attacker: None,
                        victim: slot,
                        damage: per_level.saturating_mul(waterlevel),
                        knockback: 0,
                        dir: [0.0, 0.0, 1.0],
                        dflags: DAMAGE_NO_KNOCKBACK,
                        weapon: WP_NONE,
                        mod_override: Some(hazard_mod),
                    },
                    effects,
                );
            }
        }

        fired_weapons
    }

    fn process_triggers_for_slot(&mut self, slot: usize, effects: &mut NativeGameSideEffects) {
        let Some((origin, health, pm_type, team, cmd_angles)) =
            self.slots.get(slot).and_then(Option::as_ref).map(|c| {
                (
                    c.ps.origin,
                    c.ps.stats[STAT_HEALTH],
                    c.ps.pm_type,
                    c.team,
                    c.last_cmd.angles,
                )
            })
        else {
            return;
        };
        if health <= 0 || pm_type == PM_DEAD {
            return;
        }
        let player_min = vector_add(&origin, &PLAYER_MINS);
        let player_max = vector_add(&origin, &PLAYER_MAXS);

        self.process_jump_pads_for_slot(slot, player_min, player_max);
        self.process_teleporters_for_slot(slot, player_min, player_max, team, cmd_angles);
        self.process_hurt_triggers_for_slot(slot, player_min, player_max, effects);
    }

    fn process_jump_pads_for_slot(
        &mut self,
        slot: usize,
        player_min: [f32; 3],
        player_max: [f32; 3],
    ) {
        let mut touched_jump_pad = false;
        for &ent_idx in &self.jump_pad_indices {
            let Some(trigger) = self.world_entities.get(ent_idx) else {
                continue;
            };
            if !trigger.inuse {
                continue;
            }
            let (tmin, tmax) = entity_abs_bounds(trigger);
            if bounds_intersect(&player_min, &player_max, &tmin, &tmax)
                && let Some(Some(client)) = self.slots.get_mut(slot)
                && let TriggerPushOutcome::Pushed { event_status, .. } =
                    trigger_push_touch(trigger, &mut client.ps)
            {
                touched_jump_pad = true;
                client.ps.ground_entity_num = ENTITYNUM_NONE;
                if event_status == JumpPadEventStatus::Emitted {
                    self.events
                        .push(NativeGameEvent::JumpPadLaunch { client_num: slot });
                }
            }
        }
        // Match `G_TouchTriggers` (`code/game/g_active.c`): clear jump-pad debounce once
        // the player leaves all jump-pad volumes so subsequent uses emit `EV_JUMP_PAD` again.
        if !touched_jump_pad
            && let Some(Some(client)) = self.slots.get_mut(slot)
            && client.ps.jumppad_frame != client.ps.pmove_framecount
        {
            client.ps.jumppad_frame = 0;
            client.ps.jumppad_ent = 0;
        }
    }

    fn process_teleporters_for_slot(
        &mut self,
        slot: usize,
        player_min: [f32; 3],
        player_max: [f32; 3],
        team: Team,
        cmd_angles: [i32; 3],
    ) {
        for &ent_idx in &self.teleporter_indices {
            let Some(trigger) = self.world_entities.get(ent_idx) else {
                continue;
            };
            if !trigger.inuse {
                continue;
            }
            let (tmin, tmax) = entity_abs_bounds(trigger);
            if bounds_intersect(&player_min, &player_max, &tmin, &tmax) {
                let mut prng = self.prng_seed;
                let teleport_outcome = if let Some(Some(client)) = self.slots.get_mut(slot) {
                    let outcome = trigger_teleport_touch(
                        trigger,
                        &self.world_entities,
                        &mut client.ps,
                        cmd_angles,
                        team.to_i32(),
                        &mut prng,
                    );
                    if outcome.is_some() {
                        client.ps.ground_entity_num = ENTITYNUM_NONE;
                    }
                    outcome
                } else {
                    None
                };
                self.prng_seed = prng;
                if let Some(outcome) = teleport_outcome {
                    self.emit_teleport_temp_events(slot, outcome);
                    self.events
                        .push(NativeGameEvent::Teleported { client_num: slot });
                    break;
                }
            }
        }
    }

    fn process_hurt_triggers_for_slot(
        &mut self,
        slot: usize,
        player_min: [f32; 3],
        player_max: [f32; 3],
        effects: &mut NativeGameSideEffects,
    ) {
        let mut hurt_requests = Vec::new();
        for (ent_idx, hurt_state) in &mut self.hurt_triggers {
            let Some(trigger) = self.world_entities.get(*ent_idx) else {
                continue;
            };
            if !trigger.inuse {
                continue;
            }
            let (tmin, tmax) = entity_abs_bounds(trigger);
            if bounds_intersect(&player_min, &player_max, &tmin, &tmax) {
                let dummy_target = GEntity {
                    inuse: true,
                    takedamage: true,
                    ..GEntity::default()
                };
                if let Some(outcome) =
                    trigger_hurt_touch(trigger, hurt_state, &dummy_target, self.level_time_ms)
                {
                    hurt_requests.push(DamageRequest {
                        attacker: None,
                        victim: slot,
                        damage: outcome.damage,
                        knockback: 0,
                        dir: [0.0, 0.0, 1.0],
                        dflags: outcome.dflags | DAMAGE_NO_KNOCKBACK,
                        weapon: WP_NONE,
                        mod_override: Some(MOD_TRIGGER_HURT),
                    });
                }
            }
        }
        for req in hurt_requests {
            self.apply_damage(req, effects);
        }
    }

    fn append_trigger_snapshot_entities(
        &self,
        out: &mut Vec<NativeWorldEntity>,
        max_ents: usize,
        next_ent_num: &mut usize,
    ) {
        // Export active brush triggers (`ET_PUSH_TRIGGER` and non-spectator
        // `ET_TELEPORT_TRIGGER`) matching `SP_trigger_push` / `SP_trigger_teleport`
        // so clients can run `CG_TouchTriggerPrediction` against `SOLID_BMODEL` submodels.
        for &idx in self
            .jump_pad_indices
            .iter()
            .chain(self.teleporter_indices.iter())
        {
            let Some(trigger) = self.world_entities.get(idx) else {
                continue;
            };
            if !trigger.inuse || trigger.s.modelindex <= 0 {
                continue;
            }
            if trigger.s.e_type == ET_TELEPORT_TRIGGER
                && (trigger.spawnflags & TRIGGER_TELEPORT_SPECTATOR) != 0
            {
                continue;
            }
            let Ok(ent_num) = usize::try_from(trigger.s.number) else {
                continue;
            };
            if ent_num >= max_ents {
                continue;
            }
            *next_ent_num = (*next_ent_num).max(ent_num.saturating_add(1));
            let mut state = trigger.s;
            state.number = i32::try_from(ent_num).unwrap_or(0);
            state.solid = SOLID_BMODEL;
            state.origin = trigger.current_origin;
            state.pos.tr_base = trigger.current_origin;
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: trigger.mins,
                maxs: trigger.maxs,
                contents: CONTENTS_TRIGGER,
                sv_flags: 0,
            });
        }
    }

    fn process_item_pickups_for_slot(&mut self, slot: usize) {
        let Some((in_world, team, health, pm_type)) = self
            .slots
            .get(slot)
            .and_then(Option::as_ref)
            .map(|c| (c.in_world, c.team, c.ps.stats[STAT_HEALTH], c.ps.pm_type))
        else {
            return;
        };
        if !in_world || team == Team::Spectator || health <= 0 || pm_type != PM_NORMAL {
            return;
        }

        let mut pending_global_pickups: Vec<([f32; 3], GlobalPickupBroadcast)> = Vec::new();
        for item in &mut self.items {
            if !item.inuse || (item.s.e_flags & EF_NODRAW) != 0 {
                continue;
            }
            let touches = self
                .slots
                .get(slot)
                .and_then(Option::as_ref)
                .is_some_and(|c| bg_player_touches_item(&c.ps, &item.s, self.level_time_ms));
            if !touches {
                continue;
            }

            if item_for_entity(item).is_some_and(|(_, def)| def.gi_type == IT_ARMOR)
                && let Some(client) = self.slots.get(slot).and_then(Option::as_ref)
            {
                let base_max = client.userinfo.handicap.clamp(1, DEFAULT_HANDICAP);
                if !self
                    .team_arena
                    .can_pickup_armor(slot, client.ps.stats[STAT_ARMOR], base_max)
                {
                    continue;
                }
            }

            let item_origin = item.s.origin;
            let mut prng = self.prng_seed;
            let picked = if let Some(Some(client)) = self.slots.get_mut(slot) {
                touch_item(
                    item,
                    &mut client.ps,
                    self.level_time_ms,
                    &self.item_rules,
                    PickupPredictMode::Predictable,
                    &mut prng,
                )
            } else {
                None
            };
            self.prng_seed = prng;

            if let Some(outcome) = picked {
                self.total_pickups = self.total_pickups.saturating_add(1);
                self.events.push(NativeGameEvent::ItemPickup {
                    client_num: slot,
                    classname: outcome.classname.to_owned(),
                });
                if outcome.global_broadcast != GlobalPickupBroadcast::None {
                    pending_global_pickups.push((item_origin, outcome.global_broadcast));
                }
            }
        }

        let picker_i32 = i32::try_from(slot).unwrap_or(0);
        for (origin, global_broadcast) in pending_global_pickups {
            match global_broadcast {
                GlobalPickupBroadcast::None => {}
                GlobalPickupBroadcast::AllClients {
                    event, event_parm, ..
                } => {
                    self.emit_temp_event_with_flags(origin, event, SVF_BROADCAST, |state| {
                        state.event_parm = event_parm;
                        state.client_num = picker_i32;
                    });
                }
                GlobalPickupBroadcast::SingleClient {
                    event,
                    event_parm,
                    client_num,
                    ..
                } => {
                    self.emit_temp_event_with_flags(origin, event, 0, |state| {
                        state.event_parm = event_parm;
                        state.client_num = client_num;
                    });
                }
            }
        }
    }

    fn process_ctf_flags_for_slot(&mut self, slot: usize, effects: &mut NativeGameSideEffects) {
        if !self.is_classic_ctf() || self.ctf_flags != CtfFlagsPresence::Present {
            return;
        }

        let Some((origin, team, health, carrying_flag)) =
            self.slots.get(slot).and_then(Option::as_ref).map(|c| {
                (
                    c.ps.origin,
                    c.team,
                    c.ps.stats[STAT_HEALTH],
                    c.carrying_flag,
                )
            })
        else {
            return;
        };
        if health <= 0 || !team.is_playing_team() {
            return;
        }

        let pmin = vector_add(&origin, &PLAYER_MINS);
        let pmax = vector_add(&origin, &PLAYER_MAXS);

        for flag_team in [Team::Red, Team::Blue] {
            let status = self
                .team_game
                .flag_status(flag_team)
                .unwrap_or(FlagStatus::AtBase);
            if status == FlagStatus::Taken {
                continue;
            }
            let Some(flag_origin) = self.team_game.flag_origin(flag_team) else {
                continue;
            };
            let fmin = [
                flag_origin[0] - FLAG_TOUCH_HALF_EXTENT_XY,
                flag_origin[1] - FLAG_TOUCH_HALF_EXTENT_XY,
                flag_origin[2] - FLAG_TOUCH_HALF_EXTENT_Z,
            ];
            let fmax = [
                flag_origin[0] + FLAG_TOUCH_HALF_EXTENT_XY,
                flag_origin[1] + FLAG_TOUCH_HALF_EXTENT_XY,
                flag_origin[2] + FLAG_TOUCH_HALF_EXTENT_Z,
            ];
            if !bounds_intersect(&pmin, &pmax, &fmin, &fmax) {
                continue;
            }

            let carry_state = if carrying_flag == Some(team.other_team()) {
                FlagCarryState::CarryingEnemyFlag
            } else {
                FlagCarryState::NotCarrying
            };

            let outcome = touch_flag(
                &mut self.team_game,
                team,
                flag_team,
                carry_state,
                self.level_time_ms,
            );
            self.apply_ctf_flag_outcome(slot, team, flag_team, outcome, effects);
        }
    }

    fn apply_ctf_flag_outcome(
        &mut self,
        slot: usize,
        team: Team,
        flag_team: Team,
        outcome: CtfTouchOutcome,
        effects: &mut NativeGameSideEffects,
    ) {
        match outcome {
            CtfTouchOutcome::PickedUp { bonus } => {
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.carrying_flag = Some(flag_team);
                    if let Some(pw) = flag_team.flag_powerup() {
                        client.ps.powerups[pw] = i32::MAX;
                    }
                    client.frags = client.frags.saturating_add(bonus);
                    client.ps.persistant[PERS_SCORE] = client.frags;
                }
                effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
                self.events.push(NativeGameEvent::FlagEvent {
                    client_num: slot,
                    team: flag_team,
                    action: NativeFlagAction::PickedUp,
                });
            }
            CtfTouchOutcome::Returned { bonus } => {
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.frags = client.frags.saturating_add(bonus);
                    client.ps.persistant[PERS_SCORE] = client.frags;
                    client.team_state.last_returned_flag = Some(self.level_time_ms);
                }
                effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
                self.events.push(NativeGameEvent::FlagEvent {
                    client_num: slot,
                    team: flag_team,
                    action: NativeFlagAction::Returned,
                });
            }
            CtfTouchOutcome::Captured { scorer_bonus, .. } => {
                let enemy_team = team.other_team();
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.carrying_flag = None;
                    if let Some(pw) = enemy_team.flag_powerup() {
                        client.ps.powerups[pw] = 0;
                    }
                    client.frags = client.frags.saturating_add(scorer_bonus);
                    client.ps.persistant[PERS_SCORE] = client.frags;
                    client.ps.persistant[PERS_CAPTURES] =
                        client.ps.persistant[PERS_CAPTURES].saturating_add(1);
                }
                effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
                self.events.push(NativeGameEvent::FlagEvent {
                    client_num: slot,
                    team: enemy_team,
                    action: NativeFlagAction::Captured,
                });
            }
            CtfTouchOutcome::NoAction => {}
        }
    }

    fn execute_weapon_fire(
        &mut self,
        attacker: usize,
        weapon: usize,
        effects: &mut NativeGameSideEffects,
    ) {
        let Some((origin, viewheight, viewangles, quad_active)) =
            self.slots.get(attacker).and_then(Option::as_ref).map(|c| {
                (
                    c.ps.origin,
                    c.ps.viewheight,
                    c.ps.viewangles,
                    c.ps.powerups[PW_QUAD] > self.level_time_ms,
                )
            })
        else {
            return;
        };

        self.total_shots = self.total_shots.saturating_add(1);
        if let Some(Some(shooter)) = self.slots.get_mut(attacker) {
            shooter.accuracy_shots = shooter.accuracy_shots.saturating_add(1);
        }
        self.events.push(NativeGameEvent::WeaponFired {
            client_num: attacker,
            weapon,
        });

        let (forward, right, up) = angle_vectors(&viewangles);
        let muzzle = calc_muzzle_point(origin, viewheight, forward, right, up);
        let quad = if quad_active {
            QuadState::Active
        } else {
            QuadState::Inactive
        };
        let quad_mult = self.team_arena.effective_damage_multiplier(attacker, quad);
        let ctx = ShotContext {
            attacker,
            attacker_i32: i32::try_from(attacker).unwrap_or(0),
            muzzle,
            forward,
            right,
            up,
            quad_mult,
        };

        match weapon {
            WP_GAUNTLET => self.fire_gauntlet_attack(ctx, effects),
            WP_MACHINEGUN => self.fire_machinegun_attack(ctx, effects),
            WP_SHOTGUN => self.fire_shotgun_attack(ctx, effects),
            WP_LIGHTNING => self.fire_lightning_attack(ctx, effects),
            WP_RAILGUN => self.fire_railgun_attack(ctx, effects),
            WP_GRENADE_LAUNCHER => self.spawn_projectile(ctx, MissileSpec::GRENADE),
            WP_ROCKET_LAUNCHER => self.spawn_projectile(ctx, MissileSpec::ROCKET),
            WP_PLASMAGUN => self.spawn_projectile(ctx, MissileSpec::PLASMA),
            WP_BFG => self.spawn_projectile(ctx, MissileSpec::BFG),
            WP_NAILGUN => self.fire_nailgun_attack(ctx, quad),
            WP_PROX_LAUNCHER => self.fire_prox_launcher_attack(ctx),
            WP_CHAINGUN => self.fire_chaingun_attack(ctx, quad, effects),
            _ => {}
        }
    }

    fn fire_gauntlet_attack(&mut self, ctx: ShotContext, effects: &mut NativeGameSideEffects) {
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let end = vector_ma(&ctx.muzzle, GAUNTLET_DISTANCE, &ctx.forward);
        let mut host =
            NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
        let (tr, hit_ent) = host.trace(
            ctx.muzzle,
            end,
            [0.0; 3],
            [0.0; 3],
            ctx.attacker_i32,
            MASK_SHOT,
        );
        if tr.fraction < 1.0
            && let Some(victim) = self.valid_victim_slot(hit_ent, ctx.attacker)
        {
            self.apply_damage(
                DamageRequest {
                    attacker: Some(ctx.attacker),
                    victim,
                    damage: GAUNTLET_DAMAGE.saturating_mul(ctx.quad_mult),
                    knockback: GAUNTLET_DAMAGE.saturating_mul(ctx.quad_mult),
                    dir: ctx.forward,
                    dflags: 0,
                    weapon: WP_GAUNTLET,
                    mod_override: None,
                },
                effects,
            );
        }
    }

    fn emit_temp_event(
        &mut self,
        origin: [f32; 3],
        event_id: i32,
        configure: impl FnOnce(&mut EntityState),
    ) {
        self.emit_temp_event_with_flags(origin, event_id, 0, configure);
    }

    fn emit_temp_event_with_flags(
        &mut self,
        origin: [f32; 3],
        event_id: i32,
        sv_flags: i32,
        configure: impl FnOnce(&mut EntityState),
    ) {
        let entity_num = self.next_temp_event_slot;
        self.next_temp_event_slot += 1;
        if self.next_temp_event_slot >= TEMP_EVENT_SLOT_END {
            self.next_temp_event_slot = TEMP_EVENT_SLOT_START;
        }
        self.temp_events.retain(|ev| ev.entity_num != entity_num);

        let mut snapped = origin;
        snap_vector(&mut snapped);
        let mut state = EntityState {
            number: i32::try_from(entity_num).unwrap_or(0),
            e_type: ET_EVENTS + event_id,
            event: event_id,
            origin: snapped,
            ..EntityState::default()
        };
        state.pos.tr_type = TR_STATIONARY;
        state.pos.tr_base = snapped;
        configure(&mut state);

        self.temp_events.push(NativeTempEvent {
            entity_num,
            created_at_ms: self.level_time_ms,
            sv_flags,
            state,
        });
    }

    fn emit_teleport_temp_events(&mut self, slot: usize, outcome: TeleportOutcome) {
        if let TeleportEffects::Standard {
            out_event,
            in_event,
        } = outcome.effects
        {
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            self.emit_temp_event(outcome.source_origin, out_event, |state| {
                state.client_num = slot_i32;
            });
            self.emit_temp_event(outcome.destination_origin, in_event, |state| {
                state.client_num = slot_i32;
            });
        }
    }

    fn append_temp_event_snapshot_entities(
        &self,
        max_ents: usize,
        out: &mut Vec<NativeWorldEntity>,
    ) {
        for temp in &self.temp_events {
            if temp.entity_num >= max_ents {
                continue;
            }
            let mut state = temp.state;
            state.number = i32::try_from(temp.entity_num).unwrap_or(0);
            state.pos.tr_base = state.origin;
            out.push(NativeWorldEntity {
                number: temp.entity_num,
                state,
                mins: [0.0; 3],
                maxs: [0.0; 3],
                contents: 0,
                sv_flags: temp.sv_flags,
            });
        }
    }

    fn expire_temp_events(&mut self) {
        let now_ms = self.level_time_ms;
        self.temp_events
            .retain(|ev| now_ms.saturating_sub(ev.created_at_ms) < EVENT_VALID_MSEC);
    }

    fn fire_machinegun_attack(&mut self, ctx: ShotContext, effects: &mut NativeGameSideEffects) {
        let r = q_crandom(&mut self.prng_seed);
        let u = q_crandom(&mut self.prng_seed);
        let end = machinegun_spread_end(
            ctx.muzzle,
            ctx.forward,
            ctx.right,
            ctx.up,
            MACHINEGUN_SPREAD,
            r,
            u,
        );
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let mut host =
            NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
        let (tr, hit_ent) = host.trace(
            ctx.muzzle,
            end,
            [0.0; 3],
            [0.0; 3],
            ctx.attacker_i32,
            MASK_SHOT,
        );
        if (tr.surface_flags & SURF_NOIMPACT) != 0 {
            return;
        }
        if tr.fraction < 1.0 {
            let mut endpos = tr.endpos;
            snap_vector_towards(&mut endpos, ctx.muzzle);
            if let Some(victim) = self.valid_victim_slot(hit_ent, ctx.attacker) {
                let victim_i32 = i32::try_from(victim).unwrap_or(0);
                self.emit_temp_event(endpos, EV_BULLET_HIT_FLESH, |state| {
                    state.event_parm = victim_i32;
                    state.other_entity_num = ctx.attacker_i32;
                    state.origin2 = ctx.muzzle;
                });

                let base_dmg = if self.gametype == GameType::Team {
                    MACHINEGUN_TEAM_DAMAGE
                } else {
                    MACHINEGUN_DAMAGE
                };
                let dmg = base_dmg.saturating_mul(ctx.quad_mult);
                self.apply_damage(
                    DamageRequest {
                        attacker: Some(ctx.attacker),
                        victim,
                        damage: dmg,
                        knockback: dmg,
                        dir: ctx.forward,
                        dflags: 0,
                        weapon: WP_MACHINEGUN,
                        mod_override: None,
                    },
                    effects,
                );
            } else {
                let normal_byte = dir_to_byte(Some(&tr.plane.normal));
                self.emit_temp_event(endpos, EV_BULLET_HIT_WALL, |state| {
                    state.event_parm = normal_byte;
                    state.other_entity_num = ctx.attacker_i32;
                    state.origin2 = ctx.muzzle;
                });
                let base_dmg = if self.gametype == GameType::Team {
                    MACHINEGUN_TEAM_DAMAGE
                } else {
                    MACHINEGUN_DAMAGE
                };
                self.try_damage_overload_obelisk_ray(
                    ctx.attacker,
                    ctx.muzzle,
                    endpos,
                    base_dmg.saturating_mul(ctx.quad_mult),
                    effects,
                );
            }
        }
    }

    fn fire_shotgun_attack(&mut self, ctx: ShotContext, effects: &mut NativeGameSideEffects) {
        let seed = q_rand(&mut self.prng_seed) & 0xff;
        let mut origin2 = vector_scale(&ctx.forward, 4096.0);
        snap_vector(&mut origin2);
        let mut muzzle = ctx.muzzle;
        snap_vector(&mut muzzle);
        self.emit_temp_event(muzzle, EV_SHOTGUN, |state| {
            state.origin2 = origin2;
            state.event_parm = seed;
            state.other_entity_num = ctx.attacker_i32;
        });

        let endpoints = shotgun_pattern(muzzle, origin2, seed);
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let mut hits = Vec::new();
        {
            let mut host =
                NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
            for end in endpoints {
                let (tr, hit_ent) =
                    host.trace(muzzle, end, [0.0; 3], [0.0; 3], ctx.attacker_i32, MASK_SHOT);
                if tr.fraction < 1.0 {
                    hits.push(hit_ent);
                }
            }
        }

        let dmg = DEFAULT_SHOTGUN_DAMAGE.saturating_mul(ctx.quad_mult);
        for hit_ent in hits {
            if let Some(victim) = self.valid_victim_slot(hit_ent, ctx.attacker) {
                self.apply_damage(
                    DamageRequest {
                        attacker: Some(ctx.attacker),
                        victim,
                        damage: dmg,
                        knockback: dmg,
                        dir: ctx.forward,
                        dflags: 0,
                        weapon: WP_SHOTGUN,
                        mod_override: None,
                    },
                    effects,
                );
            }
        }
    }

    fn fire_lightning_attack(&mut self, ctx: ShotContext, effects: &mut NativeGameSideEffects) {
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let hit_ent = {
            let mut host =
                NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
            let lt = lightning_trace_endpoint(&mut host, ctx.muzzle, ctx.forward, ctx.attacker_i32);
            (lt.trace.fraction < 1.0).then_some(lt.entity_num)
        };
        if let Some(ent_num) = hit_ent
            && let Some(victim) = self.valid_victim_slot(ent_num, ctx.attacker)
        {
            let dmg = LIGHTNING_DAMAGE.saturating_mul(ctx.quad_mult);
            self.apply_damage(
                DamageRequest {
                    attacker: Some(ctx.attacker),
                    victim,
                    damage: dmg,
                    knockback: dmg,
                    dir: ctx.forward,
                    dflags: 0,
                    weapon: WP_LIGHTNING,
                    mod_override: None,
                },
                effects,
            );
        }
    }

    fn fire_railgun_attack(&mut self, ctx: ShotContext, effects: &mut NativeGameSideEffects) {
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let rail = {
            let mut host =
                NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
            railgun_trace_endpoints(
                &mut host,
                ctx.muzzle,
                ctx.forward,
                ctx.right,
                ctx.up,
                ctx.attacker_i32,
            )
        };
        let dmg = RAILGUN_DAMAGE.saturating_mul(ctx.quad_mult);
        for hit_ent in rail.hit_entities {
            if let Some(victim) = self.valid_victim_slot(hit_ent, ctx.attacker) {
                self.apply_damage(
                    DamageRequest {
                        attacker: Some(ctx.attacker),
                        victim,
                        damage: dmg,
                        knockback: dmg,
                        dir: ctx.forward,
                        dflags: 0,
                        weapon: WP_RAILGUN,
                        mod_override: None,
                    },
                    effects,
                );
            }
        }
        let event_parm = if rail.no_impact || rail.final_trace.fraction >= 1.0 {
            255
        } else {
            dir_to_byte(Some(&rail.final_trace.plane.normal))
        };
        let rail_weapon = i32::try_from(WP_RAILGUN).unwrap_or(7);
        self.emit_temp_event(rail.end, EV_RAILTRAIL, |state| {
            state.origin2 = rail.trail_start;
            state.client_num = ctx.attacker_i32;
            state.event_parm = event_parm;
            state.weapon = rail_weapon;
        });
        self.try_damage_overload_obelisk_ray(ctx.attacker, ctx.muzzle, rail.end, dmg, effects);
    }

    fn spawn_projectile(&mut self, ctx: ShotContext, spec: MissileSpec) {
        let ent = match spec.weapon {
            4 => {
                // Authentic `weapon_grenadelauncher_fire` upward arc (`forward[2] += 0.2f`).
                let mut dir = ctx.forward;
                dir[2] += 0.2;
                fire_grenade(ctx.attacker_i32, ctx.muzzle, dir, self.level_time_ms)
            }
            5 => fire_rocket(
                ctx.attacker_i32,
                ctx.muzzle,
                ctx.forward,
                self.level_time_ms,
            ),
            8 => fire_plasma(
                ctx.attacker_i32,
                ctx.muzzle,
                ctx.forward,
                self.level_time_ms,
            ),
            9 => fire_bfg(
                ctx.attacker_i32,
                ctx.muzzle,
                ctx.forward,
                self.level_time_ms,
            ),
            _ => spec.spawn(
                ctx.attacker_i32,
                ctx.muzzle,
                ctx.forward,
                self.level_time_ms,
            ),
        };
        self.missiles.push(ActiveMissile {
            ent,
            owner: ctx.attacker,
            spec,
            quad_mult: ctx.quad_mult,
        });
    }

    fn valid_victim_slot(&self, entity_num: i32, attacker: usize) -> Option<usize> {
        let victim = usize::try_from(entity_num).ok()?;
        if victim == attacker {
            return None;
        }
        let victim_cl = self.slots.get(victim)?.as_ref()?;
        if !victim_cl.in_world
            || victim_cl.team == Team::Spectator
            || (victim_cl.ps.stats[STAT_HEALTH] <= 0 && victim_cl.corpse == CorpseState::Gibbed)
        {
            return None;
        }
        Some(victim)
    }

    fn apply_damage(&mut self, req: DamageRequest, effects: &mut NativeGameSideEffects) {
        let Some((
            victim_health,
            victim_armor,
            victim_team,
            victim_god,
            victim_battlesuit,
            victim_corpse,
        )) = self
            .slots
            .get(req.victim)
            .and_then(Option::as_ref)
            .map(|c| {
                (
                    c.ps.stats[STAT_HEALTH],
                    c.ps.stats[STAT_ARMOR],
                    c.team,
                    c.cheat_flags.is_godmode(),
                    c.ps.powerups[PW_BATTLESUIT] > self.level_time_ms,
                    c.corpse,
                )
            })
        else {
            return;
        };

        if victim_team == Team::Spectator
            || (victim_health <= 0 && victim_corpse == CorpseState::Gibbed)
        {
            return;
        }

        let no_protection = (req.dflags & DAMAGE_NO_PROTECTION) != 0;
        if victim_god && !no_protection {
            return;
        }
        if !no_protection
            && self
                .team_arena
                .filter_incoming_damage(req.victim, req.damage, 0, self.level_time_ms)
                == ShieldDamageOutcome::Blocked
        {
            if let Some(victim_cl) = self.slots.get(req.victim).and_then(Option::as_ref) {
                let normal_byte = dir_to_byte(Some(&req.dir));
                self.emit_temp_event(victim_cl.ps.origin, EV_INVUL_IMPACT, |state| {
                    state.event_parm = normal_byte;
                });
            }
            return;
        }
        if let Some(att_idx) = req.attacker
            && att_idx != req.victim
            && let Some(att) = self.slots.get(att_idx).and_then(Option::as_ref)
            && on_same_team(self.config.gametype, att.team, victim_team)
            && !no_protection
        {
            return;
        }

        let mut eff_damage = req.damage;
        if req.attacker == Some(req.victim) && (req.dflags & DAMAGE_RADIUS) != 0 {
            eff_damage /= 2;
        }
        if victim_battlesuit && !no_protection {
            eff_damage = (eff_damage / 2).max(1);
        }

        let outcome = compute_damage(
            victim_health,
            victim_armor,
            eff_damage,
            req.knockback,
            req.dir,
            req.dflags,
            DEFAULT_PLAYER_MASS,
        );
        let was_alive = victim_health > 0;
        let kill_transition = if was_alive && outcome.killed {
            KillTransition::Killed
        } else {
            KillTransition::Alive
        };

        if was_alive && outcome.health_delta < 0 {
            self.record_attacker_hit(req.attacker, req.victim, victim_team);
        }

        let result = self.apply_victim_damage_outcome(req, outcome, kill_transition);
        if result.should_gib {
            let slot_i32 = i32::try_from(req.victim).unwrap_or(0);
            self.emit_temp_event(result.origin, EV_GIB_PLAYER, |state| {
                state.client_num = slot_i32;
            });
        }

        self.record_ctf_carrier_hurt_and_drop(req, victim_team, result.dropped_flag, effects);
        if kill_transition == KillTransition::Killed {
            self.finalize_player_death(req, victim_team, result, effects);
        }
    }

    fn finalize_player_death(
        &mut self,
        req: DamageRequest,
        victim_team: Team,
        result: VictimDamageResult,
        effects: &mut NativeGameSideEffects,
    ) {
        let mod_id = req.means_of_death();
        self.handle_team_arena_player_killed(req.victim, victim_team, result.origin, effects);
        let victim_carry = if result.dropped_flag.is_some() {
            FlagCarryState::CarryingEnemyFlag
        } else {
            FlagCarryState::NotCarrying
        };
        self.record_kill_or_suicide(req, victim_team, result.origin, victim_carry);
        self.update_ranks_and_exit_rules(effects);

        let victim_i32 = i32::try_from(req.victim).unwrap_or(0);
        let killer_i32 = req
            .attacker
            .and_then(|idx| i32::try_from(idx).ok())
            .unwrap_or(ENTITYNUM_WORLD);
        self.emit_temp_event_with_flags(result.origin, EV_OBITUARY, SVF_BROADCAST, |state| {
            state.event_parm = mod_id;
            state.other_entity_num = victim_i32;
            state.other_entity_num2 = killer_i32;
        });
        self.notify_bot_chat_death(req.attacker, req.victim, mod_id);
    }

    fn record_attacker_hit(&mut self, attacker: Option<usize>, victim: usize, victim_team: Team) {
        if let Some(att_idx) = attacker
            && att_idx != victim
            && let Some(Some(att)) = self.slots.get_mut(att_idx)
        {
            att.accuracy_hits = att.accuracy_hits.saturating_add(1);
            if on_same_team(self.config.gametype, att.team, victim_team) {
                att.ps.persistant[PERS_HITS] = att.ps.persistant[PERS_HITS].wrapping_sub(1);
            } else {
                att.ps.persistant[PERS_HITS] = att.ps.persistant[PERS_HITS].wrapping_add(1);
            }
        }
    }

    fn apply_victim_damage_outcome(
        &mut self,
        req: DamageRequest,
        outcome: ioq3_game::g_combat::DamageOutcome,
        kill_transition: KillTransition,
    ) -> VictimDamageResult {
        let mut dropped_flag = None;
        let mut origin = [0.0_f32; 3];
        let mut should_gib = false;
        if let Some(Some(victim)) = self.slots.get_mut(req.victim) {
            origin = victim.ps.origin;
            victim.ps.stats[STAT_HEALTH] =
                victim.ps.stats[STAT_HEALTH].saturating_add(outcome.health_delta);
            victim.ps.stats[STAT_ARMOR] = victim.ps.stats[STAT_ARMOR]
                .saturating_add(outcome.armor_delta)
                .max(0);
            if vector_length(&outcome.knockback_vel) > 0.0 {
                victim.ps.velocity = vector_add(&victim.ps.velocity, &outcome.knockback_vel);
                let kb_time = (req.knockback.saturating_mul(2))
                    .clamp(MIN_KNOCKBACK_TIME_MS, MAX_KNOCKBACK_TIME_MS);
                if victim.ps.pm_time < kb_time {
                    victim.ps.pm_time = kb_time;
                    victim.ps.pm_flags |= PMF_TIME_KNOCKBACK;
                }
            }
            if kill_transition == KillTransition::Killed {
                victim.ps.pm_type = PM_DEAD;
                victim.ps.e_flags |= EF_DEAD;
                victim.ps.weapon = i32::try_from(WP_NONE).unwrap_or(0);
                victim.deaths = victim.deaths.saturating_add(1);
                victim.ps.persistant[PERS_KILLED] = victim.deaths;
                victim.respawn_at_ms =
                    Some(self.level_time_ms.saturating_add(MIN_RESPAWN_DELAY_MS));
                victim.respawn_input =
                    if (victim.last_cmd.buttons & (BUTTON_ATTACK | BUTTON_USE_HOLDABLE)) != 0 {
                        RespawnInputState::HeldAtDeath
                    } else {
                        RespawnInputState::WaitingForPress
                    };
                if let Some(carried) = victim.carrying_flag.take() {
                    if let Some(pw) = carried.flag_powerup() {
                        victim.ps.powerups[pw] = 0;
                    }
                    dropped_flag = Some((carried, victim.ps.origin));
                }
                victim.ps.powerups = [0; MAX_POWERUPS];
                if victim.ps.stats[STAT_HEALTH] > GIB_HEALTH {
                    let variant = self.next_death_anim.rem_euclid(3);
                    self.next_death_anim = (variant + 1) % 3;
                    let death_anim = variant * 2;
                    let legs_toggle = (victim.ps.legs_anim & ANIM_TOGGLEBIT) ^ ANIM_TOGGLEBIT;
                    let torso_toggle = (victim.ps.torso_anim & ANIM_TOGGLEBIT) ^ ANIM_TOGGLEBIT;
                    victim.ps.legs_anim = legs_toggle | death_anim;
                    victim.ps.torso_anim = torso_toggle | death_anim;
                    let killer_i32 = req
                        .attacker
                        .and_then(|idx| i32::try_from(idx).ok())
                        .unwrap_or(ENTITYNUM_WORLD);
                    bg_add_predictable_event_to_playerstate(
                        EV_DEATH1 + variant,
                        killer_i32,
                        &mut victim.ps,
                    );
                }
            }
            if victim.ps.stats[STAT_HEALTH] <= GIB_HEALTH && victim.corpse == CorpseState::Intact {
                victim.corpse = CorpseState::Gibbed;
                should_gib = true;
            }
        }
        VictimDamageResult {
            origin,
            dropped_flag,
            should_gib,
        }
    }

    fn record_ctf_carrier_hurt_and_drop(
        &mut self,
        req: DamageRequest,
        victim_team: Team,
        dropped_flag_info: Option<(Team, [f32; 3])>,
        effects: &mut NativeGameSideEffects,
    ) {
        if let Some(att_idx) = req.attacker
            && att_idx != req.victim
            && self.is_classic_ctf()
            && self
                .slots
                .get(req.victim)
                .and_then(Option::as_ref)
                .is_some_and(|v| v.carrying_flag.is_some())
            && let Some(Some(att)) = self.slots.get_mut(att_idx)
            && let Some(hurt_ts) = team_check_hurt_carrier(
                att.team,
                victim_team,
                FlagCarryState::CarryingEnemyFlag,
                self.level_time_ms,
            )
        {
            att.team_state.last_hurt_carrier = Some(hurt_ts);
        }

        if let Some((flag_team, drop_origin)) = dropped_flag_info {
            let _ = self
                .team_game
                .drop_flag(flag_team, drop_origin, self.level_time_ms);
            effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
            self.events.push(NativeGameEvent::FlagEvent {
                client_num: req.victim,
                team: flag_team,
                action: NativeFlagAction::Dropped,
            });
        }
    }

    fn record_kill_or_suicide(
        &mut self,
        req: DamageRequest,
        victim_team: Team,
        victim_origin: [f32; 3],
        victim_carry: FlagCarryState,
    ) {
        match req.attacker {
            Some(killer) if killer != req.victim => {
                let mut bonus_points = 1_i32;
                if self.is_classic_ctf() {
                    let (killer_team, killer_origin, killer_carrying) = self
                        .slots
                        .get(killer)
                        .and_then(Option::as_ref)
                        .map_or((Team::Free, [0.0; 3], FlagCarryState::NotCarrying), |c| {
                            let carry = if c.carrying_flag.is_some() {
                                FlagCarryState::CarryingEnemyFlag
                            } else {
                                FlagCarryState::NotCarrying
                            };
                            (c.team, c.ps.origin, carry)
                        });
                    let target_last_hurt_carrier_ms = self
                        .slots
                        .get(req.victim)
                        .and_then(Option::as_ref)
                        .and_then(|c| c.team_state.last_hurt_carrier);
                    let ctx = FragBonusContext {
                        attacker_id: i32::try_from(killer).unwrap_or(0),
                        attacker_team: killer_team,
                        attacker_origin: killer_origin,
                        attacker_carrying_enemy_flag: killer_carrying,
                        target_id: i32::try_from(req.victim).unwrap_or(0),
                        target_team: victim_team,
                        target_origin: victim_origin,
                        target_carrying_enemy_flag: victim_carry,
                        target_last_hurt_carrier_ms,
                        own_flag_origin: self.team_game.flag_origin(killer_team),
                        friendly_carrier_origin: None,
                        now_ms: self.level_time_ms,
                    };
                    let frag_bonus = team_frag_bonuses(&ctx, Some(&self.clip_map));
                    bonus_points = bonus_points.saturating_add(frag_bonus.score_bonus);
                    if frag_bonus.kind == FragBonusKind::FragCarrier {
                        self.team_game
                            .record_carrier_frag(killer_team, self.level_time_ms);
                    }
                }

                if let Some(Some(killer_cl)) = self.slots.get_mut(killer) {
                    killer_cl.frags = killer_cl.frags.saturating_add(bonus_points);
                    killer_cl.ps.persistant[PERS_SCORE] = killer_cl.frags;
                    if self.gametype == GameType::Team {
                        let _ = self.team_game.add_team_score(killer_cl.team, 1);
                    }
                }
                self.total_frags = self.total_frags.saturating_add(1);
                self.events.push(NativeGameEvent::Frag {
                    killer,
                    victim: req.victim,
                    weapon: req.weapon,
                });
            }
            _ => {
                if let Some(Some(victim_cl)) = self.slots.get_mut(req.victim) {
                    victim_cl.frags = victim_cl.frags.saturating_sub(1);
                    victim_cl.ps.persistant[PERS_SCORE] = victim_cl.frags;
                }
                self.events.push(NativeGameEvent::Suicide {
                    victim: req.victim,
                    weapon: req.weapon,
                });
            }
        }
    }

    fn apply_splash_damage(
        &mut self,
        origin: [f32; 3],
        owner: usize,
        spec: MissileSpec,
        quad_mult: i32,
        direct_victim: Option<usize>,
        effects: &mut NativeGameSideEffects,
    ) {
        if spec.splash_damage <= 0 || spec.splash_radius <= 0 {
            return;
        }
        let weapon = usize::try_from(spec.weapon).unwrap_or(WP_NONE);
        let base_damage = i32_to_f32(spec.splash_damage.saturating_mul(quad_mult));
        let radius = i32_to_f32(spec.splash_radius);
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let mut pending = Vec::new();

        for client in self.slots.iter().flatten() {
            if !client.in_world
                || client.team == Team::Spectator
                || (client.ps.stats[STAT_HEALTH] <= 0 && client.corpse == CorpseState::Gibbed)
                || direct_victim == Some(client.slot)
            {
                continue;
            }
            let Some((points, dir)) = radius_damage_points(
                origin,
                client.ps.origin,
                PLAYER_MINS,
                PLAYER_MAXS,
                base_damage,
                radius,
            ) else {
                continue;
            };
            let dmg = f64_to_i32_trunc(f64::from(points));
            if dmg <= 0 {
                continue;
            }

            let absmin = vector_add(&client.ps.origin, &PLAYER_MINS);
            let absmax = vector_add(&client.ps.origin, &PLAYER_MAXS);
            let mut host =
                NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
            let victim_i32 = i32::try_from(client.slot).unwrap_or(0);
            if can_damage(&mut host, victim_i32, absmin, absmax, origin) {
                pending.push(DamageRequest {
                    attacker: Some(owner),
                    victim: client.slot,
                    damage: dmg,
                    knockback: dmg,
                    dir,
                    dflags: DAMAGE_RADIUS,
                    weapon,
                    mod_override: None,
                });
            }
        }

        for req in pending {
            self.apply_damage(req, effects);
        }
    }

    fn step_missiles(&mut self, effects: &mut NativeGameSideEffects) {
        if self.missiles.is_empty() {
            return;
        }
        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let mut surviving = Vec::with_capacity(self.missiles.len());
        let mut bounced_positions = Vec::new();
        let mut impacts = Vec::new();

        let missiles = std::mem::take(&mut self.missiles);
        for mut missile in missiles {
            let owner_i32 = i32::try_from(missile.owner).unwrap_or(-1);
            let mask = missile.spec.clipmask;
            let clip_map = &self.clip_map;
            let outcome = step_missile(&mut missile.ent, self.level_time_ms, |start, end| {
                let mut host =
                    NativeCollisionHost::new(clip_map, &colliders, TraceBehavior::WeaponTrace);
                host.trace(start, end, [0.0; 3], [0.0; 3], owner_i32, mask)
            });

            match outcome {
                MissileStepOutcome::InFlight { .. } => {
                    surviving.push(missile);
                }
                MissileStepOutcome::Bounced { pos, stopped, .. } => {
                    if !stopped {
                        bounced_positions.push(pos);
                    }
                    surviving.push(missile);
                }
                MissileStepOutcome::NoImpact { .. } => {}
                MissileStepOutcome::Impact {
                    pos,
                    normal,
                    entity_num,
                    ..
                } => {
                    let vel = delta(&missile.ent.s.pos, self.level_time_ms);
                    impacts.push(MissileDetonation {
                        missile,
                        pos,
                        normal,
                        hit_entity: Some(entity_num),
                        dir: vel,
                    });
                }
                MissileStepOutcome::Expired { pos } => {
                    impacts.push(MissileDetonation {
                        missile,
                        pos,
                        normal: [0.0, 0.0, 1.0],
                        hit_entity: None,
                        dir: [0.0, 0.0, 1.0],
                    });
                }
            }
        }
        self.missiles = surviving;

        for bounce_pos in bounced_positions {
            self.emit_temp_event(bounce_pos, EV_GRENADE_BOUNCE, |_| {});
        }

        for det in &impacts {
            self.detonate_missile(det, effects);
        }
    }

    fn detonate_missile(&mut self, det: &MissileDetonation, effects: &mut NativeGameSideEffects) {
        let weapon = usize::try_from(det.missile.spec.weapon).unwrap_or(WP_NONE);
        if weapon == WP_PROX_LAUNCHER {
            self.handle_prox_missile_impact(det, effects);
            return;
        }
        let mut direct_victim = None;
        if let Some(ent_num) = det.hit_entity
            && let Some(victim) = self.valid_victim_slot(ent_num, det.missile.owner)
        {
            if let Some(refl) = self.try_reflect_missile_off_invuln(det, victim) {
                self.missiles.push(refl);
                return;
            }
            let dmg = det
                .missile
                .spec
                .damage
                .saturating_mul(det.missile.quad_mult);
            self.apply_damage(
                DamageRequest {
                    attacker: Some(det.missile.owner),
                    victim,
                    damage: dmg,
                    knockback: dmg,
                    dir: det.dir,
                    dflags: 0,
                    weapon,
                    mod_override: None,
                },
                effects,
            );
            direct_victim = Some(victim);
        }

        let normal_byte = dir_to_byte(Some(&det.normal));
        if let Some(victim) = direct_victim {
            let victim_i32 = i32::try_from(victim).unwrap_or(0);
            self.emit_temp_event(det.pos, EV_MISSILE_HIT, |state| {
                state.event_parm = normal_byte;
                state.weapon = det.missile.spec.weapon;
                state.other_entity_num = victim_i32;
            });
        } else {
            self.emit_temp_event(det.pos, EV_MISSILE_MISS, |state| {
                state.event_parm = normal_byte;
                state.weapon = det.missile.spec.weapon;
            });
        }

        let obelisk_dmg = det
            .missile
            .spec
            .damage
            .max(det.missile.spec.splash_damage)
            .saturating_mul(det.missile.quad_mult);
        let obelisk_radius = i32_to_f32(det.missile.spec.splash_radius.max(48));
        self.try_damage_overload_obelisk_radius(
            det.missile.owner,
            det.pos,
            obelisk_radius,
            obelisk_dmg,
            effects,
        );

        self.apply_splash_damage(
            det.pos,
            det.missile.owner,
            det.missile.spec,
            det.missile.quad_mult,
            direct_victim,
            effects,
        );
    }

    /// Update `g_forcerespawn` timeout in seconds (`0` disables automatic respawn for humans).
    pub const fn set_force_respawn_secs(&mut self, secs: i32) {
        self.force_respawn_secs = if secs < 0 { 0 } else { secs };
    }

    /// Update `pmove_fixed` and `pmove_msec` (`8..=33`) on the native game backend.
    pub const fn set_pmove_params(&mut self, pmove_fixed: i32, pmove_msec: i32) {
        self.pmove_fixed = if pmove_fixed != 0 { 1 } else { 0 };
        self.pmove_msec = if pmove_msec < 8 {
            8
        } else if pmove_msec > 33 {
            33
        } else {
            pmove_msec
        };
    }

    fn respawn_ready_players(&mut self, effects: &mut NativeGameSideEffects) {
        let force_respawn_ms = self.force_respawn_secs.saturating_mul(1_000);
        let ready: Vec<(usize, Team, [f32; 3])> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .filter_map(|c| {
                let ready_at = c.respawn_at_ms?;
                if self.level_time_ms < ready_at {
                    return None;
                }
                let should_respawn = match c.client_type {
                    ClientType::Bot => true,
                    ClientType::Human => {
                        c.respawn_input == RespawnInputState::Requested
                            || (force_respawn_ms > 0
                                && self.level_time_ms >= ready_at.saturating_add(force_respawn_ms))
                    }
                };
                should_respawn.then_some((c.slot, c.team, c.ps.origin))
            })
            .collect();

        for (slot, team, death_origin) in ready {
            let spot = self.choose_spawn_point(team, SpawnPhase::Respawn, Some(death_origin));
            let Some((userinfo, prev_ps)) = self
                .slots
                .get(slot)
                .and_then(Option::as_ref)
                .map(|c| (c.userinfo.clone(), c.ps))
            else {
                continue;
            };
            let new_ps =
                self.build_spawn_player_state(slot, &userinfo, team, &spot, Some(&prev_ps));
            if let Some(Some(client)) = self.slots.get_mut(slot) {
                client.ps = new_ps;
                client.time_residual_ms = 0;
                client.last_timer_ms = self.level_time_ms;
                client.respawn_at_ms = None;
                client.respawn_input = RespawnInputState::WaitingForPress;
                client.corpse = CorpseState::Intact;
                client.carrying_flag = None;
                client.prev_origin = spot.origin;
                client.stuck_ticks = 0;
                client.unstuck_until_ms = 0;
                client.nav_goal_node = None;
                client.nav_retarget_at_ms = 0;
            }
            if let Some(cs) = self.build_player_cs(slot) {
                effects.set_cs(CS_PLAYERS + slot, cs);
            }
        }
    }

    fn expire_powerups_and_flags(&mut self, effects: &mut NativeGameSideEffects) {
        for client in self.slots.iter_mut().flatten() {
            for slot in TIMED_POWERUP_SLOTS {
                if let Some(until) = client.ps.powerups.get_mut(slot)
                    && *until > 0
                    && *until <= self.level_time_ms
                {
                    *until = 0;
                }
            }
        }
        if self.is_classic_ctf() && self.ctf_flags == CtfFlagsPresence::Present {
            let returned = self
                .team_game
                .check_dropped_flag_timeouts(self.level_time_ms);
            if !returned.is_empty() {
                effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
            }
        }
    }

    /// Authentic Q3A `ClientTimerActions` (`code/game/g_active.c:403-466`).
    ///
    /// Runs once per accumulated second on each living non-spectator player:
    /// - When `PW_REGEN` is active, ticks health up (`+15` capped at `110%` of
    ///   `max_health` when below `max_health`, or `+5` capped at `200%` of
    ///   `max_health` when at/above `max_health`) and emits `EV_POWERUP_REGEN`.
    /// - Otherwise, decays overstacked health above `STAT_MAX_HEALTH` by `-1`
    ///   per second back down to `STAT_MAX_HEALTH` (`100`).
    /// - Always decays overstacked armor above `STAT_MAX_HEALTH` by `-1` per
    ///   second back down to `STAT_MAX_HEALTH` (`100`).
    fn step_client_timer_actions(&mut self) {
        let now_ms = self.level_time_ms;
        for client in self.slots.iter_mut().flatten() {
            let msec = now_ms.saturating_sub(client.last_timer_ms);
            client.last_timer_ms = now_ms;
            if msec <= 0 {
                continue;
            }
            if !client.in_world
                || client.team == Team::Spectator
                || client.ps.pm_type != PM_NORMAL
                || client.ps.stats[STAT_HEALTH] <= 0
            {
                client.time_residual_ms = 0;
                continue;
            }

            let slot_idx = client.slot;
            let rune = self.team_arena.player_rune(slot_idx);
            let rune_tick = self
                .team_arena
                .step_player_runes(slot_idx, &mut client.ps, msec);
            if rune_tick.emit_regen_event {
                bg_add_predictable_event_to_playerstate(EV_POWERUP_REGEN, 0, &mut client.ps);
            }

            client.time_residual_ms = client.time_residual_ms.saturating_add(msec);
            while client.time_residual_ms >= 1_000 {
                client.time_residual_ms -= 1_000;

                let max_health = client.ps.stats[STAT_MAX_HEALTH].max(1);
                let has_regen = client.ps.powerups.get(PW_REGEN).copied().unwrap_or(0) > now_ms;

                if rune == TeamRune::Guard {
                    // Guard rune handles passive health/armor regen up to 200 without decay.
                    continue;
                }

                if has_regen {
                    let health = client.ps.stats[STAT_HEALTH];
                    if health < max_health {
                        let cap = (max_health.saturating_mul(11)) / 10;
                        client.ps.stats[STAT_HEALTH] = health.saturating_add(15).min(cap);
                        bg_add_predictable_event_to_playerstate(
                            EV_POWERUP_REGEN,
                            0,
                            &mut client.ps,
                        );
                    } else if health < max_health.saturating_mul(2) {
                        let cap = max_health.saturating_mul(2);
                        client.ps.stats[STAT_HEALTH] = health.saturating_add(5).min(cap);
                        bg_add_predictable_event_to_playerstate(
                            EV_POWERUP_REGEN,
                            0,
                            &mut client.ps,
                        );
                    }
                } else if client.ps.stats[STAT_HEALTH] > max_health {
                    client.ps.stats[STAT_HEALTH] -= 1;
                }

                if client.ps.stats[STAT_ARMOR] > max_health {
                    client.ps.stats[STAT_ARMOR] -= 1;
                }
            }
        }
    }

    fn respawn_ready_items(&mut self) {
        for ent in &mut self.items {
            if ent.inuse && ent.nextthink > 0 && self.level_time_ms >= ent.nextthink {
                let _ = respawn_item(ent);
            }
        }
    }

    fn step_movers(&mut self) {
        if self.movers.is_empty() {
            return;
        }
        let alive_bounds: Vec<([f32; 3], [f32; 3])> = self
            .slots
            .iter()
            .flatten()
            .filter(|c| c.in_world && c.team != Team::Spectator && c.ps.stats[STAT_HEALTH] > 0)
            .map(|c| {
                (
                    vector_add(&c.ps.origin, &PLAYER_MINS),
                    vector_add(&c.ps.origin, &PLAYER_MAXS),
                )
            })
            .collect();

        let now_ms = self.level_time_ms;
        for mover in &mut self.movers {
            if !mover.inuse {
                continue;
            }
            let touch_bounds = match mover.classname.as_str() {
                "func_door" if mover.targetname.is_empty() && !mover.takedamage => {
                    let abs_min = vector_add(&mover.origin, &mover.mins);
                    let abs_max = vector_add(&mover.origin, &mover.maxs);
                    Some((
                        [abs_min[0] - 60.0, abs_min[1] - 60.0, abs_min[2] - 8.0],
                        [abs_max[0] + 60.0, abs_max[1] + 60.0, abs_max[2] + 8.0],
                    ))
                }
                "func_plat" if mover.targetname.is_empty() => {
                    let abs_min = vector_add(&mover.current_origin, &mover.mins);
                    let abs_max = vector_add(&mover.current_origin, &mover.maxs);
                    Some((
                        [abs_min[0] - 4.0, abs_min[1] - 4.0, abs_min[2] - 8.0],
                        [abs_max[0] + 4.0, abs_max[1] + 4.0, abs_max[2] + 32.0],
                    ))
                }
                _ => None,
            };

            if let Some((trig_min, trig_max)) = touch_bounds
                && alive_bounds
                    .iter()
                    .any(|(p_min, p_max)| bounds_intersect(p_min, p_max, &trig_min, &trig_max))
            {
                match mover.mover_state {
                    MoverState::Pos1 => {
                        set_mover_state(mover, MoverState::OneToTwo, now_ms);
                    }
                    MoverState::Pos2 if mover.wait > 0.0 => {
                        mover.nextthink =
                            now_ms.wrapping_add(f64_to_i32_trunc(f64::from(mover.wait)));
                    }
                    MoverState::OneToTwo | MoverState::TwoToOne | MoverState::Pos2 => {}
                }
            }

            run_mover_step(mover, now_ms);
            mover.s.origin = mover.current_origin;
            mover.s.angles = mover.current_angles;
        }
    }

    fn push_mover_and_portal_entities(
        &self,
        out: &mut Vec<NativeWorldEntity>,
        next_ent_num: &mut usize,
        max_ents: usize,
    ) {
        // Inline brush movers (`ET_MOVER`: doors, plats, bobbing, rotating, static, buttons, pendulums).
        for mover in &self.movers {
            if *next_ent_num >= max_ents {
                break;
            }
            let ent_num = *next_ent_num;
            *next_ent_num += 1;
            if !mover.inuse || (mover.s.e_flags & EF_NODRAW) != 0 {
                continue;
            }
            let mut state = mover.s;
            state.number = i32::try_from(ent_num).unwrap_or(0);
            state.e_type = ET_MOVER;
            state.solid = SOLID_BMODEL;
            state.origin = mover.current_origin;
            state.angles = mover.current_angles;
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: mover.mins,
                maxs: mover.maxs,
                contents: CONTENTS_SOLID,
                sv_flags: 0,
            });
        }

        // Portal & mirror surfaces (`ET_PORTAL`).
        for portal in &self.portals {
            if *next_ent_num >= max_ents {
                break;
            }
            let ent_num = *next_ent_num;
            *next_ent_num += 1;
            let mut state = *portal;
            state.number = i32::try_from(ent_num).unwrap_or(0);
            state.e_type = ET_PORTAL;
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: [0.0; 3],
                maxs: [0.0; 3],
                contents: 0,
                sv_flags: SVF_PORTAL,
            });
        }
    }

    fn step_ai_bots(&mut self, effects: &mut NativeGameSideEffects) {
        let bot_slots: Vec<usize> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| c.in_world && c.client_type == ClientType::Bot)
            .map(|c| c.slot)
            .collect();

        for bot_slot in bot_slots {
            let perception = self.build_bot_perception(bot_slot);
            let Some(mut cmd) =
                self.slots
                    .get_mut(bot_slot)
                    .and_then(Option::as_mut)
                    .map(|client| {
                        let delta_angles = client.ps.delta_angles;
                        let fallback_weapon = u8::try_from(client.ps.weapon).unwrap_or(0);
                        if let Some(brain) = client.brain.as_mut() {
                            let decision = brain.think(&perception, Some(&self.clip_map));
                            let mut usercmd = decision.usercmd;
                            usercmd.server_time = self.level_time_ms;
                            for axis in 0..3 {
                                usercmd.angles[axis] =
                                    usercmd.angles[axis].wrapping_sub(delta_angles[axis]);
                            }
                            usercmd
                        } else {
                            UserCmd {
                                server_time: self.level_time_ms,
                                weapon: fallback_weapon,
                                ..UserCmd::default()
                            }
                        }
                    })
            else {
                continue;
            };

            self.apply_bot_stuck_recovery(bot_slot, &mut cmd);
            self.execute_client_think_inner(bot_slot, cmd, effects);
        }
    }

    fn build_bot_perception(&mut self, bot_slot: usize) -> BotWorldPerception {
        let Some((
            bot_origin,
            bot_velocity,
            bot_viewangles,
            bot_health,
            bot_armor,
            bot_weapon,
            bot_weapons_mask,
            bot_ammo,
            bot_team,
            carrying_flag,
        )) = self.slots.get(bot_slot).and_then(Option::as_ref).map(|c| {
            (
                c.ps.origin,
                c.ps.velocity,
                c.ps.viewangles,
                c.ps.stats[STAT_HEALTH],
                c.ps.stats[STAT_ARMOR],
                usize::try_from(c.ps.weapon).unwrap_or(WP_MACHINEGUN),
                c.ps.stats[STAT_WEAPONS],
                c.ps.ammo,
                c.team,
                c.carrying_flag,
            )
        })
        else {
            return BotWorldPerception {
                origin: [0.0; 3],
                velocity: [0.0; 3],
                viewangles: [0.0; 3],
                health: 0,
                armor: 0,
                weapon: WP_NONE,
                weapons_mask: 0,
                ammo: [0; 16],
                now_ms: self.level_time_ms,
                enemies: Vec::new(),
                ltg_goal: None,
                nbg_goal: None,
                in_intermission: self.ended.is_some(),
            };
        };

        let mut enemies = Vec::new();
        for other in self.slots.iter().flatten() {
            if other.slot == bot_slot
                || !other.in_world
                || other.team == Team::Spectator
                || other.cheat_flags.is_notarget()
            {
                continue;
            }
            if on_same_team(self.config.gametype, bot_team, other.team) {
                continue;
            }
            let dist = distance_3d(bot_origin, other.ps.origin);
            let alive = other.ps.stats[STAT_HEALTH] > 0 && other.ps.pm_type == PM_NORMAL;
            let visible = alive && dist <= MAX_BOT_SIGHT_RANGE;
            enemies.push(BotEnemyObservation {
                entity_num: i32::try_from(other.slot).unwrap_or(0),
                origin: other.ps.origin,
                velocity: other.ps.velocity,
                visible,
                health_estimate: other.ps.stats[STAT_HEALTH],
                distance: dist,
                last_seen_ms: self.level_time_ms,
            });
        }

        let (ltg_goal, nbg_goal) = if bot_health > 0 {
            self.select_bot_goals(bot_slot, bot_origin, bot_team, carrying_flag)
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
            now_ms: self.level_time_ms,
            enemies,
            ltg_goal,
            nbg_goal,
            in_intermission: self.ended.is_some(),
        }
    }

    fn select_bot_goals(
        &mut self,
        bot_slot: usize,
        origin: [f32; 3],
        team: Team,
        carrying_flag: Option<Team>,
    ) -> (Option<BotGoalTarget>, Option<BotGoalTarget>) {
        let mut nbg_goal = None;
        let mut best_nbg_dist = NBG_MAX_DIST_XY;
        for item in &self.items {
            if !item.inuse || (item.s.e_flags & EF_NODRAW) != 0 {
                continue;
            }
            let dxy = distance_xy(origin, item.current_origin);
            let dz = (item.current_origin[2] - origin[2]).abs();
            if dxy < best_nbg_dist && dz <= NBG_MAX_DELTA_Z {
                best_nbg_dist = dxy;
                nbg_goal = Some(BotGoalTarget {
                    origin: item.current_origin,
                    item_importance: 60.0,
                    is_nearby: true,
                });
            }
        }

        if self.is_classic_ctf()
            && self.ctf_flags == CtfFlagsPresence::Present
            && team.is_playing_team()
        {
            let target_flag = if carrying_flag.is_some() {
                team
            } else {
                team.other_team()
            };
            if let Some(flag_origin) = self.team_game.flag_origin(target_flag) {
                return (
                    Some(BotGoalTarget {
                        origin: flag_origin,
                        item_importance: 100.0,
                        is_nearby: false,
                    }),
                    nbg_goal,
                );
            }
        }

        if self.nav_nodes.is_empty() {
            return (None, nbg_goal);
        }

        let current_goal = self
            .slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .and_then(|c| c.nav_goal_node);
        let retarget_at = self
            .slots
            .get(bot_slot)
            .and_then(Option::as_ref)
            .map_or(0, |c| c.nav_retarget_at_ms);

        let need_new = current_goal.is_none_or(|g_idx| {
            self.level_time_ms >= retarget_at
                || self.nav_nodes.get(g_idx).is_none_or(|node| {
                    distance_xy(origin, node.origin) <= NAV_ARRIVAL_RADIUS_XY
                        && (origin[2] - node.origin[2]).abs() <= NAV_ARRIVAL_RADIUS_Z
                })
        });

        let chosen_idx = if need_new {
            let rand_val = usize::try_from(q_rand(&mut self.prng_seed).abs()).unwrap_or(0);
            let picked = rand_val % self.nav_nodes.len();
            if let Some(Some(client)) = self.slots.get_mut(bot_slot) {
                client.nav_goal_node = Some(picked);
                client.nav_retarget_at_ms = self.level_time_ms.saturating_add(4_000);
            }
            picked
        } else {
            current_goal.unwrap_or(0)
        };

        let ltg_goal = self.nav_nodes.get(chosen_idx).map(|node| {
            let item_importance = match node.kind {
                NavNodeKind::RedFlag | NavNodeKind::BlueFlag => 100.0,
                NavNodeKind::Item(_) => 65.0,
                NavNodeKind::JumpPad(_) | NavNodeKind::Teleporter(_) => 50.0,
                NavNodeKind::Waypoint => 35.0,
            };
            BotGoalTarget {
                origin: node.origin,
                item_importance,
                is_nearby: false,
            }
        });

        (ltg_goal, nbg_goal)
    }

    fn apply_bot_stuck_recovery(&mut self, bot_slot: usize, cmd: &mut UserCmd) {
        let Some(Some(client)) = self.slots.get_mut(bot_slot) else {
            return;
        };
        if client.ps.stats[STAT_HEALTH] <= 0 {
            client.stuck_ticks = 0;
            return;
        }
        let moved = distance_xy(client.ps.origin, client.prev_origin);
        client.prev_origin = client.ps.origin;

        if moved < 2.0 && (cmd.forward_move != 0 || cmd.right_move != 0) {
            client.stuck_ticks = client.stuck_ticks.saturating_add(1);
            if client.stuck_ticks >= STUCK_FRAME_THRESHOLD {
                client.unstuck_until_ms = self.level_time_ms.saturating_add(400);
                client.unstuck_yaw_dir = -client.unstuck_yaw_dir;
                client.stuck_ticks = 0;
                client.nav_goal_node = None;
            }
        } else {
            client.stuck_ticks = 0;
        }

        if self.level_time_ms < client.unstuck_until_ms {
            cmd.right_move = i8::saturating_mul(client.unstuck_yaw_dir, 127);
            cmd.up_move = 127;
        }
    }

    fn update_ranks_and_exit_rules(&mut self, effects: &mut NativeGameSideEffects) {
        let mut rows: Vec<PlayerScoreRow> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .map(|c| PlayerScoreRow {
                client_num: i32::try_from(c.slot).unwrap_or(0),
                connected: true,
                team: c.team.to_i32(),
                score: c.frags,
                ping: c.ps.ping,
                enter_time: c.enter_time_ms,
                is_bot: c.client_type == ClientType::Bot,
                rank: 0,
            })
            .collect();

        let summary = calculate_ranks_for_gametype(
            &mut rows,
            self.gametype,
            self.team_game.red_score,
            self.team_game.blue_score,
        );

        for row in &rows {
            if let Ok(slot) = usize::try_from(row.client_num)
                && let Some(Some(client)) = self.slots.get_mut(slot)
            {
                client.ps.persistant[PERS_RANK] = row.rank;
            }
        }

        let (score1, score2) = if self.gametype.is_team_game() {
            (self.team_game.red_score, self.team_game.blue_score)
        } else {
            let s1 = summary
                .sorted_clients
                .first()
                .and_then(|&cid| usize::try_from(cid).ok())
                .and_then(|s| self.slots.get(s).and_then(Option::as_ref))
                .map_or(SCORE_NOT_PRESENT, |c| c.frags);
            let s2 = summary
                .sorted_clients
                .get(1)
                .and_then(|&cid| usize::try_from(cid).ok())
                .and_then(|s| self.slots.get(s).and_then(Option::as_ref))
                .map_or(SCORE_NOT_PRESENT, |c| c.frags);
            (s1, s2)
        };
        effects.set_cs(CS_SCORES1, score1.to_string());
        effects.set_cs(CS_SCORES2, score2.to_string());

        if self.ended.is_some() {
            return;
        }

        let limits = MatchLimits {
            frag_limit: self.config.frag_limit,
            time_limit_minutes: self.config.time_limit_minutes,
            capture_limit: DEFAULT_CAPTURE_LIMIT,
            warmup_seconds: 0,
            gametype: self.gametype,
        };
        let decision = check_exit_rules(
            &limits,
            self.level_time_ms,
            self.level_start_time_ms,
            &rows,
            self.team_game.red_score,
            self.team_game.blue_score,
        );

        if let ExitDecision::ExitMatch { reason } = decision {
            self.ended = Some(reason);
            let cam_origin = self
                .intermission_point
                .as_ref()
                .map_or([0.0, 0.0, 64.0], |p| p.origin);
            let cam_angles = self
                .intermission_point
                .as_ref()
                .map_or([0.0; 3], |p| p.angles);

            for client in self.slots.iter_mut().flatten() {
                client.ps.pm_type = PM_INTERMISSION;
                client.ps.origin = cam_origin;
                client.ps.viewangles = cam_angles;
                client.ps.velocity = [0.0; 3];
            }

            let exit_msg = match reason {
                ExitReason::FragLimit => "Fraglimit hit.",
                ExitReason::TimeLimit => "Timelimit hit.",
                ExitReason::CaptureLimit => "Capturelimit hit.",
            };
            effects.set_cs(CS_INTERMISSION, "1".to_owned());
            effects.broadcast_cmd(format!("print \"{exit_msg}\\n\""));
            self.events.push(NativeGameEvent::MatchEnded { reason });
        }
    }

    /// Build the authentic Quake III Arena 1.32 `scores` server command
    /// (`DeathmatchScoreboardMessage` in `code/game/g_cmds.c`, exact 14 fields per player).
    fn build_scoreboard_command(&self) -> String {
        let mut rows: Vec<PlayerScoreRow> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .map(|c| PlayerScoreRow {
                client_num: i32::try_from(c.slot).unwrap_or(0),
                connected: true,
                team: c.team.to_i32(),
                score: c.frags,
                ping: c.ps.ping,
                enter_time: c.enter_time_ms,
                is_bot: c.client_type == ClientType::Bot,
                rank: c.ps.persistant[PERS_RANK],
            })
            .collect();

        let summary = calculate_ranks_for_gametype(
            &mut rows,
            self.gametype,
            self.team_game.red_score,
            self.team_game.blue_score,
        );

        let mut entries = String::new();
        let mut emitted = 0_usize;
        for &cid in &summary.sorted_clients {
            let Ok(slot) = usize::try_from(cid) else {
                continue;
            };
            let Some(cl) = self.slots.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            let ping = if !cl.in_world {
                -1
            } else if cl.client_type == ClientType::Bot {
                0
            } else {
                cl.ps.ping.clamp(0, 999)
            };
            let time_min = self.level_time_ms.saturating_sub(cl.enter_time_ms).max(0) / 60_000;
            let score_flags = 0_i32;
            let mut powerups_mask = 0_i32;
            for (idx, &timer) in cl.ps.powerups.iter().enumerate().take(MAX_POWERUPS) {
                if timer != 0 {
                    powerups_mask |= 1_i32 << idx;
                }
            }
            let accuracy = if cl.accuracy_shots > 0 {
                (cl.accuracy_hits.saturating_mul(100) / cl.accuracy_shots).clamp(0, 100)
            } else {
                0
            };
            let perfect =
                i32::from(cl.ps.persistant[PERS_RANK] == 0 && cl.ps.persistant[PERS_KILLED] == 0);

            let mut entry = String::new();
            let _ = write!(
                entry,
                " {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
                cid,
                cl.ps.persistant[PERS_SCORE],
                ping,
                time_min,
                score_flags,
                powerups_mask,
                accuracy,
                cl.ps.persistant[PERS_IMPRESSIVE_COUNT],
                cl.ps.persistant[PERS_EXCELLENT_COUNT],
                cl.ps.persistant[PERS_GAUNTLET_FRAG_COUNT],
                cl.ps.persistant[PERS_DEFEND_COUNT],
                cl.ps.persistant[PERS_ASSIST_COUNT],
                perfect,
                cl.ps.persistant[PERS_CAPTURES],
            );
            // Match `g_cmds.c` 1000-byte entry buffer cap so the command stays under
            // `MAX_RELIABLE_COMMAND_LEN` (1022).
            if entries.len().saturating_add(entry.len()) >= 980 {
                break;
            }
            entries.push_str(&entry);
            emitted = emitted.saturating_add(1);
        }

        format!(
            "scores {} {} {}{}",
            emitted, self.team_game.red_score, self.team_game.blue_score, entries
        )
    }

    fn handle_team_command(
        &mut self,
        slot: usize,
        arg: Option<&str>,
        effects: &mut NativeGameSideEffects,
    ) {
        let Some((current_team, switch_time, netname)) = self
            .slots
            .get(slot)
            .and_then(Option::as_ref)
            .map(|c| (c.team, c.switch_team_time_ms, c.userinfo.name.clone()))
        else {
            return;
        };

        let Some(team_arg) = arg else {
            effects.send_cmd(slot, format!("print \"{}\"", cmd_team_query(current_team)));
            return;
        };

        if let Err(msg) = check_team_switch_cooldown(switch_time, self.level_time_ms) {
            effects.send_cmd(slot, format!("print \"{msg}\""));
            return;
        }

        let red_count = self.count_team_players(Team::Red);
        let blue_count = self.count_team_players(Team::Blue);
        match resolve_team_switch(
            team_arg,
            current_team,
            self.gametype,
            red_count,
            blue_count,
            TeamBalancePolicy::Unrestricted,
        ) {
            TeamSwitchOutcome::AlreadyOnTeam => {}
            TeamSwitchOutcome::Denied(msg) => {
                effects.send_cmd(slot, format!("print \"{msg}\""));
            }
            TeamSwitchOutcome::Switched(new_team) => {
                let spawn_point = self.choose_spawn_point(new_team, SpawnPhase::Respawn, None);
                let Some((userinfo, prev_ps)) = self
                    .slots
                    .get(slot)
                    .and_then(Option::as_ref)
                    .map(|c| (c.userinfo.clone(), c.ps))
                else {
                    return;
                };
                let new_ps = self.build_spawn_player_state(
                    slot,
                    &userinfo,
                    new_team,
                    &spawn_point,
                    Some(&prev_ps),
                );
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.team = new_team;
                    client.ps = new_ps;
                    client.switch_team_time_ms = self.level_time_ms.saturating_add(5_000);
                    client.time_residual_ms = 0;
                    client.last_timer_ms = self.level_time_ms;
                    client.respawn_at_ms = None;
                    client.corpse = CorpseState::Intact;
                    client.cheat_flags.clear_godmode();
                    if let Some(carried) = client.carrying_flag.take() {
                        let _ =
                            self.team_game
                                .drop_flag(carried, client.ps.origin, self.level_time_ms);
                        effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
                    }
                    let leave_origin = client.ps.origin;
                    let leave = self.team_arena.on_player_leave_or_switch(
                        slot,
                        leave_origin,
                        self.level_time_ms,
                    );
                    if leave.dropped_white_flag.is_some()
                        && let Some(cs) = self.team_arena.flag_status_configstring()
                    {
                        effects.set_cs(CS_FLAGSTATUS, cs);
                    }
                }
                if let Some(cs) = self.build_player_cs(slot) {
                    effects.set_cs(CS_PLAYERS + slot, cs);
                }
                if let Some(banner) = format_broadcast_team_change(&netname, new_team, current_team)
                {
                    effects.broadcast_cmd(banner);
                }
                self.try_trigger_pending_bot_greetings();
            }
        }
    }
    fn handle_kill_command(&mut self, client_num: usize, effects: &mut NativeGameSideEffects) {
        let kill_outcome = if let Some(Some(client)) = self.slots.get_mut(client_num) {
            cmd_kill(
                client.team,
                &mut client.ps,
                &mut client.cheat_flags,
                client.last_kill_time_ms,
                self.level_time_ms,
            )
        } else {
            KillOutcome::IgnoredAlreadyDead
        };
        if let KillOutcome::Killed { timestamp_ms, .. } = kill_outcome {
            let mut dropped_flag = None;
            let mut death_origin = [0.0_f32; 3];
            let mut victim_team = Team::Free;
            if let Some(Some(client)) = self.slots.get_mut(client_num) {
                death_origin = client.ps.origin;
                victim_team = client.team;
                client.last_kill_time_ms = Some(timestamp_ms);
                client.deaths = client.deaths.saturating_add(1);
                client.frags = client.frags.saturating_sub(1);
                client.ps.persistant[PERS_KILLED] = client.deaths;
                client.ps.persistant[PERS_SCORE] = client.frags;
                client.respawn_at_ms =
                    Some(self.level_time_ms.saturating_add(MIN_RESPAWN_DELAY_MS));
                client.respawn_input =
                    if (client.last_cmd.buttons & (BUTTON_ATTACK | BUTTON_USE_HOLDABLE)) != 0 {
                        RespawnInputState::HeldAtDeath
                    } else {
                        RespawnInputState::WaitingForPress
                    };
                if let Some(carried) = client.carrying_flag.take() {
                    if let Some(pw) = carried.flag_powerup() {
                        client.ps.powerups[pw] = 0;
                    }
                    dropped_flag = Some((carried, client.ps.origin));
                }
            }
            if let Some((flag_team, drop_origin)) = dropped_flag {
                let _ = self
                    .team_game
                    .drop_flag(flag_team, drop_origin, self.level_time_ms);
                effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
            }
            self.handle_team_arena_player_killed(client_num, victim_team, death_origin, effects);
            self.events.push(NativeGameEvent::Suicide {
                victim: client_num,
                weapon: WP_NONE,
            });
            self.update_ranks_and_exit_rules(effects);

            let victim_i32 = i32::try_from(client_num).unwrap_or(0);
            self.emit_temp_event_with_flags(death_origin, EV_OBITUARY, SVF_BROADCAST, |state| {
                state.event_parm = MOD_SUICIDE;
                state.other_entity_num = victim_i32;
                state.other_entity_num2 = victim_i32;
            });
            self.notify_bot_chat_death(None, client_num, MOD_SUICIDE);
        }
    }

    fn handle_cheat_or_utility_command(
        &mut self,
        client_num: usize,
        verb: &str,
        rest_args: &str,
        cmd_sys: &CmdSystem,
        game_cheats: GameCheatPolicy,
        effects: &mut NativeGameSideEffects,
    ) {
        if verb.eq_ignore_ascii_case("god") {
            let msg = if let Some(Some(client)) = self.slots.get_mut(client_num) {
                let life = PlayerLifeState::from_player_state(&client.ps);
                match toggle_god(&mut client.cheat_flags, game_cheats, life) {
                    Ok(ok) => ok,
                    Err(err) => err,
                }
            } else {
                ""
            };
            if !msg.is_empty() {
                effects.send_cmd(client_num, format!("print \"{msg}\""));
            }
        } else if verb.eq_ignore_ascii_case("noclip") {
            let msg = if let Some(Some(client)) = self.slots.get_mut(client_num) {
                let life = PlayerLifeState::from_player_state(&client.ps);
                match toggle_noclip(&mut client.cheat_flags, game_cheats, life) {
                    Ok(ok) => {
                        apply_noclip_to_player_state(&client.cheat_flags, &mut client.ps);
                        ok
                    }
                    Err(err) => err,
                }
            } else {
                ""
            };
            if !msg.is_empty() {
                effects.send_cmd(client_num, format!("print \"{msg}\""));
            }
        } else if verb.eq_ignore_ascii_case("give") {
            let msg = if self.try_apply_team_arena_give(client_num, rest_args, game_cheats) {
                String::new()
            } else {
                let target = parse_give_target(rest_args);
                if let Some(Some(client)) = self.slots.get_mut(client_num) {
                    match apply_give_command(&target, &mut client.ps, game_cheats) {
                        Ok(ok) => ok,
                        Err(err) => err.to_owned(),
                    }
                } else {
                    String::new()
                }
            };
            if !msg.is_empty() {
                effects.send_cmd(client_num, format!("print \"{msg}\""));
            }
        } else if verb.eq_ignore_ascii_case("where") {
            if let Some(client) = self.slots.get(client_num).and_then(Option::as_ref) {
                effects.send_cmd(
                    client_num,
                    format!("print \"{}\"", cmd_where(client.ps.origin)),
                );
            }
        } else if verb.eq_ignore_ascii_case("setviewpos") {
            let tokens: Vec<String> = (1..cmd_sys.argc())
                .map(|i| String::from_utf8_lossy(cmd_sys.argv(i)).into_owned())
                .collect();
            let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
            if let Some(Some(client)) = self.slots.get_mut(client_num)
                && let Err(err) = cmd_setviewpos(&refs, &mut client.ps, game_cheats)
            {
                effects.send_cmd(client_num, format!("print \"{err}\""));
            }
        }
    }

    // ------------------------------------------------------------------------
    // Team Arena (`missionpack`) Live Gameplay Integration
    // ------------------------------------------------------------------------

    fn try_apply_team_arena_give(
        &mut self,
        client_num: usize,
        rest_args: &str,
        cheats: GameCheatPolicy,
    ) -> bool {
        if cheats != GameCheatPolicy::Enabled {
            return false;
        }
        match rest_args.trim().to_ascii_lowercase().as_str() {
            "nailgun" => self.grant_team_arena_weapon(client_num, WP_NAILGUN, 10),
            "prox" | "proxlauncher" | "prox launcher" | "prox_launcher" => {
                self.grant_team_arena_weapon(client_num, WP_PROX_LAUNCHER, 5);
            }
            "chaingun" => self.grant_team_arena_weapon(client_num, WP_CHAINGUN, 80),
            "scout" => self.grant_team_rune(client_num, TeamRune::Scout),
            "guard" => self.grant_team_rune(client_num, TeamRune::Guard),
            "doubler" => self.grant_team_rune(client_num, TeamRune::Doubler),
            "ammoregen" | "ammo regen" => self.grant_team_rune(client_num, TeamRune::AmmoRegen),
            "kamikaze" => self.grant_team_arena_holdable(client_num, TeamArenaHoldable::Kamikaze),
            "invulnerability" | "invuln" => {
                self.grant_team_arena_holdable(client_num, TeamArenaHoldable::Invulnerability);
            }
            _ => return false,
        }
        true
    }

    fn fire_nailgun_attack(&mut self, ctx: ShotContext, quad: QuadState) {
        let aim = FireAim::new(ctx.muzzle, ctx.forward, ctx.right, ctx.up);
        let mut seed = self.prng_seed;
        let nails = self.team_arena.fire_nailgun_burst(
            ctx.attacker,
            aim,
            self.level_time_ms,
            quad,
            &mut seed,
        );
        self.prng_seed = seed;
        let nail_weapon = i32::try_from(WP_NAILGUN).unwrap_or(11);
        for nail in nails {
            let spec = MissileSpec {
                classname: "nail",
                weapon: nail_weapon,
                tr_type: TR_LINEAR,
                e_flags: 0,
                speed: nail.speed,
                lifetime_ms: NAILGUN_LIFETIME_MS,
                damage: nail.damage,
                splash_damage: 0,
                splash_radius: 0,
                method_of_death: MOD_NAIL,
                splash_method_of_death: MOD_NAIL,
                clipmask: MASK_SHOT,
            };
            let ent = spec.spawn(
                ctx.attacker_i32,
                nail.origin,
                nail.direction,
                self.level_time_ms,
            );
            // Damage is already scaled by Doubler/Quad in `fire_nailgun_burst`.
            self.missiles.push(ActiveMissile {
                ent,
                owner: ctx.attacker,
                spec,
                quad_mult: 1,
            });
        }
    }

    fn fire_prox_launcher_attack(&mut self, ctx: ShotContext) {
        let mut dir = ctx.forward;
        dir[2] += 0.2;
        let prox_weapon = i32::try_from(WP_PROX_LAUNCHER).unwrap_or(12);
        let spec = MissileSpec {
            classname: "prox mine",
            weapon: prox_weapon,
            tr_type: TR_GRAVITY,
            e_flags: 0,
            speed: PROX_LAUNCHER_SPEED,
            lifetime_ms: 15_000,
            damage: 0,
            splash_damage: PROX_MINE_SPLASH_DAMAGE,
            splash_radius: 150,
            method_of_death: MOD_PROXIMITY_MINE,
            splash_method_of_death: MOD_PROXIMITY_MINE,
            clipmask: MASK_SHOT,
        };
        let ent = spec.spawn(ctx.attacker_i32, ctx.muzzle, dir, self.level_time_ms);
        self.missiles.push(ActiveMissile {
            ent,
            owner: ctx.attacker,
            spec,
            quad_mult: ctx.quad_mult,
        });
    }

    fn fire_chaingun_attack(
        &mut self,
        ctx: ShotContext,
        quad: QuadState,
        effects: &mut NativeGameSideEffects,
    ) {
        let aim = FireAim::new(ctx.muzzle, ctx.forward, ctx.right, ctx.up);
        let mut seed = self.prng_seed;
        let shot = self
            .team_arena
            .fire_chaingun_round(ctx.attacker, aim, quad, &mut seed);
        self.prng_seed = seed;

        let colliders = self.build_player_colliders(ColliderScope::LivingAndIntactCorpses);
        let mut host =
            NativeCollisionHost::new(&self.clip_map, &colliders, TraceBehavior::WeaponTrace);
        let (tr, hit_ent) = host.trace(
            shot.start,
            shot.end,
            [0.0; 3],
            [0.0; 3],
            ctx.attacker_i32,
            MASK_SHOT,
        );
        if (tr.surface_flags & SURF_NOIMPACT) != 0 {
            return;
        }
        if tr.fraction < 1.0 {
            let mut endpos = tr.endpos;
            snap_vector_towards(&mut endpos, shot.start);
            if let Some(victim) = self.valid_victim_slot(hit_ent, ctx.attacker) {
                let victim_i32 = i32::try_from(victim).unwrap_or(0);
                self.emit_temp_event(endpos, EV_BULLET_HIT_FLESH, |state| {
                    state.event_parm = victim_i32;
                    state.other_entity_num = ctx.attacker_i32;
                    state.origin2 = shot.start;
                });
                self.apply_damage(
                    DamageRequest {
                        attacker: Some(ctx.attacker),
                        victim,
                        damage: shot.damage,
                        knockback: shot.damage,
                        dir: shot.direction,
                        dflags: 0,
                        weapon: WP_CHAINGUN,
                        mod_override: None,
                    },
                    effects,
                );
            } else {
                let normal_byte = dir_to_byte(Some(&tr.plane.normal));
                self.emit_temp_event(endpos, EV_BULLET_HIT_WALL, |state| {
                    state.event_parm = normal_byte;
                    state.other_entity_num = ctx.attacker_i32;
                    state.origin2 = shot.start;
                });
                self.try_damage_overload_obelisk_ray(
                    ctx.attacker,
                    shot.start,
                    endpos,
                    shot.damage,
                    effects,
                );
            }
        }
    }

    fn handle_prox_missile_impact(
        &mut self,
        det: &MissileDetonation,
        effects: &mut NativeGameSideEffects,
    ) {
        if let Some(ent_num) = det.hit_entity
            && let Some(victim) = self.valid_victim_slot(ent_num, det.missile.owner)
        {
            if self.team_arena.is_invulnerable(victim, self.level_time_ms) {
                let outcome = self.team_arena.filter_incoming_damage(
                    victim,
                    1_000,
                    MOD_JUICED,
                    self.level_time_ms,
                );
                if let ShieldDamageOutcome::Juiced { damage } = outcome {
                    if let Some(Some(victim_cl)) = self.slots.get_mut(victim) {
                        victim_cl.ps.powerups[PW_INVULNERABILITY] = 0;
                    }
                    self.emit_temp_event(det.pos, EV_JUICED, |_| {});
                    self.apply_damage(
                        DamageRequest {
                            attacker: Some(det.missile.owner),
                            victim,
                            damage,
                            knockback: 0,
                            dir: det.dir,
                            dflags: DAMAGE_NO_KNOCKBACK | DAMAGE_NO_PROTECTION,
                            weapon: WP_PROX_LAUNCHER,
                            mod_override: Some(MOD_JUICED),
                        },
                        effects,
                    );
                }
                return;
            }
            let dmg = det
                .missile
                .spec
                .splash_damage
                .saturating_mul(det.missile.quad_mult);
            self.apply_damage(
                DamageRequest {
                    attacker: Some(det.missile.owner),
                    victim,
                    damage: dmg,
                    knockback: dmg,
                    dir: det.dir,
                    dflags: DAMAGE_RADIUS,
                    weapon: WP_PROX_LAUNCHER,
                    mod_override: None,
                },
                effects,
            );
            return;
        }

        let owner_team = self
            .slots
            .get(det.missile.owner)
            .and_then(Option::as_ref)
            .map_or(Team::Free, |c| c.team);
        let _ = self.team_arena.plant_prox_mine(
            det.missile.owner,
            owner_team,
            det.pos,
            self.level_time_ms,
        );
        self.emit_temp_event(det.pos, EV_PROXIMITY_MINE_STICK, |_| {});
    }

    fn try_reflect_missile_off_invuln(
        &mut self,
        det: &MissileDetonation,
        victim: usize,
    ) -> Option<ActiveMissile> {
        let (shield_slot, refl) = self.team_arena.reflect_projectile_off_shields(
            det.pos,
            det.dir,
            det.missile.owner,
            self.level_time_ms,
        )?;
        if shield_slot != victim {
            return None;
        }
        let normal_byte = dir_to_byte(Some(&refl.surface_normal));
        self.emit_temp_event(refl.impact_point, EV_INVUL_IMPACT, |state| {
            state.event_parm = normal_byte;
        });
        let mut bounced = det.missile.clone();
        bounced.owner = victim;
        bounced.ent.s.pos.tr_time = self.level_time_ms;
        bounced.ent.s.pos.tr_base = vector_ma(&refl.impact_point, 8.0, &refl.surface_normal);
        bounced.ent.s.pos.tr_delta = refl.reflected_velocity;
        bounced.ent.current_origin = bounced.ent.s.pos.tr_base;
        Some(bounced)
    }

    fn activate_kamikaze_for_slot(&mut self, slot: usize, effects: &mut NativeGameSideEffects) {
        let Some(origin) = self
            .slots
            .get(slot)
            .and_then(Option::as_ref)
            .map(|c| c.ps.origin)
        else {
            return;
        };
        let combatants = self.build_combatant_snapshots();
        let explosion = TeamArenaState::activate_kamikaze(slot, origin, &combatants);
        self.emit_temp_event_with_flags(origin, EV_KAMIKAZE, SVF_BROADCAST, |_| {});
        self.try_damage_overload_obelisk_radius(
            slot,
            origin,
            explosion.max_radius,
            ioq3_game::g_team_arena::KAMIKAZE_INNER_DAMAGE,
            effects,
        );

        for hit in explosion.hits {
            let Ok(victim) = usize::try_from(hit.target_id) else {
                continue;
            };
            let is_self = victim == slot;
            let dflags = if is_self {
                DAMAGE_NO_ARMOR | DAMAGE_NO_KNOCKBACK | DAMAGE_NO_PROTECTION
            } else {
                DAMAGE_RADIUS
            };
            if !is_self && let Some(Some(v)) = self.slots.get_mut(victim) {
                v.ps.velocity = vector_add(&v.ps.velocity, &hit.knockback_velocity);
            }
            self.apply_damage(
                DamageRequest {
                    attacker: Some(slot),
                    victim,
                    damage: hit.damage,
                    knockback: 0,
                    dir: [0.0, 0.0, 1.0],
                    dflags,
                    weapon: WP_NONE,
                    mod_override: Some(MOD_KAMIKAZE),
                },
                effects,
            );
        }
    }

    fn process_team_arena_for_slot(&mut self, slot: usize, effects: &mut NativeGameSideEffects) {
        let Some((in_world, team, health, pm_type, origin, base_max)) =
            self.slots.get(slot).and_then(Option::as_ref).map(|c| {
                (
                    c.in_world,
                    c.team,
                    c.ps.stats[STAT_HEALTH],
                    c.ps.pm_type,
                    c.ps.origin,
                    c.userinfo.handicap.clamp(1, DEFAULT_HANDICAP),
                )
            })
        else {
            return;
        };
        if !in_world || team == Team::Spectator || health <= 0 || pm_type != PM_NORMAL {
            return;
        }

        if let Some(Some(client)) = self.slots.get_mut(slot) {
            let picked = self.team_arena.touch_world_pickups(
                slot,
                &mut client.ps,
                origin,
                base_max,
                self.level_time_ms,
            );
            for classname in picked {
                self.total_pickups = self.total_pickups.saturating_add(1);
                self.events.push(NativeGameEvent::ItemPickup {
                    client_num: slot,
                    classname,
                });
            }
        }

        if !self.team_arena.is_active_mode() {
            return;
        }

        let objective_events = self.team_arena.check_player_objectives(slot, team, origin);
        for ev in objective_events {
            self.apply_team_arena_objective_event(slot, ev, effects);
        }
        self.sync_team_arena_scores();
    }

    fn apply_team_arena_objective_event(
        &mut self,
        slot: usize,
        event: TeamArenaObjectiveEvent,
        effects: &mut NativeGameSideEffects,
    ) {
        match event {
            TeamArenaObjectiveEvent::OneFlag(OneFlagEvent::PickedUp { team, .. }) => {
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.ps.powerups[PW_NEUTRALFLAG] = i32::MAX;
                }
                if let Some(cs) = self.team_arena.flag_status_configstring() {
                    effects.set_cs(CS_FLAGSTATUS, cs);
                }
                self.events.push(NativeGameEvent::FlagEvent {
                    client_num: slot,
                    team,
                    action: NativeFlagAction::PickedUp,
                });
            }
            TeamArenaObjectiveEvent::OneFlag(OneFlagEvent::Captured {
                scoring_team,
                player_bonus,
                ..
            }) => {
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.ps.powerups[PW_NEUTRALFLAG] = 0;
                    client.frags = client.frags.saturating_add(player_bonus);
                    client.ps.persistant[PERS_SCORE] = client.frags;
                    client.ps.persistant[PERS_CAPTURES] =
                        client.ps.persistant[PERS_CAPTURES].saturating_add(1);
                }
                if let Some(cs) = self.team_arena.flag_status_configstring() {
                    effects.set_cs(CS_FLAGSTATUS, cs);
                }
                self.events.push(NativeGameEvent::FlagEvent {
                    client_num: slot,
                    team: scoring_team,
                    action: NativeFlagAction::Captured,
                });
            }
            TeamArenaObjectiveEvent::Harvester(HarvesterEvent::SkullCollected {
                carried_total,
                ..
            }) => {
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.ps.generic1 = i32::try_from(carried_total).unwrap_or(0);
                }
            }
            TeamArenaObjectiveEvent::Harvester(HarvesterEvent::SkullsCaptured {
                skulls_scored,
                player_bonus,
                ..
            }) => {
                let scored_i32 = i32::try_from(skulls_scored).unwrap_or(0);
                if let Some(Some(client)) = self.slots.get_mut(slot) {
                    client.ps.generic1 = 0;
                    client.frags = client.frags.saturating_add(player_bonus);
                    client.ps.persistant[PERS_SCORE] = client.frags;
                    client.ps.persistant[PERS_CAPTURES] =
                        client.ps.persistant[PERS_CAPTURES].saturating_add(scored_i32);
                }
            }
            TeamArenaObjectiveEvent::OneFlag(_) | TeamArenaObjectiveEvent::Harvester(_) => {}
        }
    }

    fn handle_team_arena_player_killed(
        &mut self,
        victim_slot: usize,
        victim_team: Team,
        origin: [f32; 3],
        effects: &mut NativeGameSideEffects,
    ) {
        let death =
            self.team_arena
                .on_player_killed(victim_slot, victim_team, origin, self.level_time_ms);
        if let Some(Some(victim)) = self.slots.get_mut(victim_slot) {
            victim.ps.powerups[PW_NEUTRALFLAG] = 0;
            victim.ps.powerups[PW_INVULNERABILITY] = 0;
            victim.ps.generic1 = 0;
        }
        if let Some(OneFlagEvent::Dropped { team, .. }) = death.dropped_white_flag {
            if let Some(cs) = self.team_arena.flag_status_configstring() {
                effects.set_cs(CS_FLAGSTATUS, cs);
            }
            self.events.push(NativeGameEvent::FlagEvent {
                client_num: victim_slot,
                team,
                action: NativeFlagAction::Dropped,
            });
        }
    }

    fn try_damage_overload_obelisk_ray(
        &mut self,
        attacker: usize,
        start: [f32; 3],
        end: [f32; 3],
        damage: i32,
        effects: &mut NativeGameSideEffects,
    ) {
        let Some(attacker_team) = self
            .slots
            .get(attacker)
            .and_then(Option::as_ref)
            .map(|c| c.team)
        else {
            return;
        };
        if let Some(outcome) = self.team_arena.damage_obelisk_ray(
            attacker,
            attacker_team,
            start,
            end,
            damage,
            self.level_time_ms,
        ) {
            self.apply_overload_damage_outcome(attacker, outcome, effects);
        }
    }

    fn try_damage_overload_obelisk_radius(
        &mut self,
        attacker: usize,
        blast_origin: [f32; 3],
        radius: f32,
        max_damage: i32,
        effects: &mut NativeGameSideEffects,
    ) {
        let Some(attacker_team) = self
            .slots
            .get(attacker)
            .and_then(Option::as_ref)
            .map(|c| c.team)
        else {
            return;
        };
        if let Some(outcome) = self.team_arena.damage_obelisk_radius(
            attacker,
            attacker_team,
            blast_origin,
            radius,
            max_damage,
            self.level_time_ms,
        ) {
            self.apply_overload_damage_outcome(attacker, outcome, effects);
        }
    }

    fn apply_overload_damage_outcome(
        &mut self,
        attacker: usize,
        outcome: OverloadDamageOutcome,
        effects: &mut NativeGameSideEffects,
    ) {
        match outcome {
            OverloadDamageOutcome::Damaged {
                target_team,
                attacker_score_bonus,
                ..
            } => {
                if let Some(Some(att)) = self.slots.get_mut(attacker) {
                    att.frags = att.frags.saturating_add(attacker_score_bonus);
                    att.ps.persistant[PERS_SCORE] = att.frags;
                }
                let origin = match target_team {
                    Team::Red => self.team_arena.red_base_origin(),
                    _ => self.team_arena.blue_base_origin(),
                };
                self.emit_temp_event(origin, EV_OBELISKPAIN, |_| {});
            }
            OverloadDamageOutcome::Destroyed {
                capture_bonus,
                shockwave,
                ..
            } => {
                if let Some(Some(att)) = self.slots.get_mut(attacker) {
                    att.frags = att.frags.saturating_add(capture_bonus);
                    att.ps.persistant[PERS_SCORE] = att.frags;
                    att.ps.persistant[PERS_CAPTURES] =
                        att.ps.persistant[PERS_CAPTURES].saturating_add(1);
                }
                self.sync_team_arena_scores();
                self.emit_temp_event_with_flags(
                    shockwave.origin,
                    EV_OBELISKEXPLODE,
                    SVF_BROADCAST,
                    |_| {},
                );
                let shock_spec = MissileSpec {
                    classname: "obelisk_shockwave",
                    weapon: 0,
                    tr_type: TR_STATIONARY,
                    e_flags: 0,
                    speed: 0.0,
                    lifetime_ms: 0,
                    damage: 0,
                    splash_damage: shockwave.damage,
                    splash_radius: f64_to_i32_trunc(f64::from(shockwave.radius)),
                    method_of_death: 0,
                    splash_method_of_death: 0,
                    clipmask: MASK_SHOT,
                };
                self.apply_splash_damage(shockwave.origin, attacker, shock_spec, 1, None, effects);
            }
            OverloadDamageOutcome::Ignored | OverloadDamageOutcome::AlreadyDestroyed => {}
        }
    }

    fn build_combatant_snapshots(&self) -> Vec<CombatantSnapshot> {
        self.slots
            .iter()
            .flatten()
            .filter(|c| c.in_world && c.team != Team::Spectator)
            .map(|c| CombatantSnapshot {
                id: i32::try_from(c.slot).unwrap_or(0),
                team: c.team,
                origin: c.ps.origin,
                life: if c.ps.stats[STAT_HEALTH] > 0 && c.ps.pm_type == PM_NORMAL {
                    CombatantLife::Alive
                } else {
                    CombatantLife::Dead
                },
            })
            .collect()
    }

    fn step_team_arena_frame(&mut self, effects: &mut NativeGameSideEffects) {
        if !self.team_arena.prox_mines().is_empty() {
            let mine_owners: Vec<(u64, i32)> = self
                .team_arena
                .prox_mines()
                .iter()
                .map(|m| (m.id, m.owner_id))
                .collect();
            let combatants = self.build_combatant_snapshots();
            let mine_events = self
                .team_arena
                .step_prox_mines(&combatants, self.level_time_ms);
            for ev in mine_events {
                match ev {
                    ProxMineEvent::Triggered { .. } => {
                        self.emit_temp_event([0.0; 3], EV_PROXIMITY_MINE_TRIGGER, |_| {});
                    }
                    ProxMineEvent::Detonated {
                        mine_id,
                        origin,
                        hits,
                        ..
                    } => {
                        let owner = mine_owners
                            .iter()
                            .find_map(|&(id, oid)| (id == mine_id).then_some(oid))
                            .and_then(|oid| usize::try_from(oid).ok());
                        self.emit_temp_event(origin, EV_MISSILE_MISS, |state| {
                            state.weapon = i32::try_from(WP_PROX_LAUNCHER).unwrap_or(12);
                        });
                        for hit in hits {
                            let Ok(victim) = usize::try_from(hit.target_id) else {
                                continue;
                            };
                            self.apply_damage(
                                DamageRequest {
                                    attacker: owner,
                                    victim,
                                    damage: hit.damage,
                                    knockback: hit.damage,
                                    dir: [0.0, 0.0, 1.0],
                                    dflags: DAMAGE_RADIUS,
                                    weapon: WP_PROX_LAUNCHER,
                                    mod_override: None,
                                },
                                effects,
                            );
                        }
                    }
                    ProxMineEvent::Armed { .. } => {}
                }
            }
        }

        let tick = self.team_arena.tick_objectives(self.level_time_ms);
        if tick.one_flag_returned.is_some()
            && let Some(cs) = self.team_arena.flag_status_configstring()
        {
            effects.set_cs(CS_FLAGSTATUS, cs);
        }
        for expired_slot in tick.expired_invuln_slots {
            if let Some(Some(client)) = self.slots.get_mut(expired_slot) {
                client.ps.powerups[PW_INVULNERABILITY] = 0;
            }
        }
        self.sync_team_arena_scores();
    }

    fn sync_team_arena_scores(&mut self) {
        if self.team_arena.is_active_mode() {
            let (red, blue) = self.team_arena.team_scores();
            self.team_game.red_score = red;
            self.team_game.blue_score = blue;
        }
    }

    fn append_team_arena_snapshot_entities(
        &self,
        out: &mut Vec<NativeWorldEntity>,
        max_ents: usize,
        next_ent_num: &mut usize,
    ) {
        let prox_weapon = i32::try_from(WP_PROX_LAUNCHER).unwrap_or(12);
        for mine in self.team_arena.prox_mines() {
            if *next_ent_num >= max_ents {
                break;
            }
            let ent_num = *next_ent_num;
            *next_ent_num += 1;
            let mut state = EntityState {
                number: i32::try_from(ent_num).unwrap_or(0),
                e_type: ET_MISSILE,
                weapon: prox_weapon,
                origin: mine.origin,
                ..EntityState::default()
            };
            state.pos.tr_type = TR_STATIONARY;
            state.pos.tr_base = mine.origin;
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: [-4.0; 3],
                maxs: [4.0; 3],
                contents: 0,
                sv_flags: 0,
            });
        }

        self.append_team_arena_mode_entities(out, max_ents, next_ent_num);
    }

    fn append_team_arena_mode_entities(
        &self,
        out: &mut Vec<NativeWorldEntity>,
        max_ents: usize,
        next_ent_num: &mut usize,
    ) {
        match self.team_arena.mode() {
            TeamArenaModeState::Overload(overload) => {
                for obelisk in [&overload.red_obelisk, &overload.blue_obelisk] {
                    if *next_ent_num >= max_ents {
                        break;
                    }
                    let ent_num = *next_ent_num;
                    *next_ent_num += 1;
                    let state = EntityState {
                        number: i32::try_from(ent_num).unwrap_or(0),
                        e_type: ET_TEAM,
                        origin: obelisk.origin,
                        modelindex: obelisk.team.to_i32(),
                        modelindex2: i32::from(obelisk.health_byte()),
                        frame: if obelisk.destroyed { 2 } else { 0 },
                        ..EntityState::default()
                    };
                    out.push(NativeWorldEntity {
                        number: ent_num,
                        state,
                        mins: OBELISK_MINS,
                        maxs: OBELISK_MAXS,
                        contents: if obelisk.destroyed { 0 } else { CONTENTS_SOLID },
                        sv_flags: 0,
                    });
                }
            }
            TeamArenaModeState::OneFlag(one_flag) => {
                let flag_origin = match one_flag.state {
                    OneFlagState::AtCenter => Some(one_flag.center_origin),
                    OneFlagState::Dropped { origin, .. } => Some(origin),
                    OneFlagState::Carried { .. } => None,
                };
                if let Some(origin) = flag_origin
                    && *next_ent_num < max_ents
                {
                    let ent_num = *next_ent_num;
                    *next_ent_num += 1;
                    let state = EntityState {
                        number: i32::try_from(ent_num).unwrap_or(0),
                        e_type: ET_ITEM,
                        origin,
                        ..EntityState::default()
                    };
                    out.push(NativeWorldEntity {
                        number: ent_num,
                        state,
                        mins: [-15.0, -15.0, -15.0],
                        maxs: [15.0, 15.0, 15.0],
                        contents: 0,
                        sv_flags: 0,
                    });
                }
            }
            TeamArenaModeState::Harvester(harvester) => {
                for skull in harvester.active_skulls() {
                    if *next_ent_num >= max_ents {
                        break;
                    }
                    let ent_num = *next_ent_num;
                    *next_ent_num += 1;
                    let state = EntityState {
                        number: i32::try_from(ent_num).unwrap_or(0),
                        e_type: ET_ITEM,
                        origin: skull.origin,
                        modelindex: skull.team.to_i32(),
                        ..EntityState::default()
                    };
                    out.push(NativeWorldEntity {
                        number: ent_num,
                        state,
                        mins: [-15.0, -15.0, -15.0],
                        maxs: [15.0, 15.0, 15.0],
                        contents: 0,
                        sv_flags: 0,
                    });
                }
            }
            TeamArenaModeState::Inactive => {}
        }
    }

    fn build_chat_participants(&self) -> Vec<ActiveChatParticipant> {
        self.slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| c.in_world && c.team != Team::Spectator)
            .map(|c| {
                let in_combat = c.ps.stats[STAT_HEALTH] > 0
                    && c.brain
                        .as_ref()
                        .and_then(BotBrain::current_enemy)
                        .and_then(|eid| usize::try_from(eid).ok())
                        .and_then(|eslot| self.slots.get(eslot).and_then(Option::as_ref))
                        .is_some_and(|enemy| {
                            enemy.in_world
                                && enemy.team != Team::Spectator
                                && enemy.ps.stats[STAT_HEALTH] > 0
                        });
                ActiveChatParticipant {
                    slot: c.slot,
                    clean_name: strip_color_codes(&clean_client_name(&c.userinfo.name)),
                    score: c.ps.persistant[PERS_SCORE],
                    in_combat,
                }
            })
            .collect()
    }

    fn try_trigger_pending_bot_greetings(&mut self) {
        if !self.bot_chat.is_active() {
            return;
        }
        let participants = self.build_chat_participants();
        if participants.len() < 2 {
            return;
        }
        let pending_bots: Vec<usize> = self
            .slots
            .iter()
            .filter_map(Option::as_ref)
            .filter(|c| {
                c.in_world
                    && c.team != Team::Spectator
                    && c.client_type == ClientType::Bot
                    && c.bot_greeting == BotGreetingState::Pending
            })
            .map(|c| c.slot)
            .collect();
        for bot_slot in pending_bots {
            if let Some(Some(client)) = self.slots.get_mut(bot_slot) {
                client.bot_greeting = BotGreetingState::Attempted;
            }
            self.bot_chat.trigger_enter_game(
                bot_slot,
                self.config.gametype,
                &self.config.map_name,
                &participants,
                self.level_time_ms,
            );
        }
    }

    fn notify_bot_chat_death(&mut self, killer: Option<usize>, victim: usize, mod_id: i32) {
        if !self.bot_chat.is_active() {
            return;
        }
        let participants = self.build_chat_participants();
        self.bot_chat.notify_death(
            killer,
            victim,
            mod_id,
            self.config.gametype,
            &participants,
            self.level_time_ms,
        );
    }

    fn handle_say_command(
        &mut self,
        client_num: usize,
        rest_args: &str,
        effects: &mut NativeGameSideEffects,
    ) {
        let speaker = self
            .slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map(|c| (c.userinfo.name.clone(), c.client_type));
        let Some((speaker_name, speaker_type)) = speaker else {
            return;
        };
        let formatted = format_chat_command(
            ChatScope::All,
            &speaker_name,
            rest_args,
            self.gametype,
            None,
        );
        effects.broadcast_cmd(formatted.wire_command);
        if speaker_type == ClientType::Human && self.bot_chat.is_active() {
            let participants = self.build_chat_participants();
            self.bot_chat.notify_player_chat(
                client_num,
                rest_args,
                self.config.gametype,
                &participants,
                self.level_time_ms,
            );
        }
    }

    fn step_bot_chat_frame(&mut self, effects: &mut NativeGameSideEffects) {
        if !self.bot_chat.is_active() {
            return;
        }
        let participants = self.build_chat_participants();
        let outbound = self.bot_chat.poll_frame(
            self.config.gametype,
            &self.config.map_name,
            &participants,
            self.level_time_ms,
        );
        for chat in outbound {
            let Some(bot_name) = self
                .slots
                .get(chat.bot_slot)
                .and_then(Option::as_ref)
                .filter(|c| c.client_type == ClientType::Bot)
                .map(|c| c.userinfo.name.clone())
            else {
                continue;
            };
            let formatted = format_chat_command(
                ChatScope::All,
                &bot_name,
                &chat.message,
                self.gametype,
                None,
            );
            effects.broadcast_cmd(formatted.wire_command);
        }
    }
}

impl ServerGameBackend for NativeGameBackend {
    fn client_connect(
        &mut self,
        client_num: usize,
        userinfo: &str,
        _timing: ConnectTiming,
        client_type: ClientType,
    ) -> Result<NativeGameSideEffects, String> {
        if client_num >= self.slots.len() {
            return Err("Server is full.".to_owned());
        }

        let mut parsed = parse_client_userinfo(userinfo, self.config.gametype);
        if client_type == ClientType::Bot {
            parsed.is_bot = true;
        }
        let team = self.assign_initial_team();
        let spot = self.choose_spawn_point(team, SpawnPhase::Initial, None);
        let ps = self.build_spawn_player_state(client_num, &parsed, team, &spot, None);

        let bot_skill = info_value_for_key(userinfo.as_bytes(), b"skill")
            .ok()
            .and_then(|bytes| std::str::from_utf8(&bytes).ok()?.trim().parse::<f32>().ok())
            .map_or(self.config.bot_skill, clamp_bot_skill);
        let brain = match client_type {
            ClientType::Bot => {
                let skill_profile = BotSkillProfile::for_skill(bot_skill);
                let slot_i32 = i32::try_from(client_num).unwrap_or(0);
                let bot_seed = q_rand(&mut self.prng_seed)
                    .wrapping_mul(1_664_525)
                    .wrapping_add(slot_i32.wrapping_add(1));
                Some(BotBrain::with_seed(skill_profile, bot_seed))
            }
            ClientType::Human => None,
        };

        let last_cmd = UserCmd {
            server_time: self.level_time_ms,
            weapon: u8::try_from(ps.weapon).unwrap_or(0),
            ..UserCmd::default()
        };
        let reg_name = parsed.name.clone();
        let reg_model = parsed.model.clone();

        self.slots[client_num] = Some(NativeClient {
            slot: client_num,
            userinfo: parsed,
            team,
            client_type,
            in_world: false,
            ps,
            cheat_flags: PlayerCheatFlags::default(),
            frags: 0,
            deaths: 0,
            accuracy_shots: 0,
            accuracy_hits: 0,
            cached_event: 0,
            cached_event_parm: 0,
            enter_time_ms: self.level_time_ms,
            time_residual_ms: 0,
            last_timer_ms: self.level_time_ms,
            respawn_at_ms: None,
            respawn_input: RespawnInputState::WaitingForPress,
            corpse: CorpseState::Intact,
            last_kill_time_ms: None,
            switch_team_time_ms: 0,
            next_hazard_damage_ms: 0,
            last_cmd,
            carrying_flag: None,
            team_state: PlayerTeamState::default(),
            brain,
            bot_greeting: BotGreetingState::Pending,
            nav_goal_node: None,
            nav_retarget_at_ms: 0,
            prev_origin: spot.origin,
            stuck_ticks: 0,
            unstuck_until_ms: 0,
            unstuck_yaw_dir: if client_num.is_multiple_of(2) { 1 } else { -1 },
        });

        if client_type == ClientType::Bot && self.bot_chat.is_active() {
            let _ = self.bot_chat.register_bot(
                client_num,
                &reg_name,
                &reg_model,
                bot_skill,
                self.level_time_ms,
            );
        }

        let mut effects = NativeGameSideEffects::default();
        if let Some(cs) = self.build_player_cs(client_num) {
            effects.set_cs(CS_PLAYERS + client_num, cs);
        }
        Ok(effects)
    }

    fn client_begin(&mut self, client_num: usize) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        let Some((team, userinfo)) = self
            .slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map(|c| (c.team, c.userinfo.clone()))
        else {
            return effects;
        };

        let spot = self.choose_spawn_point(team, SpawnPhase::Initial, None);
        let ps = self.build_spawn_player_state(client_num, &userinfo, team, &spot, None);
        let name = userinfo.name;

        if let Some(Some(client)) = self.slots.get_mut(client_num) {
            client.in_world = true;
            client.ps = ps;
            client.enter_time_ms = self.level_time_ms;
            client.time_residual_ms = 0;
            client.last_timer_ms = self.level_time_ms;
            client.prev_origin = spot.origin;
            client.respawn_at_ms = None;
            client.corpse = CorpseState::Intact;
        }

        if let Some(cs) = self.build_player_cs(client_num) {
            effects.set_cs(CS_PLAYERS + client_num, cs);
        }
        effects.broadcast_cmd(format!("print \"{name}^7 entered the game\\n\""));
        self.update_ranks_and_exit_rules(&mut effects);
        self.try_trigger_pending_bot_greetings();
        effects
    }

    fn client_userinfo_changed(
        &mut self,
        client_num: usize,
        userinfo: &str,
    ) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        let mut parsed = parse_client_userinfo(userinfo, self.config.gametype);
        if let Some(Some(client)) = self.slots.get_mut(client_num) {
            if client.client_type == ClientType::Bot {
                parsed.is_bot = true;
            }
            client.ps.stats[STAT_MAX_HEALTH] = parsed.handicap.clamp(1, DEFAULT_HANDICAP);
            client.userinfo = parsed;
        }
        if let Some(cs) = self.build_player_cs(client_num) {
            effects.set_cs(CS_PLAYERS + client_num, cs);
        }
        effects
    }

    fn client_think(&mut self, client_num: usize, cmd: UserCmd) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        self.execute_client_think_inner(client_num, cmd, &mut effects);
        effects
    }

    fn client_command(
        &mut self,
        client_num: usize,
        command_line: &str,
        cheats: CheatPolicy,
    ) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self
            .slots
            .get(client_num)
            .and_then(Option::as_ref)
            .is_none()
        {
            return effects;
        }

        let mut cmd_sys = CmdSystem::new();
        cmd_sys.tokenize_string(Some(command_line.as_bytes()));
        if cmd_sys.argc() == 0 {
            return effects;
        }
        let verb = String::from_utf8_lossy(cmd_sys.argv(0)).into_owned();
        let rest_args = String::from_utf8_lossy(&cmd_sys.args()).into_owned();
        let game_cheats = game_cheat_policy(cheats);

        if verb.eq_ignore_ascii_case("score") {
            let is_bot = self
                .slots
                .get(client_num)
                .and_then(Option::as_ref)
                .is_some_and(|c| c.client_type == ClientType::Bot);
            if !is_bot {
                let score_cmd = self.build_scoreboard_command();
                effects.send_cmd(client_num, score_cmd);
            }
        } else if verb.eq_ignore_ascii_case("say") {
            self.handle_say_command(client_num, &rest_args, &mut effects);
        } else if verb.eq_ignore_ascii_case("say_team") {
            let summaries = self.build_client_summaries();
            if let Some(client) = self.slots.get(client_num).and_then(Option::as_ref) {
                let formatted = format_chat_command(
                    ChatScope::Team,
                    &client.userinfo.name,
                    &rest_args,
                    self.gametype,
                    None,
                );
                for recipient in ioq3_game::g_cmd_handlers::chat_recipients(
                    client_num,
                    client.team,
                    ChatScope::Team,
                    self.gametype,
                    &summaries,
                ) {
                    effects.send_cmd(recipient, formatted.wire_command.clone());
                }
            }
        } else if verb.eq_ignore_ascii_case("tell") {
            let summaries = self.build_client_summaries();
            let tokens: Vec<String> = (1..cmd_sys.argc())
                .map(|i| String::from_utf8_lossy(cmd_sys.argv(i)).into_owned())
                .collect();
            let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
            let sender_name = self
                .slots
                .get(client_num)
                .and_then(Option::as_ref)
                .map_or_else(|| "player".to_owned(), |c| c.userinfo.name.clone());
            match cmd_tell(&refs, &summaries, &sender_name, self.gametype, None) {
                Ok(formatted) => {
                    if let ChatScope::Tell(target) = formatted.scope {
                        effects.send_cmd(target, formatted.wire_command.clone());
                        if target != client_num {
                            effects.send_cmd(client_num, formatted.wire_command);
                        }
                    }
                }
                Err(msg) => effects.send_cmd(client_num, format!("print \"{msg}\"")),
            }
        } else if verb.eq_ignore_ascii_case("kill") {
            self.handle_kill_command(client_num, &mut effects);
        } else if verb.eq_ignore_ascii_case("team") {
            let team_arg =
                (cmd_sys.argc() > 1).then(|| String::from_utf8_lossy(cmd_sys.argv(1)).into_owned());
            self.handle_team_command(client_num, team_arg.as_deref(), &mut effects);
        } else {
            self.handle_cheat_or_utility_command(
                client_num,
                &verb,
                &rest_args,
                &cmd_sys,
                game_cheats,
                &mut effects,
            );
        }

        effects
    }

    fn client_disconnect(&mut self, client_num: usize) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        let Some(client) = self.slots.get_mut(client_num).and_then(Option::take) else {
            return effects;
        };
        self.bot_chat.unregister_bot(client_num);

        if let Some(carried) = client.carrying_flag {
            let _ = self
                .team_game
                .drop_flag(carried, client.ps.origin, self.level_time_ms);
            effects.set_cs(CS_FLAGSTATUS, self.team_game.flag_status_configstring());
            self.events.push(NativeGameEvent::FlagEvent {
                client_num,
                team: carried,
                action: NativeFlagAction::Dropped,
            });
        }

        let leave = self.team_arena.on_player_leave_or_switch(
            client_num,
            client.ps.origin,
            self.level_time_ms,
        );
        if leave.dropped_white_flag.is_some()
            && let Some(cs) = self.team_arena.flag_status_configstring()
        {
            effects.set_cs(CS_FLAGSTATUS, cs);
        }

        effects.set_cs(CS_PLAYERS + client_num, String::new());
        effects.broadcast_cmd(format!(
            "print \"{}^7 disconnected\\n\"",
            client.userinfo.name
        ));
        self.update_ranks_and_exit_rules(&mut effects);
        effects
    }

    fn run_frame(&mut self, level_time_ms: i32) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        self.level_time_ms = level_time_ms;
        self.expire_temp_events();

        if self.ended.is_some() {
            return effects;
        }

        self.respawn_ready_players(&mut effects);
        self.expire_powerups_and_flags(&mut effects);
        self.step_client_timer_actions();
        self.respawn_ready_items();
        self.step_movers();
        self.step_ai_bots(&mut effects);
        self.step_missiles(&mut effects);
        self.step_team_arena_frame(&mut effects);
        self.step_bot_chat_frame(&mut effects);
        for client in self.slots.iter_mut().flatten() {
            if client.ps.external_event != 0 {
                client.cached_event = client.ps.external_event;
                client.cached_event_parm = client.ps.external_event_parm;
            } else if client.ps.entity_event_sequence < client.ps.event_sequence {
                let threshold = client.ps.event_sequence.wrapping_sub(MAX_PS_EVENTS);
                if client.ps.entity_event_sequence < threshold {
                    client.ps.entity_event_sequence = threshold;
                }
                let seq = client.ps.entity_event_sequence & (MAX_PS_EVENTS - 1);
                let idx = usize::try_from(seq).unwrap_or(0);
                let ev = client.ps.events.get(idx).copied().unwrap_or(0);
                let parm = client.ps.event_parms.get(idx).copied().unwrap_or(0);
                client.cached_event = ev | ((client.ps.entity_event_sequence & 3) << 8);
                client.cached_event_parm = parm;
                client.ps.entity_event_sequence = client.ps.entity_event_sequence.wrapping_add(1);
            }
        }
        self.update_ranks_and_exit_rules(&mut effects);
        effects
    }

    fn player_state(&self, client_num: usize) -> Option<&PlayerState> {
        self.slots
            .get(client_num)
            .and_then(Option::as_ref)
            .map(|c| &c.ps)
    }

    fn snapshot_entities(&self) -> Vec<NativeWorldEntity> {
        let mut out = Vec::new();
        let max_ents = usize::try_from(MAX_GENTITIES).unwrap_or(MAX_GENTITIES_USIZE);

        // 1. Active player & bot entities at `0..max_clients` (`BG_PlayerStateToEntityState`).
        for client in self.slots.iter().flatten() {
            if !client.in_world || client.team == Team::Spectator {
                continue;
            }
            out.push(player_snapshot_entity(client));
        }

        // 2. Active map pickup items at `max_clients..`.
        let mut next_ent_num = self.config.max_clients;
        for item in &self.items {
            if next_ent_num >= max_ents {
                break;
            }
            let ent_num = next_ent_num;
            next_ent_num += 1;
            if !item.inuse || (item.s.e_flags & EF_NODRAW) != 0 {
                continue;
            }
            let mut state = item.s;
            state.number = i32::try_from(ent_num).unwrap_or(0);
            state.e_type = ET_ITEM;
            state.origin = item.current_origin;
            state.pos.tr_base = item.current_origin;
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: item.mins,
                maxs: item.maxs,
                contents: 0,
                sv_flags: 0,
            });
        }

        // 3. Active brush triggers (`ET_PUSH_TRIGGER` / `ET_TELEPORT_TRIGGER`).
        self.append_trigger_snapshot_entities(&mut out, max_ents, &mut next_ent_num);

        // 4. Inline brush movers (`ET_MOVER`) and portal/mirror surfaces (`ET_PORTAL`).
        self.push_mover_and_portal_entities(&mut out, &mut next_ent_num, max_ents);

        // 5. Active in-flight missiles.
        for missile in &self.missiles {
            if next_ent_num >= max_ents {
                break;
            }
            let ent_num = next_ent_num;
            next_ent_num += 1;
            let mut state = missile.ent.s;
            state.number = i32::try_from(ent_num).unwrap_or(0);
            state.origin = missile.ent.current_origin;
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: [-4.0; 3],
                maxs: [4.0; 3],
                contents: 0,
                sv_flags: 0,
            });
        }

        // 5b. Active Team Arena entities (prox mines, obelisks, skulls, white flag).
        self.append_team_arena_snapshot_entities(&mut out, max_ents, &mut next_ent_num);

        // 6. Active transient event entities (`G_TempEntity` / `ET_EVENTS + event`).
        self.append_temp_event_snapshot_entities(max_ents, &mut out);
        out
    }

    fn initial_configstrings(&self) -> Vec<(usize, String)> {
        let mut entries = vec![
            (CS_GAME_VERSION, "baseq3-1".to_owned()),
            (CS_LEVEL_START_TIME, self.level_start_time_ms.to_string()),
            (CS_INTERMISSION, "0".to_owned()),
            (CS_SCORES1, SCORE_NOT_PRESENT.to_string()),
            (CS_SCORES2, SCORE_NOT_PRESENT.to_string()),
            (CS_ITEMS, self.items_configstring.clone()),
        ];
        if self.is_classic_ctf() && self.ctf_flags == CtfFlagsPresence::Present {
            entries.push((CS_FLAGSTATUS, self.team_game.flag_status_configstring()));
        } else if let Some(cs) = self.team_arena.flag_status_configstring() {
            entries.push((CS_FLAGSTATUS, cs));
        }
        for (slot, client) in self.slots.iter().enumerate() {
            if client.is_some()
                && let Some(cs) = self.build_player_cs(slot)
            {
                entries.push((CS_PLAYERS + slot, cs));
            }
        }
        entries
    }

    fn client_score(&self, client_num: usize) -> i32 {
        self.client_frags(client_num)
    }
}

// ============================================================================
// NativeLocalServer (Full Q3 Protocol 68/71 Server Powered by NativeGameBackend)
// ============================================================================

#[derive(Debug)]
struct NativeSlotExtra {
    netchan_queue: SvNetchanQueue,
    snapshot_history: ClientSnapshotHistory,
    has_sent_snapshot: bool,
}

impl NativeSlotExtra {
    fn new() -> Self {
        Self {
            netchan_queue: SvNetchanQueue::new(),
            snapshot_history: ClientSnapshotHistory::new(),
            has_sent_snapshot: false,
        }
    }

    fn reset(&mut self) {
        self.netchan_queue.clear();
        self.snapshot_history.clear();
        self.has_sent_snapshot = false;
    }
}

#[derive(Clone, Debug)]
struct NativeCvarMeta {
    canonical_name: String,
    flags: i32,
}

/// Complete in-process Quake III Arena multiplayer server powered 100% by
/// [`NativeGameBackend`] with zero QVM dependency.
///
/// Supports full Quake III Arena OOB handshakes (`getchallenge`, `getstatus`,
/// `getinfo`, `connect`), simultaneous Protocol 68 (Legacy XOR) and Protocol 71
/// (Modern checksum) cross-play clients, real `bg_pmove` physics, weapons,
/// pickups, jump pads, teleporters, AI bots, delta-compressed PVS snapshots,
/// and operator console commands (`sv_ccmds`).
#[derive(Debug)]
pub struct NativeLocalServer {
    state: ServerLifecycleState,
    map_name: String,
    checksum: i32,
    checksum_feed: i32,
    server_id: i32,
    time_ms: i32,
    snap_flag_server_bit: i32,
    game: NativeGameBackend,
    world: WorldSectorTree,
    configstrings: SvConfigStrings,
    baselines: Vec<EntityState>,
    active_entities: Vec<Option<NativeWorldEntity>>,
    cvars: HashMap<String, String>,
    cvar_meta: HashMap<String, NativeCvarMeta>,
    challenges: ChallengeTable,
    clients: Vec<SvClient>,
    client_extras: Vec<NativeSlotExtra>,
    timer: ServerFrameTimer,
    rate_limiter: AddressRateLimiter,
    snapshot_entities: SnapshotEntityPool,
    bans: Vec<ServerBan>,
    console_log: Vec<String>,
    pending_map_load: Option<MapCommandPlan>,
    config: LocalServerConfig,
    protocol_policy: ProtocolPolicy,
    local_host: Option<StatusPlayer>,
    voip: Option<ServerVoip>,
}

/// Spawn a 100%-native Rust Quake III Arena server ([`NativeLocalServer`])
/// directly from IBSP v46 map bytes without loading `vm/qagame.qvm`.
///
/// # Errors
///
/// Returns [`LocalServerError::InvalidMapName`] if `map_name` is empty, or
/// [`LocalServerError::ClipMap`] if `bsp_bytes` is not a valid IBSP v46 map.
pub fn spawn_native_local_server(
    map_name: &str,
    bsp_bytes: &[u8],
    config: LocalServerConfig,
    game_cfg: NativeGameConfig,
) -> Result<NativeLocalServer, LocalServerError> {
    NativeLocalServer::spawn_from_bsp_bytes(map_name, bsp_bytes, config, game_cfg)
}

impl NativeLocalServer {
    /// Spawn a native server from IBSP v46 bytes and [`NativeGameConfig`].
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError::InvalidMapName`] if `map_name` is empty, or
    /// [`LocalServerError::ClipMap`] if `bsp_bytes` fails IBSP v46 parsing.
    pub fn spawn_from_bsp_bytes(
        map_name: &str,
        bsp_bytes: &[u8],
        mut config: LocalServerConfig,
        mut game_cfg: NativeGameConfig,
    ) -> Result<Self, LocalServerError> {
        let trimmed = map_name.trim();
        if trimmed.is_empty() {
            return Err(LocalServerError::InvalidMapName);
        }

        let max_clients = config
            .max_clients
            .max(game_cfg.max_clients)
            .clamp(1, MAX_CLIENTS);
        config.max_clients = max_clients;
        config.sv_fps = config.sv_fps.max(1);
        trimmed.clone_into(&mut config.map_name);
        if config.hostname.is_empty() {
            DEFAULT_HOSTNAME.clone_into(&mut config.hostname);
        }
        if config.server_id == 0 {
            config.server_id = DEFAULT_SERVER_ID;
        }
        config.gametype = game_cfg.gametype;

        game_cfg.max_clients = max_clients;
        trimmed.clone_into(&mut game_cfg.map_name);

        let server_id = config.server_id;
        let checksum = i32::from_ne_bytes(md4::block_checksum(bsp_bytes).to_ne_bytes());
        let checksum_feed = compute_checksum_feed(checksum, server_id);

        let game = NativeGameBackend::from_bsp_bytes(bsp_bytes, game_cfg)?;

        let mut world = WorldSectorTree::new();
        if let Some(world_model) = game.clip_map().models.first() {
            world.clear_world(world_model.mins, world_model.maxs);
        } else {
            world.clear_world([-4096.0; 3], [4096.0; 3]);
        }

        let world_message = parse_worldspawn_message(&game.clip_map().entity_string);
        let challenge_cfg = ChallengeConfig {
            per_addr_limit: RateLimitSpec::disabled(),
            outbound_limit: RateLimitSpec::disabled(),
            ..ChallengeConfig::default()
        };
        let challenges = ChallengeTable::with_config(challenge_cfg, config.challenge_seed);
        let rate_limiter =
            AddressRateLimiter::new(config.oob_rate_burst, config.oob_rate_period_ms);

        let mut timer = ServerFrameTimer::with_start_svs_time(0);
        timer.set_fps(config.sv_fps);
        timer.set_timeout_secs(config.timeout_secs.max(0));
        timer.set_zombie_time_secs(config.zombie_time_secs.max(0));

        let clients = (0..max_clients).map(|_| SvClient::new()).collect();
        let client_extras = (0..max_clients).map(|_| NativeSlotExtra::new()).collect();
        let snapshot_entities = SnapshotEntityPool::for_max_clients(max_clients);

        let mut server = Self {
            state: ServerLifecycleState::Game,
            map_name: trimmed.to_owned(),
            checksum,
            checksum_feed,
            server_id,
            time_ms: 0,
            snap_flag_server_bit: 0,
            game,
            world,
            configstrings: SvConfigStrings::new(),
            baselines: vec![EntityState::default(); MAX_GENTITIES_USIZE],
            active_entities: vec![None; MAX_GENTITIES_USIZE],
            cvars: HashMap::new(),
            cvar_meta: HashMap::new(),
            challenges,
            clients,
            client_extras,
            timer,
            rate_limiter,
            snapshot_entities,
            bans: Vec::new(),
            console_log: Vec::new(),
            pending_map_load: None,
            config,
            protocol_policy: ProtocolPolicy::CrossPlay68And71,
            local_host: None,
            voip: Some(ServerVoip::new(max_clients, VoipMode::Enabled)),
        };

        server.seed_initial_cvars();
        let serverinfo = server.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard);
        let systeminfo = server.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
        let _ = server.configstrings.set(CS_SERVERINFO, &serverinfo);
        let _ = server.configstrings.set(CS_SYSTEMINFO, &systeminfo);
        if let Some(message) = world_message {
            let _ = server.configstrings.set(CS_MESSAGE, &message);
        }
        for (idx, val) in server.game.initial_configstrings() {
            let _ = server.configstrings.set(idx, &val);
        }

        // Auto-spawn configured AI bots into free client slots.
        let bot_count = server.game.config().bot_count;
        for bot_idx in 0..bot_count {
            let bot_name = DEFAULT_BOT_NAMES
                .get(bot_idx)
                .copied()
                .unwrap_or("ArenaBot");
            let _ = server.add_bot(bot_name);
        }

        server.sync_world_entities();
        server.capture_baselines();
        Ok(server)
    }

    /// Spawn a native server directly from a [`PakSet`] (`maps/<map_name>.bsp`)
    /// without loading `vm/qagame.qvm`.
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError`] if `map_name` is empty, missing from `paks`,
    /// or fails IBSP v46 parsing.
    pub fn spawn_from_pak_set(
        map_name: &str,
        paks: &PakSet,
        config: LocalServerConfig,
        game_cfg: NativeGameConfig,
    ) -> Result<Self, LocalServerError> {
        let trimmed = map_name.trim();
        if trimmed.is_empty() {
            return Err(LocalServerError::InvalidMapName);
        }
        let bsp_bytes = paks.load_bsp(trimmed)?;
        Self::spawn_from_bsp_bytes(trimmed, &bsp_bytes, config, game_cfg)
    }

    /// Configure the network protocol policy (default: [`ProtocolPolicy::CrossPlay68And71`]).
    pub const fn set_protocol_policy(&mut self, policy: ProtocolPolicy) {
        self.protocol_policy = policy;
    }

    /// Return the active [`ProtocolPolicy`].
    #[must_use]
    pub const fn protocol_policy(&self) -> ProtocolPolicy {
        self.protocol_policy
    }

    /// Register or clear the local listen-server host player for `infoResponse`
    /// client counts and `statusResponse` player lists (`dedicated == 0`).
    pub fn set_local_host_player(&mut self, host: Option<StatusPlayer>) {
        self.local_host = host;
    }

    /// Borrow the registered local listen-server host player, if any.
    #[must_use]
    pub const fn local_host_player(&self) -> Option<&StatusPlayer> {
        self.local_host.as_ref()
    }

    /// Update the live advertised server hostname (`sv_hostname`) and refresh `CS_SERVERINFO`.
    pub fn set_hostname(&mut self, hostname: &str) {
        let trimmed = hostname.trim();
        let next = if trimmed.is_empty() {
            DEFAULT_HOSTNAME
        } else {
            trimmed
        };
        if self.config.hostname == next {
            return;
        }
        next.clone_into(&mut self.config.hostname);
        self.seed_cvar("sv_hostname", next, CVAR_SERVERINFO | CVAR_ARCHIVE);
        self.refresh_serverinfo_configstring();
    }

    /// Update the live gametype (`g_gametype`) and refresh `CS_SERVERINFO`.
    pub fn set_gametype(&mut self, gametype: i32) {
        if self.config.gametype == gametype {
            return;
        }
        self.config.gametype = gametype;
        let gt = gametype.to_string();
        self.seed_cvar("g_gametype", &gt, CVAR_SERVERINFO | CVAR_LATCH);
        self.refresh_serverinfo_configstring();
    }

    /// Update the live `sv_pure` mode and refresh `CS_SYSTEMINFO`.
    pub fn set_pure_mode(&mut self, pure_mode: PureMode) {
        if self.config.pure_mode == pure_mode {
            return;
        }
        self.config.pure_mode = pure_mode;
        self.seed_cvar("sv_pure", pure_mode.as_cvar_str(), CVAR_SYSTEMINFO);
        let systeminfo = self.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
        let _ = self.configstrings.set(CS_SYSTEMINFO, &systeminfo);
    }

    /// Borrow the active server-side `VoIP` router when `sv_voip` is enabled.
    #[must_use]
    pub const fn voip(&self) -> Option<&ServerVoip> {
        self.voip.as_ref()
    }

    /// Mutably borrow the active server-side `VoIP` router when `sv_voip` is enabled.
    pub const fn voip_mut(&mut self) -> Option<&mut ServerVoip> {
        self.voip.as_mut()
    }

    /// Enable or disable server-side Protocol 71 `VoIP` (`sv_voip` / `sv_voipProtocol`)
    /// and refresh `CS_SYSTEMINFO`.
    pub fn set_voip_mode(&mut self, mode: VoipMode) {
        let max_clients = self.clients.len();
        match mode {
            VoipMode::Enabled => {
                if let Some(voip) = self.voip.as_mut() {
                    voip.set_mode(VoipMode::Enabled);
                } else {
                    self.voip = Some(ServerVoip::new(max_clients, VoipMode::Enabled));
                }
            }
            VoipMode::Disabled => {
                self.voip = None;
            }
        }
        let proto = self.voip.as_ref().map_or("", ServerVoip::protocol);
        self.seed_cvar("sv_voip", mode.as_cvar_str(), CVAR_LATCH);
        self.seed_cvar("sv_voipProtocol", proto, CVAR_SYSTEMINFO | CVAR_ROM);
        let systeminfo = self.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
        let _ = self.configstrings.set(CS_SYSTEMINFO, &systeminfo);
    }

    /// Update the optional join password (`g_password` / `g_needpass`) and refresh `CS_SERVERINFO`.
    pub fn set_password(&mut self, password: Option<String>) {
        let normalized = password.filter(|pw| !pw.is_empty() && !pw.eq_ignore_ascii_case("none"));
        if self.config.password == normalized {
            return;
        }
        self.config.password = normalized;
        let need_pass = if self.effective_password().is_some() {
            "1"
        } else {
            "0"
        };
        self.seed_cvar("g_needpass", need_pass, CVAR_SERVERINFO);
        self.refresh_serverinfo_configstring();
    }

    /// Update `g_forcerespawn` timeout in seconds on the native game backend.
    pub fn set_force_respawn_secs(&mut self, secs: i32) {
        self.game.set_force_respawn_secs(secs);
    }

    /// Update `pmove_fixed` and `pmove_msec` (`8..=33`) in `CS_SYSTEMINFO` and the native game
    /// backend, broadcasting `cs 1` to connected clients whenever the values change.
    pub fn set_pmove_params(&mut self, pmove_fixed: i32, pmove_msec: i32) {
        let fixed_norm = i32::from(pmove_fixed != 0);
        let msec_norm = pmove_msec.clamp(8, 33);
        self.game.set_pmove_params(fixed_norm, msec_norm);

        let fixed_str = fixed_norm.to_string();
        let msec_str = msec_norm.to_string();
        let unchanged = self.cvars.get("pmove_fixed").map(String::as_str)
            == Some(fixed_str.as_str())
            && self.cvars.get("pmove_msec").map(String::as_str) == Some(msec_str.as_str());
        if unchanged {
            return;
        }
        self.seed_cvar("pmove_fixed", &fixed_str, CVAR_SYSTEMINFO);
        self.seed_cvar("pmove_msec", &msec_str, CVAR_SYSTEMINFO);
        let systeminfo = self.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
        let _ = self.configstrings.set(CS_SYSTEMINFO, &systeminfo);
        for cs_cmd in format_configstring_commands(CS_SYSTEMINFO, &systeminfo) {
            self.broadcast_server_command(&cs_cmd);
        }
    }

    /// Update live match limit cvars (`fraglimit`, `timelimit`, `capturelimit`) in `CS_SERVERINFO`.
    pub fn set_game_limits(&mut self, fraglimit: i32, timelimit: i32, capturelimit: i32) {
        let frag_str = fraglimit.max(0).to_string();
        let time_str = timelimit.max(0).to_string();
        let cap_str = capturelimit.max(0).to_string();
        let unchanged = self.cvars.get("fraglimit").map(String::as_str) == Some(frag_str.as_str())
            && self.cvars.get("timelimit").map(String::as_str) == Some(time_str.as_str())
            && self.cvars.get("capturelimit").map(String::as_str) == Some(cap_str.as_str());
        if unchanged {
            return;
        }
        self.seed_cvar("fraglimit", &frag_str, CVAR_SERVERINFO);
        self.seed_cvar("timelimit", &time_str, CVAR_SERVERINFO);
        self.seed_cvar("capturelimit", &cap_str, CVAR_SERVERINFO);
        self.refresh_serverinfo_configstring();
    }

    /// Update the active mod directory (`fs_game`) advertised as `\game\<dir>` in `infoResponse`.
    pub fn set_fs_game(&mut self, fs_game: &str) {
        let trimmed = fs_game.trim();
        if self.cvars.get("fs_game").map(String::as_str) == Some(trimmed) {
            return;
        }
        self.seed_cvar("fs_game", trimmed, CVAR_SYSTEMINFO);
    }

    /// Enable authentic Quake III Arena bot chat from `paks`, registering any already-spawned
    /// AI bots and syncing `bot_nochat` / `bot_fastchat` server cvars.
    pub fn enable_bot_chat_from_paks(&mut self, paks: Arc<PakSet>) -> bool {
        self.sync_bot_chat_cvars();
        self.game.enable_bot_chat_from_paks(paks)
    }

    /// Configure `bot_nochat` ([`BotChatPolicy`]) and `bot_fastchat` ([`BotChatPace`]) on the
    /// server, updating both the server cvars and the underlying [`NativeGameBackend`].
    pub fn configure_bot_chat(&mut self, policy: BotChatPolicy, pace: BotChatPace) {
        let nochat = match policy {
            BotChatPolicy::Enabled => "0",
            BotChatPolicy::Muted => "1",
        };
        let fastchat = match pace {
            BotChatPace::Standard => "0",
            BotChatPace::Fast => "1",
        };
        self.seed_cvar("bot_nochat", nochat, 0);
        self.seed_cvar("bot_fastchat", fastchat, 0);
        self.game.configure_bot_chat(policy, pace);
    }

    /// Look up the current value of a server cvar (case-insensitive).
    #[must_use]
    pub fn cvar(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        let meta = self.cvar_meta.get(&lower)?;
        self.cvars.get(&meta.canonical_name).map(String::as_str)
    }

    /// Set or update a server cvar, refreshing `CS_SERVERINFO` / `CS_SYSTEMINFO` if flagged
    /// and syncing `bot_nochat` / `bot_fastchat` to [`ServerBotChat`].
    pub fn set_cvar(&mut self, name: &str, value: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        let flags = self.cvar_meta.get(&lower).map_or(0, |m| m.flags);
        self.seed_cvar(trimmed, value, flags);
        if (flags & CVAR_SERVERINFO) != 0 {
            self.refresh_serverinfo_configstring();
        }
        if (flags & CVAR_SYSTEMINFO) != 0 {
            let systeminfo = self.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
            let _ = self.configstrings.set(CS_SYSTEMINFO, &systeminfo);
        }
        if lower == "bot_nochat" || lower == "bot_fastchat" {
            self.sync_bot_chat_cvars();
        }
    }

    fn sync_bot_chat_cvars(&mut self) {
        let policy = if self
            .cvar("bot_nochat")
            .is_some_and(|val| parse_cvar_int(val) != 0)
        {
            BotChatPolicy::Muted
        } else {
            BotChatPolicy::Enabled
        };
        let pace = if self
            .cvar("bot_fastchat")
            .is_some_and(|val| parse_cvar_int(val) != 0)
        {
            BotChatPace::Fast
        } else {
            BotChatPace::Standard
        };
        self.game.configure_bot_chat(policy, pace);
    }

    fn refresh_serverinfo_configstring(&mut self) {
        let serverinfo = self.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard);
        let _ = self.configstrings.set(CS_SERVERINFO, &serverinfo);
    }

    /// Spawn an AI-controlled bot into the next free client slot (`SV_BotAllocateClient`).
    ///
    /// Returns the assigned client slot index, or `None` if all slots are occupied.
    pub fn add_bot(&mut self, name: &str) -> Option<usize> {
        let skill = self.game.config().bot_skill;
        self.add_bot_with_model_and_skill(name, "sarge", skill)
    }

    /// Spawn an AI-controlled bot with explicit character model and skill (`1.0..=5.0`).
    pub fn add_bot_with_model_and_skill(
        &mut self,
        name: &str,
        model: &str,
        skill: f32,
    ) -> Option<usize> {
        let slot = self.find_free_slot()?;
        let cleaned = clean_client_name(name);
        let eff_model = if model.trim().is_empty() {
            "sarge"
        } else {
            model.trim()
        };
        let clamped_skill = clamp_bot_skill(skill);
        let userinfo = format!(
            "\\name\\{cleaned}\\model\\{eff_model}\\headmodel\\{eff_model}\\team_model\\{eff_model}\\team_headmodel\\{eff_model}\\skill\\{clamped_skill}\\isbot\\1",
        );
        let bot_addr = NetAdr {
            kind: NetAdrType::Bot,
            ..NetAdr::default()
        };
        let svs_time = self.timer.svs_time();
        let userinfo_cfg = self.userinfo_config();

        if let Some(client) = self.clients.get_mut(slot) {
            client.connect(ConnectParams {
                addr: bot_addr,
                qport: 0,
                challenge: 0,
                userinfo: &userinfo,
                time_ms: svs_time,
                compat: ProtocolCompat::Modern,
            });
            client.update_userinfo_with_config(&userinfo, userinfo_cfg);
            client.enter_world(None);
        }

        let Ok(mut effects) =
            self.game
                .client_connect(slot, &userinfo, ConnectTiming::FirstTime, ClientType::Bot)
        else {
            if let Some(client) = self.clients.get_mut(slot) {
                *client = SvClient::new();
            }
            return None;
        };
        effects.extend_from(self.game.client_begin(slot));
        self.apply_side_effects(effects);
        self.sync_world_entities();
        Some(slot)
    }

    /// Dispatch a single incoming UDP or loopback datagram (`SV_PacketEvent`).
    pub fn handle_packet(
        &mut self,
        from: NetAdr,
        payload: &[u8],
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.state != ServerLifecycleState::Game {
            return Vec::new();
        }
        if is_oob_packet(payload) {
            return self.handle_oob_packet(from, payload, now_ms);
        }
        self.handle_connected_packet(from, payload)
    }

    /// Advance the server simulation by `dt_ms` milliseconds (`SV_Frame`).
    pub fn run_frame(&mut self, dt_ms: i32) -> Vec<OutboundDatagram> {
        let mut outbound = Vec::new();
        if self.state != ServerLifecycleState::Game {
            return outbound;
        }
        self.sync_bot_chat_cvars();

        for (slot, client) in self.clients.iter_mut().enumerate() {
            if client.state == ClientState::Active {
                let ping = client.calculate_ping();
                self.game.set_client_ping(slot, ping);
            }
        }

        let step = self.timer.advance(dt_ms);
        if step.ticks > 0 {
            for _ in 0..step.ticks {
                self.time_ms = self.time_ms.saturating_add(step.frame_msec);
                let effects = self.game.run_frame(self.time_ms);
                self.apply_side_effects(effects);
            }
            self.sync_world_entities();
        }

        self.check_timeouts(&mut outbound);
        self.send_client_messages(step.ticks, &mut outbound);
        outbound
    }

    /// Execute a server operator console command via [`crate::sv_ccmds`].
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError::ServerNotRunning`] if the server is dead or
    /// [`LocalServerError::Command`] if the command is invalid.
    pub fn execute_console_command(
        &mut self,
        cmd: &str,
        now_ms: i32,
    ) -> Result<Vec<String>, LocalServerError> {
        if self.state == ServerLifecycleState::Dead {
            return Err(LocalServerError::ServerNotRunning(self.state));
        }
        let summaries = self.build_client_summaries(now_ms);
        match dispatch_server_command(cmd, &summaries) {
            Ok(action) => Ok(self.apply_admin_action(action, &summaries)),
            Err(ServerCmdError::UnknownCommand(ref verb))
                if verb.eq_ignore_ascii_case("set")
                    || verb.eq_ignore_ascii_case("seta")
                    || verb.eq_ignore_ascii_case("sets") =>
            {
                let mut cmd_sys = CmdSystem::new();
                cmd_sys.tokenize_string(Some(cmd.as_bytes()));
                if cmd_sys.argc() < 3 {
                    return Err(LocalServerError::Command(ServerCmdError::MissingArgument {
                        command: verb.clone(),
                        usage: "set <variable> <value>",
                    }));
                }
                let key = String::from_utf8_lossy(cmd_sys.argv(1)).into_owned();
                let val = String::from_utf8_lossy(cmd_sys.argv(2)).into_owned();
                self.set_cvar(&key, &val);
                Ok(Vec::new())
            }
            Err(err) => Err(LocalServerError::Command(err)),
        }
    }

    /// Borrow the underlying [`NativeGameBackend`].
    #[must_use]
    pub const fn game(&self) -> &NativeGameBackend {
        &self.game
    }

    /// Mutably borrow the underlying [`NativeGameBackend`].
    #[must_use]
    pub fn game_mut(&mut self) -> &mut NativeGameBackend {
        &mut self.game
    }

    /// Number of currently occupied connected clients (humans + bots).
    #[must_use]
    pub fn connected_client_count(&self) -> usize {
        self.clients
            .iter()
            .filter(|cl| {
                matches!(
                    cl.state,
                    ClientState::Connected | ClientState::Primed | ClientState::Active
                )
            })
            .count()
    }

    /// Number of clients currently in [`ClientState::Active`].
    #[must_use]
    pub fn active_client_count(&self) -> usize {
        self.clients
            .iter()
            .filter(|cl| cl.state == ClientState::Active)
            .count()
    }

    /// Borrow client slot `slot`, if in bounds.
    #[must_use]
    pub fn client(&self, slot: usize) -> Option<&SvClient> {
        self.clients.get(slot)
    }

    /// Borrow all client slots.
    #[must_use]
    pub fn clients(&self) -> &[SvClient] {
        &self.clients
    }

    /// Current map simulation time in milliseconds (`sv.time`).
    #[must_use]
    pub const fn server_time(&self) -> i32 {
        self.time_ms
    }

    /// Current persistent server time in milliseconds (`svs.time`).
    #[must_use]
    pub const fn svs_time(&self) -> i32 {
        self.timer.svs_time()
    }

    /// Unique server instance identifier (`sv_serverid`).
    #[must_use]
    pub const fn server_id(&self) -> i32 {
        self.server_id
    }

    /// Pure-server checksum feed (`sv.checksumFeed`).
    #[must_use]
    pub const fn checksum_feed(&self) -> i32 {
        self.checksum_feed
    }

    /// Active server configuration.
    #[must_use]
    pub const fn config(&self) -> &LocalServerConfig {
        &self.config
    }

    /// Active map name.
    #[must_use]
    pub fn map_name(&self) -> &str {
        &self.map_name
    }

    /// MD4 checksum of the loaded BSP map.
    #[must_use]
    pub const fn map_checksum(&self) -> i32 {
        self.checksum
    }

    /// Current server lifecycle state.
    #[must_use]
    pub const fn lifecycle_state(&self) -> ServerLifecycleState {
        self.state
    }

    /// Borrow the server configstring table.
    #[must_use]
    pub const fn configstrings(&self) -> &SvConfigStrings {
        &self.configstrings
    }

    /// Borrow the loaded BSP collision map.
    #[must_use]
    pub const fn clip_map(&self) -> &ClipMap {
        self.game.clip_map()
    }

    /// Borrow entity baselines.
    #[must_use]
    pub fn baselines(&self) -> &[EntityState] {
        &self.baselines
    }

    /// Borrow captured console log lines.
    #[must_use]
    pub fn console_log(&self) -> &[String] {
        &self.console_log
    }

    // ------------------------------------------------------------------------
    // OOB Handling (Protocol 68 & 71 Cross-Play)
    // ------------------------------------------------------------------------

    fn handle_oob_packet(
        &mut self,
        from: NetAdr,
        payload: &[u8],
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        let Some(request) = parse_oob_packet(payload) else {
            return Vec::new();
        };
        match request {
            OobRequest::GetChallenge(args) => {
                if self.rate_limiter.check_address(from, now_ms) == RateDecision::Limited {
                    return Vec::new();
                }
                self.handle_get_challenge(from, &args, now_ms)
            }
            OobRequest::GetStatus(challenge) => {
                if self.rate_limiter.check_address(from, now_ms) == RateDecision::Limited {
                    return Vec::new();
                }
                self.handle_get_status(from, &challenge)
            }
            OobRequest::GetInfo(challenge) => {
                if self.rate_limiter.check_address(from, now_ms) == RateDecision::Limited {
                    return Vec::new();
                }
                self.handle_get_info(from, &challenge)
            }
            OobRequest::Connect(userinfo) => self.handle_connect(from, &userinfo, now_ms),
            OobRequest::Rcon { .. } | OobRequest::IpAuthorize | OobRequest::Unknown(_) => {
                Vec::new()
            }
        }
    }

    fn handle_get_challenge(
        &mut self,
        from: NetAdr,
        args: &str,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.config.gametype == GT_SINGLE_PLAYER {
            return Vec::new();
        }
        let client_challenge = args.split_whitespace().next().map_or(0, parse_cvar_int);
        let Ok(entry) = self
            .challenges
            .get_challenge(from, client_challenge, now_ms)
        else {
            return Vec::new();
        };
        let advertised_proto = match self.protocol_policy {
            ProtocolPolicy::Exact(proto) => proto,
            ProtocolPolicy::CrossPlay68And71 => self.config.protocol,
        };
        let body = ChallengeTable::format_challenge_response(&entry, advertised_proto);
        vec![OutboundDatagram {
            to: from,
            payload: format_oob_packet(&body),
        }]
    }

    fn handle_get_status(&self, from: NetAdr, challenge: &str) -> Vec<OutboundDatagram> {
        if self.config.gametype == GT_SINGLE_PLAYER {
            return Vec::new();
        }
        let server_info = self.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard);
        let mut players: Vec<StatusPlayer> =
            Vec::with_capacity(self.clients.len() + usize::from(self.local_host.is_some()));
        if let Some(host) = self.local_host.as_ref() {
            players.push(host.clone());
        }
        players.extend(
            self.clients
                .iter()
                .enumerate()
                .filter(|(_, cl)| {
                    matches!(
                        cl.state,
                        ClientState::Connected | ClientState::Primed | ClientState::Active
                    )
                })
                .map(|(slot, cl)| StatusPlayer {
                    score: self.game.client_score(slot),
                    ping: cl.ping,
                    name: cl.name.clone(),
                }),
        );
        let Some(payload) = format_status_response(&server_info, challenge, &players) else {
            return Vec::new();
        };
        vec![OutboundDatagram { to: from, payload }]
    }

    fn handle_get_info(&self, from: NetAdr, challenge: &str) -> Vec<OutboundDatagram> {
        if self.config.gametype == GT_SINGLE_PLAYER {
            return Vec::new();
        }
        let host_bonus = usize::from(self.local_host.is_some());
        let max_slots = self.clients.len();
        let connected = self
            .connected_client_count()
            .saturating_add(host_bonus)
            .min(max_slots);
        let humans = self
            .clients
            .iter()
            .filter(|cl| {
                matches!(
                    cl.state,
                    ClientState::Connected | ClientState::Primed | ClientState::Active
                ) && cl.addr.kind != NetAdrType::Bot
            })
            .count()
            .saturating_add(host_bonus)
            .min(max_slots);

        let game = self
            .cvars
            .get("fs_game")
            .map(|val| val.trim())
            .filter(|val| !val.is_empty())
            .map(ToOwned::to_owned);

        let info = ServerInfo {
            gamename: "Quake3Arena".to_owned(),
            protocol: self.config.protocol,
            hostname: self.config.hostname.clone(),
            mapname: self.map_name.clone(),
            clients: i32::try_from(connected).unwrap_or(i32::MAX),
            human_players: i32::try_from(humans).unwrap_or(i32::MAX),
            max_clients: i32::try_from(max_slots).unwrap_or(i32::MAX),
            gametype: self.config.gametype,
            pure: self.config.pure_mode.as_i32(),
            need_pass: i32::from(self.effective_password().is_some()),
            voip: self.voip.as_ref().and_then(ServerVoip::info_protocol),
            min_ping: 0,
            max_ping: 0,
            game,
        };
        let Some(payload) = format_info_response(&info, challenge) else {
            return Vec::new();
        };
        vec![OutboundDatagram { to: from, payload }]
    }

    fn negotiate_connect_protocol(
        &self,
        userinfo: &str,
    ) -> Result<(crate::sv_client::ConnectRequest, ProtocolCompat), String> {
        match self.protocol_policy {
            ProtocolPolicy::Exact(expected) => {
                let req = parse_connect_request(userinfo, expected).map_err(|e| e.to_string())?;
                let compat = if expected == PROTOCOL_LEGACY_68 {
                    ProtocolCompat::Legacy
                } else {
                    ProtocolCompat::Modern
                };
                Ok((req, compat))
            }
            ProtocolPolicy::CrossPlay68And71 => {
                if let Ok(req) = parse_connect_request(userinfo, PROTOCOL_LEGACY_68) {
                    return Ok((req, ProtocolCompat::Legacy));
                }
                if let Ok(req) = parse_connect_request(userinfo, PROTOCOL_MODERN_71) {
                    return Ok((req, ProtocolCompat::Modern));
                }
                Err(format!(
                    "Server uses protocol {PROTOCOL_LEGACY_68} or {PROTOCOL_MODERN_71}."
                ))
            }
        }
    }

    fn handle_connect(
        &mut self,
        from: NetAdr,
        userinfo: &str,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.is_banned(from) {
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nYou are banned from this server.\n"),
            }];
        }

        let (req, client_compat) = match self.negotiate_connect_protocol(userinfo) {
            Ok(pair) => pair,
            Err(err) => {
                return vec![OutboundDatagram {
                    to: from,
                    payload: format_oob_packet(&format!("print\n{err}\n")),
                }];
            }
        };

        if !from.is_local_address()
            && let Some(expected_pw) = self.effective_password()
            && req.password != expected_pw
        {
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nInvalid password\n"),
            }];
        }

        if !from.is_local_address() || req.challenge != 0 {
            match self
                .challenges
                .verify_challenge(from, req.challenge, now_ms)
            {
                Ok(_) => {}
                Err(ChallengeError::Refused) => return Vec::new(),
                Err(err) => {
                    return vec![OutboundDatagram {
                        to: from,
                        payload: format_oob_packet(&format!("print\n{err}\n")),
                    }];
                }
            }
        }

        let slot = self
            .find_reconnect_slot(from, req.qport)
            .or_else(|| self.find_free_slot());
        let Some(slot) = slot else {
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet(SERVER_FULL_PRINT),
            }];
        };

        let svs_time = self.timer.svs_time();
        let userinfo_cfg = self.userinfo_config();

        if let Some(client) = self.clients.get_mut(slot) {
            client.connect(ConnectParams {
                addr: from,
                qport: req.qport,
                challenge: req.challenge,
                userinfo: &req.userinfo,
                time_ms: svs_time,
                compat: client_compat,
            });
            client.update_userinfo_with_config(&req.userinfo, userinfo_cfg);
        }
        if let Some(extra) = self.client_extras.get_mut(slot) {
            extra.reset();
        }
        if let Some(voip) = self.voip.as_mut() {
            voip.reset_client(slot);
        }
        self.sync_client_voip_capability(slot, client_compat, &req.userinfo);

        match self.game.client_connect(
            slot,
            &req.userinfo,
            ConnectTiming::FirstTime,
            ClientType::Human,
        ) {
            Ok(effects) => self.apply_side_effects(effects),
            Err(denial) => {
                if let Some(client) = self.clients.get_mut(slot) {
                    *client = SvClient::new();
                }
                if let Some(extra) = self.client_extras.get_mut(slot) {
                    extra.reset();
                }
                if let Some(voip) = self.voip.as_mut() {
                    voip.reset_client(slot);
                }
                return vec![OutboundDatagram {
                    to: from,
                    payload: format_oob_packet(&format!("print\n{denial}\n")),
                }];
            }
        }

        let mut outbound = vec![OutboundDatagram {
            to: from,
            payload: format_oob_packet(&format!("connectResponse {}", req.challenge)),
        }];
        self.send_gamestate_to_slot(slot, &mut outbound);
        outbound
    }

    fn send_gamestate_to_slot(&mut self, slot: usize, outbound: &mut Vec<OutboundDatagram>) {
        let Ok(slot_i32) = i32::try_from(slot) else {
            return;
        };
        let owned_cs: Vec<(usize, String)> = self
            .configstrings
            .non_empty_entries()
            .into_iter()
            .map(|(idx, val)| (idx, val.to_owned()))
            .collect();
        let cs_refs: Vec<(usize, &str)> = owned_cs
            .iter()
            .map(|(idx, val)| (*idx, val.as_str()))
            .collect();
        let baselines = self.baselines.clone();
        let checksum_feed = self.checksum_feed;
        let svs_time = self.timer.svs_time();

        let Some(client) = self.clients.get_mut(slot) else {
            return;
        };
        let Ok(mut gamestate_bytes) =
            client.write_gamestate_message(&cs_refs, &baselines, slot_i32, checksum_feed)
        else {
            return;
        };

        if client.netchan.compat {
            sv_netchan_encode(
                &mut gamestate_bytes,
                client.netchan.challenge,
                client.netchan.outgoing_sequence,
                &client.last_client_command_string,
            );
        }

        let mut sink = |_sock: NetSrc, data: &[u8], to: NetAdr| {
            outbound.push(OutboundDatagram {
                to,
                payload: data.to_vec(),
            });
        };
        if client
            .netchan
            .transmit(gamestate_bytes.len(), &gamestate_bytes, svs_time, &mut sink)
            .is_ok()
        {
            while client.netchan.unsent_fragments {
                client.netchan.transmit_next_fragment(svs_time, &mut sink);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Connected Client Packet Handling
    // ------------------------------------------------------------------------

    fn handle_connected_packet(&mut self, from: NetAdr, payload: &[u8]) -> Vec<OutboundDatagram> {
        if payload.len() < 6 {
            return Vec::new();
        }
        let qport = i32::from(u16::from_le_bytes([payload[4], payload[5]]));
        let Some(slot) = self.find_connected_client_slot(from, qport) else {
            return Vec::new();
        };

        if let Some(client) = self.clients.get_mut(slot)
            && client.netchan.remote_address.port != from.port
        {
            client.netchan.remote_address.port = from.port;
            client.addr.port = from.port;
        }

        let mut msg = Msg::from_packet(payload, MAX_MSGLEN);
        let processed = {
            let Some(client) = self.clients.get_mut(slot) else {
                return Vec::new();
            };
            let reliable_commands = client.reliable_commands.clone();
            SvNetchanQueue::process_incoming(&mut client.netchan, &mut msg, |ack| {
                let idx = usize::try_from(ack & RELIABLE_COMMAND_MASK).unwrap_or(0);
                reliable_commands.get(idx).cloned().unwrap_or_default()
            })
        };
        if !processed {
            return Vec::new();
        }
        if self
            .clients
            .get(slot)
            .is_none_or(|cl| cl.state == ClientState::Zombie)
        {
            return Vec::new();
        }

        let readcount = usize::try_from(msg.readcount().max(0)).unwrap_or(0);
        let cursize = usize::try_from(msg.cursize().max(0))
            .unwrap_or(0)
            .min(msg.data().len());
        let Some(body) = msg.data().get(readcount..cursize) else {
            return Vec::new();
        };

        let svs_time = self.timer.svs_time();
        let outcome = {
            let Some(client) = self.clients.get_mut(slot) else {
                return Vec::new();
            };
            match client.parse_client_message_at(body, svs_time) {
                Ok(parsed) => {
                    client.timeout_count = 0;
                    parsed
                }
                Err(ClientParseError::LostClientCommands { .. }) => {
                    let mut outbound = Vec::new();
                    self.drop_client_slot(slot, "Lost reliable commands", &mut outbound);
                    return outbound;
                }
                Err(_) => return Vec::new(),
            }
        };

        if outcome.move_mode.is_some()
            && let Some(extra) = self.client_extras.get_mut(slot)
        {
            extra
                .snapshot_history
                .acknowledge(outcome.message_acknowledge, svs_time);
        }

        let mut outbound = Vec::new();
        for (_seq, text) in &outcome.client_commands {
            self.execute_client_command(slot, text, &mut outbound);
            if self
                .clients
                .get(slot)
                .is_none_or(|cl| matches!(cl.state, ClientState::Free | ClientState::Zombie))
            {
                return outbound;
            }
        }

        if outcome.server_id != self.server_id {
            let gs_msg_num = self
                .clients
                .get(slot)
                .map_or(-1, |cl| cl.gamestate_message_num);
            if outcome.message_acknowledge >= gs_msg_num {
                self.send_gamestate_to_slot(slot, &mut outbound);
            }
            return outbound;
        }

        if !outcome.voip_packets.is_empty() {
            self.route_client_voip_packets(slot, &outcome.voip_packets);
        }

        self.handle_client_moves_and_enter_world(slot, &outcome);
        outbound
    }

    fn handle_client_moves_and_enter_world(
        &mut self,
        slot: usize,
        outcome: &crate::sv_client::ClientPacketOutcome,
    ) {
        let is_primed = self
            .clients
            .get(slot)
            .is_some_and(|cl| cl.state == ClientState::Primed);
        let gamestate_acked = self.clients.get(slot).is_some_and(|cl| {
            cl.gamestate_message_num > 0 && outcome.message_acknowledge >= cl.gamestate_message_num
        });
        if is_primed && (outcome.move_mode.is_some() || gamestate_acked) {
            // Never let a stale pre-active client timestamp (e.g. from before `CL_FirstSnapshot`)
            // poison `client.last_usercmd.server_time` above the server's clock domain.
            let first_cmd = outcome.usercmds.first().copied().map(|mut cmd| {
                if cmd.server_time > self.time_ms {
                    cmd.server_time = self.time_ms;
                }
                cmd
            });
            if let Some(client) = self.clients.get_mut(slot) {
                client.enter_world(first_cmd);
            }
            if let Some(extra) = self.client_extras.get_mut(slot) {
                extra.has_sent_snapshot = false;
                extra.snapshot_history.clear();
            }
            let effects = self.game.client_begin(slot);
            self.apply_side_effects(effects);
            self.sync_world_entities();
        }

        // Never allow an out-of-domain client timestamp (e.g. pre-FirstSnapshot `cls.realtime`)
        // to push `client.last_usercmd.server_time` far ahead of `self.time_ms`.
        let max_valid_cmd_time = self.time_ms.saturating_add(200);
        let awaiting_first_snapshot = self
            .client_extras
            .get(slot)
            .is_some_and(|extra| !extra.has_sent_snapshot);
        if let Some(client) = self.clients.get_mut(slot)
            && client.last_usercmd.server_time > max_valid_cmd_time
        {
            client.last_usercmd.server_time = if is_primed || awaiting_first_snapshot {
                self.time_ms
            } else {
                max_valid_cmd_time
            };
        }

        // Authentic `SV_UserMove` (`code/server/sv_client.c:1787`): execute incoming
        // `new_usercmds` immediately via `SV_ClientThink` rather than buffering up to 50ms
        // until the next `sv_fps` tick.
        let is_active_human = self
            .clients
            .get(slot)
            .is_some_and(|cl| cl.state == ClientState::Active && cl.addr.kind != NetAdrType::Bot);
        if is_active_human && !outcome.new_usercmds.is_empty() {
            let mut ran_think = false;
            for &raw_cmd in &outcome.new_usercmds {
                // Skip out-of-domain pre-active cmds generated before `CL_FirstSnapshot`.
                if (is_primed || awaiting_first_snapshot)
                    && raw_cmd.server_time > max_valid_cmd_time
                {
                    continue;
                }
                let mut cmd = raw_cmd;
                if cmd.server_time > max_valid_cmd_time {
                    cmd.server_time = max_valid_cmd_time;
                }
                if let Some(client) = self.clients.get_mut(slot) {
                    client.last_usercmd = cmd;
                }
                let effects = self.game.client_think(slot, cmd);
                self.apply_side_effects(effects);
                ran_think = true;
            }
            if ran_think {
                self.sync_world_entities();
            }
        }
    }

    fn execute_client_command(
        &mut self,
        slot: usize,
        command_text: &str,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let mut cmd_sys = CmdSystem::new();
        cmd_sys.tokenize_string(Some(command_text.as_bytes()));
        if cmd_sys.argc() == 0 {
            return;
        }
        let verb = String::from_utf8_lossy(cmd_sys.argv(0)).into_owned();
        if verb.eq_ignore_ascii_case("userinfo") {
            let new_info = String::from_utf8_lossy(cmd_sys.argv(1)).into_owned();
            let userinfo_cfg = self.userinfo_config();
            let compat = if let Some(client) = self.clients.get_mut(slot) {
                client.update_userinfo_with_config(&new_info, userinfo_cfg);
                if client.netchan.compat {
                    ProtocolCompat::Legacy
                } else {
                    ProtocolCompat::Modern
                }
            } else {
                ProtocolCompat::Legacy
            };
            self.sync_client_voip_capability(slot, compat, &new_info);
            let effects = self.game.client_userinfo_changed(slot, &new_info);
            self.apply_side_effects(effects);
        } else if verb.eq_ignore_ascii_case("voip") {
            let sub = String::from_utf8_lossy(cmd_sys.argv(1)).into_owned();
            let arg = String::from_utf8_lossy(cmd_sys.argv(2)).into_owned();
            if let Some(voip) = self.voip.as_mut() {
                if arg.is_empty() {
                    voip.handle_voip_command(slot, &[sub.as_str()]);
                } else {
                    voip.handle_voip_command(slot, &[sub.as_str(), arg.as_str()]);
                }
            }
        } else if verb.eq_ignore_ascii_case("disconnect") {
            self.drop_client_slot(slot, "disconnected", outbound);
        } else if verb.eq_ignore_ascii_case("cp") {
            if let Some(client) = self.clients.get_mut(slot) {
                client.got_cp = true;
                client.pure_authentic = 1;
            }
        } else if verb.eq_ignore_ascii_case("vdr") {
            if let Some(client) = self.clients.get_mut(slot) {
                client.got_cp = false;
                client.pure_authentic = 0;
            }
        } else {
            let effects = self
                .game
                .client_command(slot, command_text, self.config.allow_cheats);
            self.apply_side_effects(effects);
            self.sync_world_entities();
        }
    }

    fn sync_world_entities(&mut self) {
        let exported = self.game.snapshot_entities();
        let mut seen = vec![false; MAX_GENTITIES_USIZE];
        let cm = self.game.clip_map();

        for mut ent in exported {
            if ent.number >= MAX_GENTITIES_USIZE {
                continue;
            }
            seen[ent.number] = true;
            if let Some(sv_ent) = self.world.entities.get_mut(ent.number) {
                sv_ent.origin = ent.state.origin;
                sv_ent.angles = ent.state.angles;
                sv_ent.mins = ent.mins;
                sv_ent.maxs = ent.maxs;
                sv_ent.contents = ent.contents;
                sv_ent.sv_flags = ent.sv_flags;
                sv_ent.bmodel = ent.state.solid == SOLID_BMODEL;
                sv_ent.model_index = ent.state.modelindex;
            }
            self.world.link_entity(cm, ent.number);
            if let Some(sv_ent) = self.world.entities.get(ent.number) {
                ent.state.solid = sv_ent.encoded_solid;
            }
            if let Some(slot) = self.active_entities.get_mut(ent.number) {
                *slot = Some(ent);
            }
        }

        for (ent_num, present) in seen.iter().enumerate() {
            if !present && self.active_entities[ent_num].is_some() {
                self.world.unlink_entity(ent_num);
                self.active_entities[ent_num] = None;
            }
        }
    }

    fn capture_baselines(&mut self) {
        self.baselines.fill(EntityState::default());
        for (ent_num, active) in self.active_entities.iter().enumerate() {
            if let Some(ent) = active {
                self.baselines[ent_num] = ent.state;
                if let Some(sv_ent) = self.world.entities.get_mut(ent_num) {
                    sv_ent.baseline = ent.state;
                }
            }
        }
    }

    fn apply_side_effects(&mut self, mut effects: NativeGameSideEffects) {
        self.console_log.append(&mut effects.prints);
        for (idx, value) in effects.changed_configstrings {
            if let Ok(true) = self.configstrings.set(idx, &value) {
                for cs_cmd in format_configstring_commands(idx, &value) {
                    self.broadcast_server_command(&cs_cmd);
                }
            }
        }
        for (target, cmd) in effects.server_commands {
            self.send_server_command_to_target(target, &cmd);
        }
    }

    // ------------------------------------------------------------------------
    // Timeouts & Snapshot Transmission
    // ------------------------------------------------------------------------

    fn check_timeouts(&mut self, outbound: &mut Vec<OutboundDatagram>) {
        let svs_time = self.timer.svs_time();
        let zombie_timeout_ms = self.timer.zombie_time_secs().saturating_mul(1000);
        let mut timed_out_slots = Vec::new();

        for (slot, client) in self.clients.iter_mut().enumerate() {
            match client.state {
                ClientState::Free => {}
                ClientState::Zombie => {
                    if client.check_zombie_expiry(svs_time, zombie_timeout_ms) {
                        if let Some(extra) = self.client_extras.get_mut(slot) {
                            extra.reset();
                        }
                        if let Some(voip) = self.voip.as_mut() {
                            voip.reset_client(slot);
                        }
                    }
                }
                ClientState::Connected | ClientState::Primed | ClientState::Active => {
                    if client.addr.kind == NetAdrType::Bot {
                        continue;
                    }
                    let status = self.timer.check_client_timeout(
                        &mut client.last_packet_time,
                        &mut client.timeout_count,
                    );
                    if status == TimeoutStatus::TimedOut {
                        timed_out_slots.push(slot);
                    }
                }
            }
        }

        for slot in timed_out_slots {
            self.drop_client_slot(slot, "Timed out", outbound);
        }
    }

    fn send_client_messages(&mut self, _ticks: u32, outbound: &mut Vec<OutboundDatagram>) {
        let svs_time = self.timer.svs_time();
        let slot_count = self.clients.len();
        for slot in 0..slot_count {
            self.flush_client_netchan_queue(slot, svs_time, outbound);

            let should_send = {
                let Some(client) = self.clients.get(slot) else {
                    continue;
                };
                let Some(extra) = self.client_extras.get(slot) else {
                    continue;
                };
                if client.state != ClientState::Active || client.addr.kind == NetAdrType::Bot {
                    continue;
                }
                if client.netchan.unsent_fragments || !extra.netchan_queue.is_empty() {
                    false
                } else if !extra.has_sent_snapshot {
                    true
                } else {
                    svs_time.saturating_sub(client.last_snapshot_time) >= client.snapshot_msec
                }
            };
            if should_send {
                self.send_snapshot_to_slot(slot, outbound);
            }
        }
    }

    fn send_snapshot_to_slot(&mut self, slot: usize, outbound: &mut Vec<OutboundDatagram>) {
        let svs_time = self.timer.svs_time();
        let snap_flags = self.compute_snap_flags(slot);
        let snapshot = self.build_snapshot_for_slot(slot, snap_flags);
        let entity_slice = self.snapshot_entities.push_entities(&snapshot.entities);

        let outgoing_seq = self
            .clients
            .get(slot)
            .map_or(1, |cl| cl.netchan.outgoing_sequence);
        let (old_snapshot, last_frame) = self.resolve_delta_base(slot, outgoing_seq);

        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();

        let last_client_cmd_str = {
            let Some(client) = self.clients.get_mut(slot) else {
                return;
            };
            msg.write_long(client.last_client_command);
            client.write_server_commands_to_msg(&mut msg);
            client.last_client_command_string.clone()
        };

        write_snapshot_to_msg(
            &mut msg,
            old_snapshot.as_ref(),
            &snapshot,
            last_frame,
            &self.baselines,
        );

        if let Some(voip) = self.voip.as_mut() {
            let _ = voip.write_queued_to_msg(slot, &mut msg);
        }

        let message_size = msg.cursize();
        if let Some(client) = self.clients.get_mut(slot) {
            client.record_sent_frame(outgoing_seq, snapshot.clone(), svs_time, message_size);
            client.last_snapshot_time = svs_time;
            client.rate_delayed = false;
        }
        if let Some(extra) = self.client_extras.get_mut(slot) {
            extra.snapshot_history.record(SnapshotHistoryEntry {
                sequence: outgoing_seq,
                snapshot,
                entity_slice,
                sent_time_ms: svs_time,
                ack_time_ms: None,
                message_size,
            });
            extra.has_sent_snapshot = true;
        }

        let _ = self.transmit_msg_to_slot(slot, &msg, &last_client_cmd_str, svs_time, outbound);
    }

    fn build_snapshot_for_slot(&self, slot: usize, snap_flags: i32) -> ClientSnapshot {
        let cm = self.game.clip_map();
        let slot_i32 = i32::try_from(slot).unwrap_or(0);
        let ps = self
            .game
            .player_state(slot)
            .copied()
            .unwrap_or_else(|| PlayerState {
                client_num: slot_i32,
                ..PlayerState::default()
            });

        let inputs: Vec<crate::sv_snapshot::SnapshotEntityInput<'_>> = self
            .active_entities
            .iter()
            .enumerate()
            .filter_map(|(ent_num, maybe_ent)| {
                let ent = maybe_ent.as_ref()?;
                let sv_ent = self.world.entities.get(ent_num)?;
                if !sv_ent.linked {
                    return None;
                }
                Some(crate::sv_snapshot::SnapshotEntityInput {
                    number: ent_num,
                    state: &ent.state,
                    sv_ent,
                    single_client: 0,
                    sv_flags: ent.sv_flags,
                })
            })
            .collect();

        build_client_snapshot(cm, ps, &inputs, self.time_ms, snap_flags)
    }

    fn resolve_delta_base(&self, slot: usize, outgoing_seq: i32) -> (Option<ClientSnapshot>, i32) {
        let Some(client) = self.clients.get(slot) else {
            return (None, 0);
        };
        if client.state != ClientState::Active || client.delta_message <= 0 {
            return (None, 0);
        }
        let delta_offset = outgoing_seq.wrapping_sub(client.delta_message);
        if delta_offset <= 0 || delta_offset >= (PACKET_BACKUP_I32 - 3) {
            return (None, 0);
        }
        let Some(entry) = self
            .client_extras
            .get(slot)
            .and_then(|extra| extra.snapshot_history.get(client.delta_message))
        else {
            return (None, 0);
        };
        if !self.snapshot_entities.is_slice_valid(entry.entity_slice) {
            return (None, 0);
        }
        (Some(entry.snapshot.clone()), delta_offset)
    }

    fn compute_snap_flags(&self, slot: usize) -> i32 {
        let mut flags = self.snap_flag_server_bit;
        if let Some(client) = self.clients.get(slot) {
            if client.rate_delayed {
                flags |= SNAPFLAG_RATE_DELAYED;
            }
            if client.state != ClientState::Active {
                flags |= SNAPFLAG_NOT_ACTIVE;
            }
        }
        flags
    }

    fn transmit_msg_to_slot(
        &mut self,
        slot: usize,
        msg: &Msg,
        last_client_cmd: &str,
        now_ms: i32,
        outbound: &mut Vec<OutboundDatagram>,
    ) -> Result<(), NetChanError> {
        let (Some(client), Some(extra)) =
            (self.clients.get_mut(slot), self.client_extras.get_mut(slot))
        else {
            return Ok(());
        };
        let mut sink = |_sock: NetSrc, data: &[u8], to: NetAdr| {
            outbound.push(OutboundDatagram {
                to,
                payload: data.to_vec(),
            });
        };
        extra.netchan_queue.transmit(
            &mut client.netchan,
            msg,
            last_client_cmd,
            now_ms,
            &mut sink,
        )?;
        while client.netchan.unsent_fragments {
            let _ = extra.netchan_queue.transmit_next_fragment(
                &mut client.netchan,
                now_ms,
                &mut sink,
            )?;
        }
        Ok(())
    }

    fn flush_client_netchan_queue(
        &mut self,
        slot: usize,
        now_ms: i32,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let (Some(client), Some(extra)) =
            (self.clients.get_mut(slot), self.client_extras.get_mut(slot))
        else {
            return;
        };
        let mut sink = |_sock: NetSrc, data: &[u8], to: NetAdr| {
            outbound.push(OutboundDatagram {
                to,
                payload: data.to_vec(),
            });
        };
        while client.netchan.unsent_fragments || !extra.netchan_queue.is_empty() {
            match extra
                .netchan_queue
                .transmit_next_fragment(&mut client.netchan, now_ms, &mut sink)
            {
                Ok(true) => {}
                Ok(false) | Err(_) => break,
            }
        }
    }

    fn drop_client_slot(
        &mut self,
        slot: usize,
        reason: &str,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let Some((state, addr)) = self.clients.get(slot).map(|cl| (cl.state, cl.addr)) else {
            return;
        };
        if matches!(state, ClientState::Free | ClientState::Zombie) {
            return;
        }

        let effects = self.game.client_disconnect(slot);
        self.apply_side_effects(effects);
        self.sync_world_entities();
        let _ = self.challenges.remove_addr(addr);
        if let Some(voip) = self.voip.as_mut() {
            voip.reset_client(slot);
        }

        let svs_time = self.timer.svs_time();
        let last_cmd_str = if let Some(client) = self.clients.get_mut(slot) {
            client.drop_client(reason, svs_time);
            client.last_client_command_string.clone()
        } else {
            String::new()
        };

        if addr.kind != NetAdrType::Bot {
            let mut msg = Msg::new(MAX_MSGLEN);
            msg.bitstream();
            if let Some(client) = self.clients.get_mut(slot) {
                msg.write_long(client.last_client_command);
                client.write_server_commands_to_msg(&mut msg);
            }
            let _ = self.transmit_msg_to_slot(slot, &msg, &last_cmd_str, svs_time, outbound);
        }
    }

    fn broadcast_server_command(&mut self, cmd: &str) {
        for client in &mut self.clients {
            if matches!(client.state, ClientState::Primed | ClientState::Active)
                && client.addr.kind != NetAdrType::Bot
            {
                let _ = client.add_server_command(cmd);
            }
        }
    }

    fn send_server_command_to_target(&mut self, client_num: i32, cmd: &str) {
        if client_num < 0 {
            self.broadcast_server_command(cmd);
        } else if let Ok(slot) = usize::try_from(client_num)
            && let Some(client) = self.clients.get_mut(slot)
            && matches!(client.state, ClientState::Primed | ClientState::Active)
            && client.addr.kind != NetAdrType::Bot
        {
            let _ = client.add_server_command(cmd);
        }
    }

    // ------------------------------------------------------------------------
    // Console Commands & Cvars
    // ------------------------------------------------------------------------

    fn build_client_summaries(&self, now_ms: i32) -> Vec<ClientSlotSummary> {
        let ref_time = self.timer.svs_time().max(now_ms);
        self.clients
            .iter()
            .enumerate()
            .map(|(slot, cl)| ClientSlotSummary {
                slot,
                state: to_slot_state(cl.state),
                name: cl.name.clone(),
                score: self.game.client_score(slot),
                ping: cl.ping,
                last_msg_ms: ref_time.saturating_sub(cl.last_packet_time).max(0),
                address: cl.addr,
                qport: cl.netchan.qport,
                rate: cl.rate,
                userinfo: cl.userinfo.clone(),
            })
            .collect()
    }

    fn apply_admin_action(
        &mut self,
        action: ServerAdminAction,
        summaries: &[ClientSlotSummary],
    ) -> Vec<String> {
        match action {
            ServerAdminAction::Status => format_status_table(&self.map_name, summaries)
                .lines()
                .map(str::to_owned)
                .collect(),
            ServerAdminAction::ServerInfo => {
                let info = self.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard);
                let mut lines = vec!["Server info settings:".to_owned()];
                lines.extend(info_print(info.as_bytes()).lines().map(str::to_owned));
                lines
            }
            ServerAdminAction::SystemInfo => {
                let info = self.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
                let mut lines = vec!["System info settings:".to_owned()];
                lines.extend(info_print(info.as_bytes()).lines().map(str::to_owned));
                lines
            }
            ServerAdminAction::DumpUser { userinfo, .. } => format_dump_user(&userinfo)
                .lines()
                .map(str::to_owned)
                .collect(),
            ServerAdminAction::Say { message } => {
                let formatted = format_console_say(&message);
                self.broadcast_server_command(&format!("chat \"{formatted}\""));
                vec![formatted]
            }
            ServerAdminAction::Tell {
                slot,
                target_name,
                message,
            } => {
                let formatted = format_console_tell(&message);
                if let Ok(slot_i32) = i32::try_from(slot) {
                    self.send_server_command_to_target(slot_i32, &format!("chat \"{formatted}\""));
                }
                vec![format!("tell {target_name} ({slot}): {formatted}")]
            }
            ServerAdminAction::KickClient { slot, name, reason } => {
                let mut ignored = Vec::new();
                self.drop_client_slot(slot, &reason, &mut ignored);
                vec![format!("{name} {reason}")]
            }
            ServerAdminAction::KickAll { slots, reason }
            | ServerAdminAction::KickBots { slots, reason } => {
                let mut lines = Vec::new();
                let mut ignored = Vec::new();
                for slot in slots {
                    let name = self
                        .clients
                        .get(slot)
                        .map_or_else(|| format!("slot {slot}"), |cl| cl.name.clone());
                    self.drop_client_slot(slot, &reason, &mut ignored);
                    lines.push(format!("{name} {reason}"));
                }
                lines
            }
            ServerAdminAction::BanAddress {
                address,
                subnet,
                kind,
            } => {
                if self.bans.len() < SERVER_MAXBANS {
                    self.bans.push(ServerBan {
                        address,
                        subnet,
                        kind,
                    });
                }
                let verb = match kind {
                    BanKind::Ban => "Banned",
                    BanKind::Exception => "Excepted",
                };
                vec![format!("{verb} {}/{subnet}", address.adr_to_string())]
            }
            ServerAdminAction::Heartbeat => {
                self.timer.force_heartbeat();
                vec!["Heartbeat scheduled.".to_owned()]
            }
            ServerAdminAction::MapRestart { delay_seconds } => {
                self.apply_map_restart(delay_seconds)
            }
            ServerAdminAction::KillServer => self.apply_kill_server(),
            ServerAdminAction::LoadMap(plan) => {
                let summary = format!(
                    "Map load planned: {} ({})",
                    plan.map_name,
                    plan.mode.as_str()
                );
                self.pending_map_load = Some(plan);
                vec![summary]
            }
        }
    }

    fn apply_map_restart(&mut self, delay_seconds: i32) -> Vec<String> {
        self.snap_flag_server_bit ^= SNAPFLAG_SERVERCOUNT;
        if delay_seconds == 0 {
            self.timer.reset_map_time();
            self.time_ms = 0;
            self.game.reload_entities_for_gametype(self.config.gametype);
            let _ = self
                .configstrings
                .set(CS_ITEMS, &self.game.items_configstring);
            self.snapshot_entities.clear();
            for extra in &mut self.client_extras {
                extra.snapshot_history.clear();
                extra.has_sent_snapshot = false;
            }
            for client in &mut self.clients {
                if client.state == ClientState::Active {
                    client.delta_message = -1;
                    client.last_snapshot_time = 0;
                    client.last_usercmd = UserCmd::default();
                }
            }
            let effects = self.game.reset_for_restart(0);
            self.apply_side_effects(effects);
            self.sync_world_entities();
            self.broadcast_server_command("map_restart");
        }
        vec![format!("Map restart scheduled in {delay_seconds}s.")]
    }

    fn apply_kill_server(&mut self) -> Vec<String> {
        let mut ignored = Vec::new();
        let count = self.clients.len();
        for slot in 0..count {
            self.drop_client_slot(slot, "Server was killed", &mut ignored);
        }
        self.configstrings.clear();
        self.state = ServerLifecycleState::Dead;
        vec!["Server killed.".to_owned()]
    }

    fn seed_initial_cvars(&mut self) {
        let max_clients_str = self.config.max_clients.to_string();
        let gametype_str = self.config.gametype.to_string();
        let protocol_str = self.config.protocol.to_string();
        let frag_str = self.game.config().frag_limit.to_string();
        let time_str = self.game.config().time_limit_minutes.to_string();
        let fps_str = self.config.sv_fps.to_string();
        let server_id_str = self.server_id.to_string();
        let checksum_str = self.checksum.to_string();
        let need_pass = if self.effective_password().is_some() {
            "1"
        } else {
            "0"
        };
        let hostname = self.config.hostname.clone();
        let map_name = self.map_name.clone();
        let cheats_str = self.config.allow_cheats.as_cvar_str();
        let pure_str = self.config.pure_mode.as_cvar_str();

        self.seed_cvar("capturelimit", "8", CVAR_SERVERINFO);
        self.seed_cvar("dmflags", "0", CVAR_SERVERINFO);
        self.seed_cvar("fraglimit", &frag_str, CVAR_SERVERINFO);
        self.seed_cvar("gamename", "Quake3Arena", CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("protocol", &protocol_str, CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("timelimit", &time_str, CVAR_SERVERINFO);
        self.seed_cvar("version", "ioquake3-rs 1.36", CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("g_gametype", &gametype_str, CVAR_SERVERINFO | CVAR_LATCH);
        self.seed_cvar("mapname", &map_name, CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("sv_hostname", &hostname, CVAR_SERVERINFO | CVAR_ARCHIVE);
        self.seed_cvar(
            "sv_maxclients",
            &max_clients_str,
            CVAR_SERVERINFO | CVAR_LATCH,
        );
        self.seed_cvar("sv_privateClients", "0", CVAR_SERVERINFO);
        self.seed_cvar("sv_allowDownload", "0", CVAR_SERVERINFO);
        self.seed_cvar("sv_floodProtect", "1", CVAR_SERVERINFO | CVAR_ARCHIVE);
        self.seed_cvar("g_needpass", need_pass, CVAR_SERVERINFO);
        // Omit `sv_cheats` from `CS_SYSTEMINFO` when cheats are disabled so vanilla Q3A 1.32c
        // `cgame.qvm` (`if (s[0])`) never displays "CHEATS ARE ENABLED" on normal `map` servers.
        let cheats_flags = if self.config.allow_cheats == CheatPolicy::Enabled {
            CVAR_SYSTEMINFO | CVAR_ROM
        } else {
            CVAR_ROM
        };
        self.seed_cvar("sv_cheats", cheats_str, cheats_flags);
        self.seed_cvar("sv_serverid", &server_id_str, CVAR_SYSTEMINFO | CVAR_ROM);
        self.seed_cvar("sv_pure", pure_str, CVAR_SYSTEMINFO);
        let voip_mode = if self.voip.as_ref().is_some_and(ServerVoip::is_enabled) {
            VoipMode::Enabled
        } else {
            VoipMode::Disabled
        };
        let voip_proto = self.voip.as_ref().map_or("", ServerVoip::protocol);
        self.seed_cvar("sv_voip", voip_mode.as_cvar_str(), CVAR_LATCH);
        self.seed_cvar("sv_voipProtocol", voip_proto, CVAR_SYSTEMINFO | CVAR_ROM);
        self.seed_cvar("pmove_fixed", "0", CVAR_SYSTEMINFO);
        self.seed_cvar("pmove_msec", "8", CVAR_SYSTEMINFO);
        self.seed_cvar("g_synchronousClients", "0", CVAR_SYSTEMINFO);
        self.seed_cvar("timescale", "1", CVAR_SYSTEMINFO);
        self.seed_cvar("sv_fps", &fps_str, 0);
        self.seed_cvar("sv_mapChecksum", &checksum_str, CVAR_ROM);
        self.seed_cvar("sv_running", "1", 0);
        self.seed_cvar("bot_nochat", "0", 0);
        self.seed_cvar("bot_fastchat", "0", 0);
    }

    fn seed_cvar(&mut self, name: &str, value: &str, flags: i32) {
        let lower = name.to_ascii_lowercase();
        let entry = self
            .cvar_meta
            .entry(lower)
            .or_insert_with(|| NativeCvarMeta {
                canonical_name: name.to_owned(),
                flags: 0,
            });
        entry.flags |= flags;
        self.cvars
            .insert(entry.canonical_name.clone(), value.to_owned());
    }

    fn build_info_for_flag(&self, flag_mask: i32, kind: InfoStringKind) -> String {
        let mut tagged: Vec<&NativeCvarMeta> = self
            .cvar_meta
            .values()
            .filter(|m| (m.flags & flag_mask) != 0)
            .collect();
        tagged.sort_by(|a, b| a.canonical_name.cmp(&b.canonical_name));
        let pairs: Vec<(&str, &str)> = tagged
            .iter()
            .map(|m| {
                let val = self.cvars.get(&m.canonical_name).map_or("", String::as_str);
                (m.canonical_name.as_str(), val)
            })
            .collect();
        format_info_string(&pairs, kind)
    }

    fn effective_password(&self) -> Option<&str> {
        self.config
            .password
            .as_deref()
            .filter(|pw| !pw.is_empty() && !pw.eq_ignore_ascii_case("none"))
    }

    fn userinfo_config(&self) -> UserinfoConfig {
        UserinfoConfig {
            sv_fps: self.config.sv_fps,
            lan_force_rate: self.config.lan_force_rate,
        }
    }

    fn sync_client_voip_capability(&mut self, slot: usize, compat: ProtocolCompat, userinfo: &str) {
        let Some(voip) = self.voip.as_mut() else {
            return;
        };
        let capability = if compat == ProtocolCompat::Legacy {
            ClientVoipCapability::Unsupported
        } else if info_value_for_key(userinfo.as_bytes(), b"cl_voipProtocol")
            .is_ok_and(|val| val.eq_ignore_ascii_case(VOIP_PROTOCOL_OPUS.as_bytes()))
        {
            ClientVoipCapability::Opus
        } else {
            ClientVoipCapability::Unsupported
        };
        voip.set_client_capability(slot, capability);
    }

    fn route_client_voip_packets(&mut self, sender: usize, packets: &[ClientVoipPacket]) {
        if self.voip.is_none() {
            return;
        }
        let active_mask: Vec<bool> = self
            .clients
            .iter()
            .map(|cl| cl.state == ClientState::Active && cl.addr.kind != NetAdrType::Bot)
            .collect();
        if let Some(voip) = self.voip.as_mut() {
            for pkt in packets {
                let _ = voip.route_client_packet(sender, pkt, &active_mask);
            }
        }
    }

    fn is_banned(&self, from: NetAdr) -> bool {
        let excepted = self.bans.iter().any(|ban| {
            ban.kind == BanKind::Exception
                && NetAdr::compare_base_adr_mask(ban.address, from, i32::from(ban.subnet))
        });
        if excepted {
            return false;
        }
        self.bans.iter().any(|ban| {
            ban.kind == BanKind::Ban
                && NetAdr::compare_base_adr_mask(ban.address, from, i32::from(ban.subnet))
        })
    }

    fn find_reconnect_slot(&self, from: NetAdr, qport: i32) -> Option<usize> {
        let qport_masked = qport & 0xffff;
        self.clients.iter().position(|cl| {
            cl.state != ClientState::Free
                && cl.addr.kind != NetAdrType::Bot
                && NetAdr::compare_base_adr(from, cl.netchan.remote_address)
                && ((cl.netchan.qport & 0xffff) == qport_masked
                    || from.port == cl.netchan.remote_address.port)
        })
    }

    fn find_free_slot(&self) -> Option<usize> {
        self.clients
            .iter()
            .position(|cl| cl.state == ClientState::Free)
    }

    fn find_connected_client_slot(&self, from: NetAdr, qport: i32) -> Option<usize> {
        let qport_masked = qport & 0xffff;
        self.clients.iter().position(|cl| {
            cl.state != ClientState::Free
                && cl.addr.kind != NetAdrType::Bot
                && NetAdr::compare_base_adr(from, cl.netchan.remote_address)
                && (cl.netchan.qport & 0xffff) == qport_masked
        })
    }
}

// ============================================================================
// NativeDedicatedRunner (Live UDP Socket Host for NativeLocalServer)
// ============================================================================

struct NativeRecvBuffer(Vec<u8>);

impl fmt::Debug for NativeRecvBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NativeRecvBuffer(len={})", self.0.len())
    }
}

/// Live UDP dedicated Quake III server runner hosting [`NativeLocalServer`]
/// (zero QVM) over a real non-blocking `std::net::UdpSocket` with remote
/// `rcon`, master-server heartbeats, and Protocol 68/71 cross-play.
#[derive(Debug)]
pub struct NativeDedicatedRunner {
    socket: UdpSocket,
    server: NativeLocalServer,
    master_servers: Vec<SocketAddr>,
    heartbeat_timer_ms: i32,
    heartbeat_interval_ms: i32,
    last_tick_ms: i32,
    has_ticked: bool,
    total_packets_in: u64,
    total_packets_out: u64,
    shutdown_requested: bool,
    rcon_password: Option<String>,
    rcon_addr_limiter: AddressRateLimiter,
    rcon_bad_bucket: RateBucket,
    recv_buf: NativeRecvBuffer,
}

impl NativeDedicatedRunner {
    /// Bind a non-blocking UDP socket at `bind_addr` (including `127.0.0.1:0`)
    /// and attach a [`NativeLocalServer`].
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::BindFailed`] if the socket cannot be bound or
    /// switched to non-blocking mode.
    pub fn bind(bind_addr: SocketAddr, server: NativeLocalServer) -> Result<Self, DedicatedError> {
        let socket = bind_udp_with_port_fallback(bind_addr.ip(), bind_addr.port(), 1)?;
        Ok(Self::from_bound_socket(socket, server))
    }

    /// Bind a non-blocking UDP socket on `bind_ip:base_port`, probing sequential
    /// ports `base_port..base_port + max_attempts` on `AddrInUse` (matching
    /// `NET_OpenIP` in `code/qcommon/net_ip.c`).
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::BindFailed`] if no candidate port can be bound.
    pub fn bind_with_port_fallback(
        bind_ip: IpAddr,
        base_port: u16,
        max_attempts: u16,
        server: NativeLocalServer,
    ) -> Result<Self, DedicatedError> {
        let socket = bind_udp_with_port_fallback(bind_ip, base_port, max_attempts)?;
        Ok(Self::from_bound_socket(socket, server))
    }

    fn from_bound_socket(socket: UdpSocket, server: NativeLocalServer) -> Self {
        Self {
            socket,
            server,
            master_servers: Vec::new(),
            heartbeat_timer_ms: 0,
            heartbeat_interval_ms: MASTER_HEARTBEAT_MSEC,
            last_tick_ms: 0,
            has_ticked: false,
            total_packets_in: 0,
            total_packets_out: 0,
            shutdown_requested: false,
            rcon_password: None,
            rcon_addr_limiter: AddressRateLimiter::new(
                OOB_ADDR_RATE_BURST,
                OOB_ADDR_RATE_PERIOD_MS,
            ),
            rcon_bad_bucket: RateBucket::new(OOB_ADDR_RATE_BURST, OOB_ADDR_RATE_PERIOD_MS),
            recv_buf: NativeRecvBuffer(vec![0_u8; MAX_UDP_PACKET_SIZE]),
        }
    }

    /// Spawn a [`NativeLocalServer`] from IBSP v46 bytes and bind a live UDP
    /// socket in one step.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::ServerError`] on BSP/config failure or
    /// [`DedicatedError::BindFailed`] on socket bind failure.
    pub fn bind_native(
        bind_addr: SocketAddr,
        map_name: &str,
        bsp_bytes: &[u8],
        config: LocalServerConfig,
        game_cfg: NativeGameConfig,
    ) -> Result<Self, DedicatedError> {
        let server = spawn_native_local_server(map_name, bsp_bytes, config, game_cfg)?;
        Self::bind(bind_addr, server)
    }

    /// Spawn a [`NativeLocalServer`] from IBSP v46 bytes and bind a live UDP
    /// socket with `NET_OpenIP`-style sequential port fallback on `AddrInUse`.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::ServerError`] on BSP/config failure or
    /// [`DedicatedError::BindFailed`] on socket bind failure.
    pub fn bind_native_with_port_fallback(
        bind_ip: IpAddr,
        base_port: u16,
        max_attempts: u16,
        map_name: &str,
        bsp_bytes: &[u8],
        config: LocalServerConfig,
        game_cfg: NativeGameConfig,
    ) -> Result<Self, DedicatedError> {
        let server = spawn_native_local_server(map_name, bsp_bytes, config, game_cfg)?;
        Self::bind_with_port_fallback(bind_ip, base_port, max_attempts, server)
    }

    /// Return the actual bound local UDP [`SocketAddr`].
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::IoError`] if querying the socket fails.
    pub fn local_addr(&self) -> Result<SocketAddr, DedicatedError> {
        self.socket.local_addr().map_err(DedicatedError::IoError)
    }

    /// Drain incoming UDP datagrams, step [`NativeLocalServer::run_frame`],
    /// transmit outbound packets/snapshots, and emit master heartbeats.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::IoError`] on fatal UDP socket errors.
    pub fn poll_and_step(
        &mut self,
        now_ms: i32,
        dt_ms: i32,
    ) -> Result<DedicatedTickStats, DedicatedError> {
        let mut packets_received = 0_usize;
        let mut packets_sent = 0_usize;

        for _ in 0..MAX_PACKETS_PER_POLL {
            let (len, from_sock) = match self.socket.recv_from(&mut self.recv_buf.0) {
                Ok(pair) => pair,
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(DedicatedError::IoError(err)),
            };

            packets_received = packets_received.saturating_add(1);
            self.total_packets_in = self.total_packets_in.saturating_add(1);
            let from_adr = socket_addr_to_net_adr(from_sock);
            let outbound = self.dispatch_incoming_datagram(from_adr, len, now_ms);
            packets_sent = packets_sent.saturating_add(self.send_outbound_datagrams(&outbound)?);
        }

        let prev_svs_time = self.server.svs_time();
        let frame_msec = (1_000 / self.server.config().sv_fps.max(1)).max(1);
        let frame_outbound = self.server.run_frame(dt_ms);
        let delta_svs = self.server.svs_time().saturating_sub(prev_svs_time);
        let frames_stepped = if delta_svs > 0 {
            u32::try_from(delta_svs / frame_msec).unwrap_or(0)
        } else {
            0
        };
        packets_sent = packets_sent.saturating_add(self.send_outbound_datagrams(&frame_outbound)?);

        let heartbeats_sent = self.maybe_send_periodic_heartbeats(now_ms, dt_ms)?;
        packets_sent = packets_sent.saturating_add(heartbeats_sent);

        self.last_tick_ms = now_ms;
        self.has_ticked = true;

        Ok(DedicatedTickStats {
            packets_received,
            packets_sent,
            frames_stepped,
            active_clients: self.server.active_client_count(),
            heartbeats_sent,
        })
    }

    /// Execute a server console command via [`NativeLocalServer::execute_console_command`].
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::ServerError`] if the command fails.
    pub fn execute_command(
        &mut self,
        cmd: &str,
        now_ms: i32,
    ) -> Result<Vec<String>, DedicatedError> {
        let output = self.server.execute_console_command(cmd, now_ms)?;
        if cmd
            .split_whitespace()
            .next()
            .is_some_and(|verb| verb.eq_ignore_ascii_case("heartbeat"))
        {
            self.heartbeat_timer_ms = 0;
        }
        if self.server.lifecycle_state() == ServerLifecycleState::Dead {
            self.shutdown_requested = true;
        }
        Ok(output)
    }

    /// Emit `"heartbeat flatline\n"` packets to all configured masters and mark shutdown.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::IoError`] if UDP transmission fails.
    pub fn send_shutdown_heartbeats(&mut self) -> Result<usize, DedicatedError> {
        self.shutdown_requested = true;
        self.send_master_heartbeat_token(FLATLINE_TOKEN)
    }

    /// Configure or clear remote `rcon` password.
    pub fn set_rcon_password(&mut self, password: Option<String>) {
        self.rcon_password = password.filter(|pw| !pw.is_empty());
    }

    /// Enable authentic Quake III Arena bot chat from `paks` on the hosted [`NativeLocalServer`].
    pub fn enable_bot_chat_from_paks(&mut self, paks: Arc<PakSet>) -> bool {
        self.server.enable_bot_chat_from_paks(paks)
    }

    /// Configure `bot_nochat` ([`BotChatPolicy`]) and `bot_fastchat` ([`BotChatPace`]) on the
    /// hosted [`NativeLocalServer`].
    pub fn configure_bot_chat(&mut self, policy: BotChatPolicy, pace: BotChatPace) {
        self.server.configure_bot_chat(policy, pace);
    }

    /// Borrow the underlying [`NativeLocalServer`].
    #[must_use]
    pub const fn server(&self) -> &NativeLocalServer {
        &self.server
    }

    /// Mutably borrow the underlying [`NativeLocalServer`].
    #[must_use]
    pub fn server_mut(&mut self) -> &mut NativeLocalServer {
        &mut self.server
    }

    /// Whether shutdown has been requested.
    #[must_use]
    pub const fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested
    }

    fn dispatch_incoming_datagram(
        &mut self,
        from: NetAdr,
        len: usize,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        let packet_len = len.min(self.recv_buf.0.len());
        if is_oob_packet(&self.recv_buf.0[..packet_len])
            && let Some(OobRequest::Rcon { password, command }) =
                parse_oob_packet(&self.recv_buf.0[..packet_len])
        {
            return self.handle_rcon(from, &password, &command, now_ms);
        }
        self.server
            .handle_packet(from, &self.recv_buf.0[..packet_len], now_ms)
    }

    fn handle_rcon(
        &mut self,
        from: NetAdr,
        password: &str,
        command: &str,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.rcon_addr_limiter.check_address(from, now_ms) == RateDecision::Limited {
            return Vec::new();
        }
        let Some(expected) = self.rcon_password.as_deref().filter(|pw| !pw.is_empty()) else {
            if self.rcon_bad_bucket.check(now_ms) == RateDecision::Limited {
                return Vec::new();
            }
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nNo rconpassword set on the server.\n"),
            }];
        };
        if password != expected {
            if self.rcon_bad_bucket.check(now_ms) == RateDecision::Limited {
                return Vec::new();
            }
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nBad rconpassword.\n"),
            }];
        }
        let reply_body = match self.execute_command(command, now_ms) {
            Ok(lines) => {
                let mut joined = lines.join("\n");
                if !joined.is_empty() {
                    joined.push('\n');
                }
                truncate_utf8(&joined, RCON_OUTPUT_MAX_BYTES).to_owned()
            }
            Err(err) => truncate_utf8(&format!("{err}\n"), RCON_OUTPUT_MAX_BYTES).to_owned(),
        };
        vec![OutboundDatagram {
            to: from,
            payload: format_oob_packet(&format!("print\n{reply_body}")),
        }]
    }

    fn maybe_send_periodic_heartbeats(
        &mut self,
        now_ms: i32,
        dt_ms: i32,
    ) -> Result<usize, DedicatedError> {
        if self.shutdown_requested
            || self.server.lifecycle_state() != ServerLifecycleState::Game
            || self.master_servers.is_empty()
        {
            return Ok(0);
        }
        let elapsed_ms = if self.has_ticked {
            now_ms
                .saturating_sub(self.last_tick_ms)
                .max(0)
                .max(dt_ms.max(0))
        } else {
            0
        };
        self.heartbeat_timer_ms = self.heartbeat_timer_ms.saturating_sub(elapsed_ms);
        if self.heartbeat_timer_ms > 0 {
            return Ok(0);
        }
        let sent = self.send_master_heartbeat_token(HEARTBEAT_TOKEN)?;
        self.heartbeat_timer_ms = self.heartbeat_interval_ms;
        Ok(sent)
    }

    fn send_master_heartbeat_token(&mut self, token: &str) -> Result<usize, DedicatedError> {
        if self.master_servers.is_empty() {
            return Ok(0);
        }
        let payload = format_heartbeat_packet(token);
        let mut sent = 0_usize;
        let masters = self.master_servers.clone();
        for addr in masters {
            if self.send_udp_bytes(&payload, addr)? {
                sent = sent.saturating_add(1);
            }
        }
        Ok(sent)
    }

    fn send_outbound_datagrams(
        &mut self,
        datagrams: &[OutboundDatagram],
    ) -> Result<usize, DedicatedError> {
        let mut sent = 0_usize;
        for dgram in datagrams {
            let Some(dest) = net_adr_to_socket_addr(dgram.to) else {
                continue;
            };
            if self.send_udp_bytes(&dgram.payload, dest)? {
                sent = sent.saturating_add(1);
            }
        }
        Ok(sent)
    }

    fn send_udp_bytes(&mut self, payload: &[u8], dest: SocketAddr) -> Result<bool, DedicatedError> {
        loop {
            match self.socket.send_to(payload, dest) {
                Ok(_) => {
                    self.total_packets_out = self.total_packets_out.saturating_add(1);
                    return Ok(true);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(err) => return Err(DedicatedError::IoError(err)),
            }
        }
    }
}

// ============================================================================
// Pure BSP Spawning, Navigation & Utility Helpers
// ============================================================================

fn is_trigger_entity_classname(classname: &str) -> bool {
    matches!(
        classname,
        "trigger_push"
            | "target_push"
            | "trigger_teleport"
            | "trigger_hurt"
            | "trigger_multiple"
            | "trigger_always"
            | "func_timer"
    )
}

fn assign_trigger_snapshot_numbers(triggers: &mut WorldTriggers, base_ent_num: usize) {
    let max_ents = usize::try_from(MAX_GENTITIES).unwrap_or(MAX_GENTITIES_USIZE);
    let mut next_ent_num = base_ent_num;
    for &idx in triggers
        .jump_pad_indices
        .iter()
        .chain(triggers.teleporter_indices.iter())
    {
        let Some(trigger) = triggers.entities.get_mut(idx) else {
            continue;
        };
        if !trigger.inuse || trigger.s.modelindex <= 0 {
            continue;
        }
        if trigger.s.e_type == ET_TELEPORT_TRIGGER
            && (trigger.spawnflags & TRIGGER_TELEPORT_SPECTATOR) != 0
        {
            continue;
        }
        if next_ent_num >= max_ents {
            break;
        }
        trigger.s.number = i32::try_from(next_ent_num).unwrap_or(0);
        trigger.s.solid = SOLID_BMODEL;
        next_ent_num += 1;
    }
}

fn build_world_triggers(
    clip_map: &ClipMap,
    raw_vars: &[SpawnVars],
    spawned: &[GEntity],
    prng_seed: &mut i32,
) -> WorldTriggers {
    let mut entities = Vec::new();
    let mut jump_pad_indices = Vec::new();
    let mut teleporter_indices = Vec::new();
    let mut hurt_triggers = Vec::new();

    for vars in raw_vars {
        let Some(mut ent) = spawn_trigger_entity(vars, Some(clip_map), 0) else {
            continue;
        };
        let idx = entities.len();
        ent.s.number = i32::try_from(idx + 1).unwrap_or(1);
        match ent.classname.as_str() {
            "trigger_push" => jump_pad_indices.push(idx),
            "trigger_teleport" => teleporter_indices.push(idx),
            "trigger_hurt" => {
                let state = TriggerHurtState::from_entity(&ent);
                hurt_triggers.push((idx, state));
            }
            _ => {}
        }
        entities.push(ent);
    }

    // Add target entities (`target_position`, `info_notnull`, `misc_teleporter_dest`, etc.)
    // so `aim_at_target` and `trigger_teleport_touch` resolve targets accurately.
    for ent in spawned {
        if ent.inuse && !ent.targetname.is_empty() && !is_trigger_entity_classname(&ent.classname) {
            entities.push(ent.clone());
        }
    }

    // Compute parabolic jump-pad launch velocities via `AimAtTarget`, dropping any
    // degenerate or orphan triggers freed by `AimAtTarget` (`inuse = false`).
    for &jp_idx in &jump_pad_indices {
        let _ = aim_at_target(&mut entities, jp_idx, DEFAULT_GRAVITY, prng_seed);
    }
    jump_pad_indices.retain(|&idx| entities.get(idx).is_some_and(|ent| ent.inuse));

    WorldTriggers {
        entities,
        jump_pad_indices,
        teleporter_indices,
        hurt_triggers,
    }
}

fn build_map_items(clip_map: &ClipMap, spawned: &[GEntity], prng_seed: &mut i32) -> Vec<GEntity> {
    let mut items = Vec::new();
    for ent in spawned {
        if !ent.inuse || ent.s.e_type != ET_ITEM {
            continue;
        }
        if let Some((_, item)) = item_for_entity(ent)
            && item.gi_type == IT_TEAM
        {
            continue;
        }
        let mut cloned = ent.clone();
        let _ = finish_spawning_item(&mut cloned, Some(clip_map), 0, prng_seed);
        if cloned.inuse {
            items.push(cloned);
        }
    }
    items
}

fn parse_inline_brush_model(clip_map: &ClipMap, model: &str) -> Option<(i32, [f32; 3], [f32; 3])> {
    let rest = model.strip_prefix('*')?;
    let model_idx = parse_cvar_int(rest);
    if model_idx <= 0 {
        return None;
    }
    let idx = usize::try_from(model_idx).ok()?;
    let cmod = clip_map.models.get(idx)?;
    Some((model_idx, cmod.mins, cmod.maxs))
}

fn init_func_button(ent: &mut GEntity, vars: &SpawnVars) {
    if ent.speed == 0.0 {
        ent.speed = 40.0;
    }
    if ent.wait == 0.0 {
        ent.wait = 1.0;
    }
    ent.wait *= 1000.0;

    let (lip, _) = spawn_float(vars, "lip", "4");
    ent.pos1 = ent.origin;
    ent.movedir = set_movedir(&mut ent.angles);
    ent.s.angles = ent.angles;

    let abs_movedir = [
        ent.movedir[0].abs(),
        ent.movedir[1].abs(),
        ent.movedir[2].abs(),
    ];
    let size = vector_subtract(&ent.maxs, &ent.mins);
    let distance = dot_product(&abs_movedir, &size) - lip;
    ent.pos2 = vector_ma(&ent.pos1, distance, &ent.movedir);

    if ent.health != 0 {
        ent.takedamage = true;
    }

    ent.mover_state = MoverState::Pos1;
    ent.s.e_type = ET_MOVER;
    ent.current_origin = ent.pos1;
    ent.s.pos.tr_type = TR_STATIONARY;
    ent.s.pos.tr_base = ent.pos1;
    let move_vec = vector_subtract(&ent.pos2, &ent.pos1);
    let dist = vector_length(&move_vec);
    ent.s.pos.tr_delta = vector_scale(&move_vec, ent.speed);
    ent.s.pos.tr_duration = f64_to_i32_trunc(f64::from(dist * 1000.0 / ent.speed)).max(1);
}

fn init_func_pendulum(ent: &mut GEntity, vars: &SpawnVars) {
    let (speed, _) = spawn_float(vars, "speed", "30");
    let (damage, _) = spawn_int(vars, "dmg", "2");
    let (phase, _) = spawn_float(vars, "phase", "0");
    ent.speed = speed;
    ent.damage = damage;

    let length = ent.mins[2].abs().max(8.0);
    let freq = (DEFAULT_GRAVITY / (3.0 * length)).sqrt() / std::f32::consts::TAU;
    let duration = f64_to_i32_trunc(1000.0 / f64::from(freq)).max(1);

    ent.mover_state = MoverState::Pos1;
    ent.s.e_type = ET_MOVER;
    ent.current_origin = ent.origin;
    ent.s.pos.tr_type = TR_STATIONARY;
    ent.s.pos.tr_base = ent.origin;
    ent.s.pos.tr_duration = duration;

    ent.s.apos.tr_type = TR_SINE;
    ent.s.apos.tr_base = ent.angles;
    ent.s.apos.tr_duration = duration;
    ent.s.apos.tr_time = f64_to_i32_trunc(f64::from(duration) * f64::from(phase));
    ent.s.apos.tr_delta = [0.0, 0.0, speed];
    ent.current_angles = ent.angles;
}

fn parse_mover_entity(clip_map: &ClipMap, vars: &SpawnVars) -> Option<GEntity> {
    let classname = vars.get("classname")?;
    let canonical = classname.to_ascii_lowercase();
    if !matches!(
        canonical.as_str(),
        "func_door"
            | "func_plat"
            | "func_bobbing"
            | "func_rotating"
            | "func_static"
            | "func_button"
            | "func_pendulum"
    ) {
        return None;
    }

    let model = vars.get("model")?;
    let (model_index, mins, maxs) = parse_inline_brush_model(clip_map, model)?;
    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let angles = if vars.get("angles").is_some() {
        spawn_vector(vars, "angles", "0 0 0").0
    } else {
        [0.0, spawn_float(vars, "angle", "0").0, 0.0]
    };

    let mut ent = GEntity {
        inuse: true,
        classname: canonical,
        model: model.to_owned(),
        origin,
        angles,
        mins,
        maxs,
        spawnflags: spawn_int(vars, "spawnflags", "0").0,
        speed: spawn_float(vars, "speed", "0").0,
        wait: spawn_float(vars, "wait", "0").0,
        health: spawn_int(vars, "health", "0").0,
        damage: spawn_int(vars, "dmg", "0").0,
        target: vars.get("target").unwrap_or("").to_owned(),
        targetname: vars.get("targetname").unwrap_or("").to_owned(),
        team: vars.get("team").unwrap_or("").to_owned(),
        current_origin: origin,
        current_angles: angles,
        ..GEntity::default()
    };
    ent.s.origin = origin;
    ent.s.angles = angles;
    ent.s.pos.tr_base = origin;
    ent.s.apos.tr_base = angles;

    match ent.classname.as_str() {
        "func_door" => {
            init_func_door(&mut ent, vars);
            ent.s.apos.tr_base = ent.angles;
            ent.current_angles = ent.angles;
        }
        "func_plat" => {
            init_func_plat(&mut ent, vars);
            ent.s.apos.tr_base = ent.angles;
            ent.current_angles = ent.angles;
        }
        "func_bobbing" => {
            init_func_bobbing(&mut ent, vars);
        }
        "func_rotating" => {
            init_func_rotating(&mut ent);
        }
        "func_static" => {
            ent.s.e_type = ET_MOVER;
            ent.s.pos.tr_type = TR_STATIONARY;
            ent.s.pos.tr_base = ent.origin;
            ent.current_origin = ent.origin;
        }
        "func_button" => {
            init_func_button(&mut ent, vars);
            ent.s.apos.tr_base = ent.angles;
            ent.current_angles = ent.angles;
        }
        "func_pendulum" => {
            init_func_pendulum(&mut ent, vars);
        }
        _ => return None,
    }

    ent.s.e_type = ET_MOVER;
    ent.s.modelindex = model_index;
    ent.s.solid = SOLID_BMODEL;
    ent.s.origin = ent.current_origin;
    ent.s.angles = ent.current_angles;
    Some(ent)
}

fn build_map_movers(clip_map: &ClipMap, raw_vars: &[SpawnVars]) -> Vec<GEntity> {
    raw_vars
        .iter()
        .filter_map(|vars| parse_mover_entity(clip_map, vars))
        .collect()
}

fn portal_spec_to_entity_state(spec: PortalSurfaceSpec) -> EntityState {
    let mut state = EntityState {
        e_type: ET_PORTAL,
        origin: spec.origin,
        origin2: spec.camera_origin,
        angles: spec.camera_angles,
        frame: f64_to_i32_trunc(f64::from(spec.roll_speed)),
        powerups: i32::from(spec.sway_enabled),
        client_num: f64_to_i32_trunc(f64::from(spec.camera_angles[2]) / 360.0 * 256.0),
        ..EntityState::default()
    };
    state.pos.tr_type = TR_STATIONARY;
    state.pos.tr_base = spec.origin;
    state.apos.tr_type = TR_STATIONARY;
    state.apos.tr_base = spec.camera_angles;
    if !spec.is_mirror() {
        let (forward, _, _) = angle_vectors(&spec.camera_angles);
        state.event_parm = dir_to_byte(Some(&forward));
    }
    state
}

fn build_map_portals(raw_vars: &[SpawnVars]) -> Vec<EntityState> {
    resolve_portal_surfaces(raw_vars)
        .into_iter()
        .map(portal_spec_to_entity_state)
        .collect()
}

fn build_items_configstring(items: &[GEntity]) -> String {
    let mut flags = vec![b'0'; BG_NUM_ITEMS];
    for (idx, item) in bg_itemlist().iter().enumerate().take(BG_NUM_ITEMS) {
        if item.gi_type == IT_WEAPON
            && (item.gi_tag == i32::try_from(WP_GAUNTLET).unwrap_or(1)
                || item.gi_tag == i32::try_from(WP_MACHINEGUN).unwrap_or(2))
        {
            flags[idx] = b'1';
        }
    }
    for ent in items {
        if let Some((idx, item)) = item_for_entity(ent) {
            if idx < flags.len() {
                flags[idx] = b'1';
            }
            if let Some(canonical) = item_index(item)
                && canonical < flags.len()
            {
                flags[canonical] = b'1';
            }
        }
    }
    String::from_utf8_lossy(&flags).into_owned()
}

fn build_navigation_graph(
    clip_map: &ClipMap,
    dm_spawns: &[SpawnPoint],
    ctf_entities: &CtfMapEntities,
    ctf_flags: CtfFlagsPresence,
    triggers: &WorldTriggers,
    items: &[GEntity],
) -> Vec<NavNode> {
    let mut nodes: Vec<NavNode> = Vec::new();
    let mut push_unique = |origin: [f32; 3], kind: NavNodeKind| {
        if !nodes
            .iter()
            .any(|n| distance_3d(n.origin, origin) < NAV_DEDUP_DIST)
        {
            nodes.push(NavNode {
                origin,
                kind,
                neighbors: Vec::new(),
            });
        }
    };

    for (idx, item) in items.iter().enumerate() {
        if let Some((_, def)) = item_for_entity(item)
            && matches!(
                def.gi_type,
                IT_WEAPON | IT_HEALTH | IT_ARMOR | IT_AMMO | IT_POWERUP
            )
        {
            push_unique(item.current_origin, NavNodeKind::Item(idx));
        }
    }
    for &idx in &triggers.jump_pad_indices {
        if let Some(ent) = triggers.entities.get(idx) {
            let (min, max) = entity_abs_bounds(ent);
            let mid = [
                f32::midpoint(min[0], max[0]),
                f32::midpoint(min[1], max[1]),
                f32::midpoint(min[2], max[2]),
            ];
            push_unique(mid, NavNodeKind::JumpPad(idx));
        }
    }
    for &idx in &triggers.teleporter_indices {
        if let Some(ent) = triggers.entities.get(idx) {
            let (min, max) = entity_abs_bounds(ent);
            let mid = [
                f32::midpoint(min[0], max[0]),
                f32::midpoint(min[1], max[1]),
                f32::midpoint(min[2], max[2]),
            ];
            push_unique(mid, NavNodeKind::Teleporter(idx));
        }
    }
    if ctf_flags == CtfFlagsPresence::Present {
        if let Some(red) = ctf_entities.red_flag_origin {
            push_unique(red, NavNodeKind::RedFlag);
        }
        if let Some(blue) = ctf_entities.blue_flag_origin {
            push_unique(blue, NavNodeKind::BlueFlag);
        }
    }
    for spot in dm_spawns {
        push_unique(spot.origin, NavNodeKind::Waypoint);
    }

    let node_count = nodes.len();
    for i in 0..node_count {
        let from = nodes[i].origin;
        for j in 0..node_count {
            if i == j {
                continue;
            }
            let to = nodes[j].origin;
            let dz = to[2] - from[2];
            if distance_xy(from, to) > NAV_MAX_EDGE_DIST_XY
                || dz > NAV_MAX_STEP_UP
                || dz < -NAV_MAX_DROP_DOWN
            {
                continue;
            }
            let start = [from[0], from[1], from[2] + 24.0];
            let end = [to[0], to[1], to[2] + 24.0];
            let tr = box_trace(
                clip_map,
                start,
                end,
                [-12.0, -12.0, -12.0],
                [12.0, 12.0, 12.0],
                0,
                CONTENTS_SOLID,
                false,
            );
            if tr.fraction >= 0.99 {
                nodes[i].neighbors.push(j);
            }
        }
    }
    nodes
}

fn pick_unoccupied_ctf_spawn(
    pads: &[CtfSpawnPoint],
    team: Team,
    occupied: &[[f32; 3]],
    prng_seed: &mut i32,
) -> Option<SpawnPoint> {
    if pads.is_empty() {
        return None;
    }
    let unoccupied: Vec<&CtfSpawnPoint> = pads
        .iter()
        .filter(|pad| !spot_would_telefrag(pad.origin, occupied))
        .collect();
    let pool: Vec<&CtfSpawnPoint> = if unoccupied.is_empty() {
        pads.iter().collect()
    } else {
        unoccupied
    };
    let pick = usize::try_from(q_rand(prng_seed).abs()).unwrap_or(0) % pool.len();
    let chosen = pool[pick];
    let classname = match team {
        Team::Red => "team_CTF_redspawn",
        Team::Blue => "team_CTF_bluespawn",
        Team::Free | Team::Spectator => "info_player_deathmatch",
    };
    Some(SpawnPoint {
        origin: [chosen.origin[0], chosen.origin[1], chosen.origin[2] + 9.0],
        angles: chosen.angles,
        spawnflags: 0,
        classname: classname.to_owned(),
    })
}

fn compute_checksum_feed(map_checksum: i32, server_id: i32) -> i32 {
    let mut seed = [0_u8; 8];
    seed[..4].copy_from_slice(&map_checksum.to_le_bytes());
    seed[4..].copy_from_slice(&server_id.to_le_bytes());
    i32::from_ne_bytes(md4::block_checksum(&seed).to_ne_bytes())
}

fn parse_worldspawn_message(entity_string: &str) -> Option<String> {
    parse_entity_lump(entity_string)
        .into_iter()
        .find(|vars| {
            vars.get("classname")
                .is_some_and(|c| c.eq_ignore_ascii_case("worldspawn"))
        })
        .and_then(|vars| {
            vars.get("message")
                .filter(|m| !m.is_empty())
                .map(str::to_owned)
        })
}

fn parse_cvar_int(input: &str) -> i32 {
    let trimmed = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, rest) = if let Some(s) = trimmed.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = trimmed.strip_prefix('+') {
        (false, s)
    } else {
        (false, trimmed)
    };
    let mut acc = 0_i32;
    for byte in rest.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        let digit = i32::from(byte - b'0');
        acc = acc.wrapping_mul(10).wrapping_add(digit);
    }
    if negative { acc.wrapping_neg() } else { acc }
}

const fn to_slot_state(state: ClientState) -> ClientSlotState {
    match state {
        ClientState::Free => ClientSlotState::Free,
        ClientState::Zombie => ClientSlotState::Zombie,
        ClientState::Connected => ClientSlotState::Connected,
        ClientState::Primed => ClientSlotState::Primed,
        ClientState::Active => ClientSlotState::Active,
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
