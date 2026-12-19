//! Quake III: Team Arena (`MISSIONPACK`) unified gameplay state and rules.
//!
//! Ported from authentic `ioquake3` (`code/game/g_team.c`, `code/game/g_weapon.c`,
//! `code/game/bg_pmove.c`, `code/game/g_items.c`, `code/game/g_active.c`, and
//! `code/game/g_missile.c` under `#ifdef MISSIONPACK`).
//!
//! Provides:
//! - Team Arena gametypes: One-Flag CTF (`GT_1FCTF = 5`), Overload
//!   (`GT_OBELISK = 6`), and Harvester (`GT_HARVESTER = 7`).
//! - Team Arena weapons: Nailgun (`WP_NAILGUN = 11`), Proximity Mine Launcher
//!   (`WP_PROX_LAUNCHER = 12`, with per-player and world mine caps), and
//!   Chaingun (`WP_CHAINGUN = 13`).
//! - Team Arena persistent runes (`PW_SCOUT`, `PW_GUARD`, `PW_DOUBLER`,
//!   `PW_AMMOREGEN`) and holdables (`HI_KAMIKAZE`, `HI_INVULNERABILITY`).
//! - [`TeamArenaState`]: live match controller wired into `ioq3-server`'s
//!   native game backend without altering base Quake III Arena modes.

use std::collections::BTreeMap;

use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{bounds_intersect, vector_add, vector_length, vector_subtract};

use crate::bg_public::{
    EF_KAMIKAZE, STAT_ARMOR, STAT_HEALTH, STAT_HOLDABLE_ITEM, STAT_MAX_HEALTH, STAT_WEAPONS,
    WP_BFG, WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_PLASMAGUN, WP_RAILGUN,
    WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
pub use crate::bg_public::{
    GT_1FCTF, GT_HARVESTER, GT_OBELISK, HI_INVULNERABILITY, HI_KAMIKAZE, HI_PORTAL, INVUL_RADIUS,
    PW_AMMOREGEN, PW_DOUBLER, PW_GUARD, PW_INVULNERABILITY, PW_NEUTRALFLAG, PW_SCOUT,
};
use crate::g_combat::f64_to_i32_trunc;
use crate::g_spawn::{SpawnVars, spawn_vector};
use crate::g_team::{CtfMapEntities, Team};
pub use crate::missionpack::{
    AMMO_REGEN_TABLE, AMMOREGEN_FIRE_RATE_SCALE, AmmoRegenPolicy, AmmoRegenSpec, AmmoRegenTimers,
    ArmorPickupPolicy, CHAINGUN_DAMAGE, CHAINGUN_FIRE_INTERVAL_MS, CHAINGUN_SPREAD, ChaingunShot,
    CombatantLife, CombatantSnapshot, DOUBLER_DAMAGE_SCALE, FireAim, FlagPickupSource,
    GUARD_MAX_ARMOR, GUARD_MAX_HEALTH, GUARD_REGEN_HIGH_RATE, GUARD_REGEN_INTERVAL_MS,
    GUARD_REGEN_LOW_RATE, HARVESTER_SKULL_TIMEOUT_MS, HARVESTER_SPAWN_Z_OFFSET, HarvesterEvent,
    HarvesterKillOutcome, HarvesterMatch, INVULN_DURATION_MS, InvulnShield,
    KAMIKAZE_BASE_KNOCKBACK, KAMIKAZE_INNER_DAMAGE, KAMIKAZE_INNER_RADIUS, KAMIKAZE_MAX_RADIUS,
    KAMIKAZE_OUTER_DAMAGE, KAMIKAZE_SELF_DAMAGE, KamikazeExplosion, KamikazeHit, KamikazeZone,
    MAX_SKULLS, MOD_CHAINGUN, MOD_JUICED, MOD_KAMIKAZE, MOD_NAIL, MOD_PROXIMITY_MINE,
    NAILGUN_BASE_SPEED, NAILGUN_DAMAGE, NAILGUN_FIRE_INTERVAL_MS, NAILGUN_LIFETIME_MS,
    NAILGUN_SPEED_VARIANCE, NAILGUN_SPREAD, NUM_NAILSHOTS, NailProjectile, OBELISK_DEFAULT_HEALTH,
    OBELISK_REGEN_COOLDOWN_MS, OBELISK_REGEN_PERIOD_MS, OBELISK_REGEN_RATE,
    OBELISK_RESPAWN_DELAY_MS, OBELISK_SHOCKWAVE_DAMAGE, OBELISK_SHOCKWAVE_KNOCKBACK,
    OBELISK_SHOCKWAVE_RADIUS, ONE_FLAG_RETURN_TIME_MS, Obelisk, ObeliskShockwave, OneFlagEvent,
    OneFlagMatch, OneFlagState, OverloadDamageOutcome, OverloadMatch, OverloadTickEvent,
    PROX_LAUNCHER_FIRE_INTERVAL_MS, PROX_MINE_ARM_TIME_MS, PROX_MINE_MAX_LIFETIME_MS,
    PROX_MINE_SPLASH_DAMAGE, PROX_MINE_SPLASH_RADIUS, PROX_MINE_TRIGGER_FUSE_MS,
    PROX_MINE_TRIGGER_RADIUS, PassiveHealthRegen, ProxDetonationReason, ProxMine, ProxMineEvent,
    ProxMineSplashHit, ProxMineState, RuneModifiers, SCOUT_FIRE_RATE_SCALE, SCOUT_SPEED_SCALE,
    ShieldDamageOutcome, ShieldMobility, ShieldReflection, SkullToken, TeamRune, WP_CHAINGUN,
    WP_MISSIONPACK_NUM_WEAPONS, WP_NAILGUN, WP_PROX_LAUNCHER, apply_rune_modifiers,
    apply_rune_pickup, fire_chaingun, fire_nailgun, ray_sphere_parameters, step_guard_health_regen,
    step_prox_mines, trigger_kamikaze,
};

/// Maximum carried skulls displayed in the Harvester trail (`MAX_SKULLTRAIL` in `cg_local.h`).
pub const MAX_SKULLTRAIL: usize = MAX_SKULLS;

/// Authentic `PW_AMMOREGEN` weapon fire-time divisor (`addTime /= 1.3` in `bg_pmove.c`, `~0.77x`).
pub const AMMOREGEN_FIRE_RATE_DIVISOR: f64 = 1.3;

/// Authentic `PW_SCOUT` weapon time multiplier (`1.0 / 1.5 ≈ 0.6667x`).
pub const SCOUT_WEAPON_TIME_SCALE: f32 = 1.0 / 1.5;

/// Authentic `PW_AMMOREGEN` weapon time multiplier (`1.0 / 1.3 ≈ 0.7692x`).
pub const AMMOREGEN_WEAPON_TIME_SCALE: f32 = 1.0 / 1.3;

/// Passive armor regenerated per second while holding `PW_GUARD` up to [`GUARD_MAX_ARMOR`].
pub const GUARD_ARMOR_REGEN_RATE: i32 = 5;

/// Launch speed of a Proximity Mine Launcher projectile in world units/sec (`fire_prox`).
pub const PROX_LAUNCHER_SPEED: f32 = 700.0;

/// Maximum simultaneously deployed proximity mines allowed per player.
pub const MAX_PROX_MINES_PER_PLAYER: usize = 10;

/// Maximum simultaneously deployed proximity mines across the entire arena.
pub const MAX_PROX_MINES_TOTAL: usize = 64;

/// Obelisk collision bounding box minimum (`ObeliskInit` in `code/game/g_team.c`).
pub const OBELISK_MINS: [f32; 3] = [-15.0, -15.0, 0.0];

/// Obelisk collision bounding box maximum (`ObeliskInit` in `code/game/g_team.c`).
pub const OBELISK_MAXS: [f32; 3] = [15.0, 15.0, 87.0];

/// Touch half-extent for flags, skulls, and pickups in Team Arena modes.
pub const OBJECTIVE_TOUCH_HALF_XY: f32 = 32.0;

/// Vertical touch half-extent for flags, skulls, and pickups in Team Arena modes.
pub const OBJECTIVE_TOUCH_HALF_Z: f32 = 44.0;

const TEAM_ARENA_RUNE_RESPAWN_MS: i32 = 30_000;
const TEAM_ARENA_WEAPON_RESPAWN_MS: i32 = 5_000;
const TEAM_ARENA_HOLDABLE_RESPAWN_MS: i32 = 60_000;
const DEFAULT_RED_BASE: [f32; 3] = [-512.0, 0.0, 0.0];
const DEFAULT_BLUE_BASE: [f32; 3] = [512.0, 0.0, 0.0];

/// Team Arena gametype discriminant (`GT_1FCTF`, `GT_OBELISK`, `GT_HARVESTER`).
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TeamArenaGameType {
    /// One-Flag CTF (`GT_1FCTF = 5`).
    OneFlagCtf = GT_1FCTF,
    /// Overload (`GT_OBELISK = 6`).
    Obelisk = GT_OBELISK,
    /// Harvester (`GT_HARVESTER = 7`).
    Harvester = GT_HARVESTER,
}

impl TeamArenaGameType {
    /// Converts a raw `g_gametype` integer to a [`TeamArenaGameType`], returning `None`
    /// for base Quake III Arena modes (`0..=4`) or invalid values.
    #[must_use]
    pub const fn from_i32(value: i32) -> Option<Self> {
        match value {
            GT_1FCTF => Some(Self::OneFlagCtf),
            GT_OBELISK => Some(Self::Obelisk),
            GT_HARVESTER => Some(Self::Harvester),
            _ => None,
        }
    }

    /// Returns the wire `GT_*` integer discriminant.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::OneFlagCtf => GT_1FCTF,
            Self::Obelisk => GT_OBELISK,
            Self::Harvester => GT_HARVESTER,
        }
    }

    /// Returns the human-readable gametype name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OneFlagCtf => "One Flag CTF",
            Self::Obelisk => "Overload",
            Self::Harvester => "Harvester",
        }
    }
}

/// Returns `true` if `gametype` is one of the three Team Arena modes (`5`, `6`, `7`).
#[must_use]
pub const fn is_team_arena_gametype(gametype: i32) -> bool {
    TeamArenaGameType::from_i32(gametype).is_some()
}

/// Team Arena holdable inventory items (`HI_KAMIKAZE`, `HI_INVULNERABILITY`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TeamArenaHoldable {
    /// Kamikaze shockwave self-destruct (`HI_KAMIKAZE = 3`).
    Kamikaze,
    /// 10-second stationary reflective invulnerability sphere (`HI_INVULNERABILITY = 5`).
    Invulnerability,
}

impl TeamArenaHoldable {
    /// Returns the `bg_public::HI_*` tag constant.
    #[must_use]
    pub const fn hi_tag(self) -> usize {
        match self {
            Self::Kamikaze => HI_KAMIKAZE,
            Self::Invulnerability => HI_INVULNERABILITY,
        }
    }

    /// Converts a `bg_public::HI_*` tag to a [`TeamArenaHoldable`].
    #[must_use]
    pub const fn from_hi_tag(tag: usize) -> Option<Self> {
        match tag {
            HI_KAMIKAZE => Some(Self::Kamikaze),
            HI_INVULNERABILITY => Some(Self::Invulnerability),
            _ => None,
        }
    }

    /// Grants this holdable to `ps` in `STAT_HOLDABLE_ITEM`, setting `EF_KAMIKAZE` when applicable.
    pub fn grant_to_player_state(self, ps: &mut PlayerState) {
        ps.stats[STAT_HOLDABLE_ITEM] = i32::try_from(self.hi_tag()).unwrap_or(0);
        if self == Self::Kamikaze {
            ps.e_flags |= EF_KAMIKAZE;
        }
    }
}

/// Pickup category for map-placed Team Arena items.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TeamArenaPickupKind {
    /// Persistent team rune (`item_scout`, `item_guard`, `item_doubler`, `item_ammoregen`).
    Rune(TeamRune),
    /// Team Arena weapon (`weapon_nailgun`, `weapon_prox_launcher`, `weapon_chaingun`).
    Weapon {
        /// Weapon index (`WP_NAILGUN`, `WP_PROX_LAUNCHER`, `WP_CHAINGUN`).
        weapon: usize,
        /// Ammo granted on pickup.
        ammo: i32,
    },
    /// Team Arena holdable (`holdable_kamikaze`, `holdable_invulnerability`).
    Holdable(TeamArenaHoldable),
}

/// A live map-placed Team Arena pickup tracked by [`TeamArenaState`].
#[derive(Clone, Debug, PartialEq)]
pub struct TeamArenaWorldPickup {
    /// Entity classname from the BSP lump.
    pub classname: String,
    /// World-space pickup origin.
    pub origin: [f32; 3],
    /// Category of item granted on touch.
    pub kind: TeamArenaPickupKind,
    /// Server timestamp (ms) when this pickup respawns, or `None` if available now.
    pub respawn_at_ms: Option<i32>,
    /// Respawn interval in milliseconds.
    pub respawn_delay_ms: i32,
}

/// Extracted Team Arena map entity origins and pickups from BSP `SpawnVars`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamArenaMapEntities {
    /// `team_CTF_neutralflag` origin.
    pub neutral_flag_origin: Option<[f32; 3]>,
    /// `team_CTF_redflag` origin.
    pub red_flag_origin: Option<[f32; 3]>,
    /// `team_CTF_blueflag` origin.
    pub blue_flag_origin: Option<[f32; 3]>,
    /// `team_redobelisk` origin.
    pub red_obelisk_origin: Option<[f32; 3]>,
    /// `team_blueobelisk` origin.
    pub blue_obelisk_origin: Option<[f32; 3]>,
    /// `team_neutralobelisk` origin.
    pub neutral_obelisk_origin: Option<[f32; 3]>,
    /// Map-placed Team Arena runes, weapons, and holdables.
    pub pickups: Vec<TeamArenaWorldPickup>,
}

/// Parses Team Arena entity origins and pickups from BSP [`SpawnVars`].
#[must_use]
pub fn extract_team_arena_map_entities(raw_vars: &[SpawnVars]) -> TeamArenaMapEntities {
    let mut out = TeamArenaMapEntities::default();
    for vars in raw_vars {
        let Some(classname) = vars.get("classname") else {
            continue;
        };
        let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
        match classname.to_ascii_lowercase().as_str() {
            "team_ctf_neutralflag" => out.neutral_flag_origin = Some(origin),
            "team_ctf_redflag" => out.red_flag_origin = Some(origin),
            "team_ctf_blueflag" => out.blue_flag_origin = Some(origin),
            "team_redobelisk" => out.red_obelisk_origin = Some(origin),
            "team_blueobelisk" => out.blue_obelisk_origin = Some(origin),
            "team_neutralobelisk" => out.neutral_obelisk_origin = Some(origin),
            other => {
                if let Some((kind, respawn_delay_ms)) = classify_team_arena_pickup(other) {
                    out.pickups.push(TeamArenaWorldPickup {
                        classname: classname.to_owned(),
                        origin,
                        kind,
                        respawn_at_ms: None,
                        respawn_delay_ms,
                    });
                }
            }
        }
    }
    out
}

fn classify_team_arena_pickup(classname_lower: &str) -> Option<(TeamArenaPickupKind, i32)> {
    match classname_lower {
        "item_scout" => Some((
            TeamArenaPickupKind::Rune(TeamRune::Scout),
            TEAM_ARENA_RUNE_RESPAWN_MS,
        )),
        "item_guard" => Some((
            TeamArenaPickupKind::Rune(TeamRune::Guard),
            TEAM_ARENA_RUNE_RESPAWN_MS,
        )),
        "item_doubler" => Some((
            TeamArenaPickupKind::Rune(TeamRune::Doubler),
            TEAM_ARENA_RUNE_RESPAWN_MS,
        )),
        "item_ammoregen" => Some((
            TeamArenaPickupKind::Rune(TeamRune::AmmoRegen),
            TEAM_ARENA_RUNE_RESPAWN_MS,
        )),
        "weapon_nailgun" => Some((
            TeamArenaPickupKind::Weapon {
                weapon: WP_NAILGUN,
                ammo: 10,
            },
            TEAM_ARENA_WEAPON_RESPAWN_MS,
        )),
        "weapon_prox_launcher" => Some((
            TeamArenaPickupKind::Weapon {
                weapon: WP_PROX_LAUNCHER,
                ammo: 5,
            },
            TEAM_ARENA_WEAPON_RESPAWN_MS,
        )),
        "weapon_chaingun" => Some((
            TeamArenaPickupKind::Weapon {
                weapon: WP_CHAINGUN,
                ammo: 80,
            },
            TEAM_ARENA_WEAPON_RESPAWN_MS,
        )),
        "holdable_kamikaze" => Some((
            TeamArenaPickupKind::Holdable(TeamArenaHoldable::Kamikaze),
            TEAM_ARENA_HOLDABLE_RESPAWN_MS,
        )),
        "holdable_invulnerability" => Some((
            TeamArenaPickupKind::Holdable(TeamArenaHoldable::Invulnerability),
            TEAM_ARENA_HOLDABLE_RESPAWN_MS,
        )),
        _ => None,
    }
}

/// Whether `PW_HASTE` is currently active on a player.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HasteState {
    /// Player does not have Haste active.
    #[default]
    Inactive,
    /// Player has Haste active (`1.3x` speed & fire rate).
    Active,
}

/// Whether `PW_QUAD` is currently active on a player.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum QuadState {
    /// Player does not have Quad Damage active.
    #[default]
    Inactive,
    /// Player has Quad Damage active (`3x` outgoing damage).
    Active,
}

/// Computes authentic Team Arena weapon firing interval (ms) after rune and Haste scaling.
///
/// Matches `PM_Weapon` in `code/game/bg_pmove.c`:
/// - `WP_NAILGUN`: `1000` ms
/// - `WP_PROX_LAUNCHER`: `800` ms
/// - `WP_CHAINGUN`: `30` ms
/// - `PW_SCOUT`: `addTime /= 1.5` (`~0.66x`)
/// - `PW_AMMOREGEN` or `PW_HASTE`: `addTime /= 1.3` (`~0.77x`)
#[must_use]
pub fn weapon_fire_interval_ms(weapon: usize, rune: TeamRune, haste: HasteState) -> i32 {
    let base = match weapon {
        WP_LIGHTNING => 50,
        WP_SHOTGUN | WP_NAILGUN => 1_000,
        WP_MACHINEGUN | WP_PLASMAGUN => 100,
        WP_GRENADE_LAUNCHER | WP_ROCKET_LAUNCHER | WP_PROX_LAUNCHER => 800,
        WP_RAILGUN => 1_500,
        WP_BFG => 200,
        WP_CHAINGUN => CHAINGUN_FIRE_INTERVAL_MS,
        _ => 400,
    };
    let divisor = match rune {
        TeamRune::Scout => f64::from(SCOUT_FIRE_RATE_SCALE),
        TeamRune::AmmoRegen => AMMOREGEN_FIRE_RATE_DIVISOR,
        TeamRune::None | TeamRune::Guard | TeamRune::Doubler => match haste {
            HasteState::Active => AMMOREGEN_FIRE_RATE_DIVISOR,
            HasteState::Inactive => 1.0,
        },
    };
    f64_to_i32_trunc(f64::from(base) / divisor).max(1)
}

/// Per-player persistent rune state and regeneration accumulators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerRuneState {
    /// Active Team Arena rune.
    pub rune: TeamRune,
    /// Residual milliseconds toward the next 1-second Guard regeneration tick.
    pub guard_regen_residual_ms: i32,
    /// Per-weapon accumulator timers for `PW_AMMOREGEN`.
    pub ammo_regen_timers: AmmoRegenTimers,
}

/// Outcome of stepping a player's active rune timers in [`TeamArenaState::step_player_runes`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuneTickOutcome {
    /// Health restored by `PW_GUARD`.
    pub health_gained: i32,
    /// Armor restored by `PW_GUARD`.
    pub armor_gained: i32,
    /// Number of owned weapon slots replenished by `PW_AMMOREGEN`.
    pub ammo_slots_updated: usize,
    /// Whether `EV_POWERUP_REGEN` should be emitted for the player.
    pub emit_regen_event: bool,
}

/// Outcome of planting a proximity mine via [`TeamArenaState::plant_prox_mine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProxMinePlantOutcome {
    /// Identifier of the newly planted mine.
    pub planted_id: u64,
    /// Identifier of an oldest mine evicted to honor the mine cap, if any.
    pub evicted_mine_id: Option<u64>,
}

/// Active mode-specific state inside [`TeamArenaState`].
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TeamArenaModeState {
    /// Base Quake III Arena gametype (`0..=4`); Team Arena mode objectives inactive.
    #[default]
    Inactive,
    /// One-Flag CTF (`GT_1FCTF = 5`).
    OneFlag(OneFlagMatch),
    /// Overload (`GT_OBELISK = 6`).
    Overload(OverloadMatch),
    /// Harvester (`GT_HARVESTER = 7`).
    Harvester(HarvesterMatch),
}

/// Objective transition emitted by [`TeamArenaState::check_player_objectives`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TeamArenaObjectiveEvent {
    /// One-Flag CTF neutral flag event.
    OneFlag(OneFlagEvent),
    /// Harvester skull collection, friendly return, or obelisk capture event.
    Harvester(HarvesterEvent),
}

/// Result of handling a player death or disconnect in [`TeamArenaState`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TeamArenaDeathOutcome {
    /// Dropped white flag event if the victim carried the 1FCTF neutral flag.
    pub dropped_white_flag: Option<OneFlagEvent>,
    /// Harvester skull spawn and carried-skull destruction outcome.
    pub harvester_kill: Option<HarvesterKillOutcome>,
    /// Whether an active invulnerability shield was cleared.
    pub cleared_invuln: bool,
}

/// Periodic frame-tick events emitted by [`TeamArenaState::tick_objectives`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamArenaTickOutcome {
    /// One-Flag CTF dropped flag auto-return event, if any.
    pub one_flag_returned: Option<OneFlagEvent>,
    /// Overload obelisk regeneration or respawn events.
    pub overload_events: Vec<OverloadTickEvent>,
    /// Number of expired Harvester skulls removed.
    pub expired_skulls: usize,
    /// Client slots whose invulnerability sphere expired.
    pub expired_invuln_slots: Vec<usize>,
    /// Number of map-placed Team Arena pickups that respawned.
    pub respawned_pickups: usize,
}

/// Unified Quake III: Team Arena (`MISSIONPACK`) gameplay state controller.
///
/// Tracks mode-specific state (`GT_1FCTF`, `GT_OBELISK`, `GT_HARVESTER`),
/// deployed proximity mines (with mine caps), player runes (`PW_SCOUT`,
/// `PW_GUARD`, `PW_DOUBLER`, `PW_AMMOREGEN`), active invulnerability spheres
/// (`HI_INVULNERABILITY`), and map-placed Team Arena pickups.
#[derive(Clone, Debug, PartialEq)]
pub struct TeamArenaState {
    gametype: Option<TeamArenaGameType>,
    mode: TeamArenaModeState,
    center_origin: [f32; 3],
    red_base_origin: [f32; 3],
    blue_base_origin: [f32; 3],
    prox_mines: Vec<ProxMine>,
    next_mine_id: u64,
    max_mines_per_player: usize,
    max_mines_total: usize,
    player_runes: BTreeMap<usize, PlayerRuneState>,
    invuln_shields: BTreeMap<usize, InvulnShield>,
    world_pickups: Vec<TeamArenaWorldPickup>,
}

impl Default for TeamArenaState {
    fn default() -> Self {
        Self::inactive()
    }
}

impl TeamArenaState {
    /// Creates an inactive [`TeamArenaState`] for base Quake III Arena gametypes (`0..=4`).
    #[must_use]
    pub const fn inactive() -> Self {
        Self {
            gametype: None,
            mode: TeamArenaModeState::Inactive,
            center_origin: [0.0; 3],
            red_base_origin: DEFAULT_RED_BASE,
            blue_base_origin: DEFAULT_BLUE_BASE,
            prox_mines: Vec::new(),
            next_mine_id: 1,
            max_mines_per_player: MAX_PROX_MINES_PER_PLAYER,
            max_mines_total: MAX_PROX_MINES_TOTAL,
            player_runes: BTreeMap::new(),
            invuln_shields: BTreeMap::new(),
            world_pickups: Vec::new(),
        }
    }

    /// Creates a [`TeamArenaState`] for `gametype` using explicit arena objective origins.
    #[must_use]
    pub fn new(
        gametype: i32,
        center_origin: [f32; 3],
        red_base_origin: [f32; 3],
        blue_base_origin: [f32; 3],
    ) -> Self {
        let ta_gametype = TeamArenaGameType::from_i32(gametype);
        let mode = build_mode_state(
            ta_gametype,
            center_origin,
            red_base_origin,
            blue_base_origin,
        );
        Self {
            gametype: ta_gametype,
            mode,
            center_origin,
            red_base_origin,
            blue_base_origin,
            prox_mines: Vec::new(),
            next_mine_id: 1,
            max_mines_per_player: MAX_PROX_MINES_PER_PLAYER,
            max_mines_total: MAX_PROX_MINES_TOTAL,
            player_runes: BTreeMap::new(),
            invuln_shields: BTreeMap::new(),
            world_pickups: Vec::new(),
        }
    }

    /// Builds a [`TeamArenaState`] from BSP [`SpawnVars`] and extracted [`CtfMapEntities`].
    ///
    /// Automatically falls back to CTF flag origins and their midpoint when
    /// running Team Arena gametypes on standard CTF maps without dedicated
    /// `team_*obelisk` / `team_CTF_neutralflag` entities.
    #[must_use]
    pub fn from_map(gametype: i32, raw_vars: &[SpawnVars], ctf_entities: &CtfMapEntities) -> Self {
        let map_ents = extract_team_arena_map_entities(raw_vars);
        let red_origin = map_ents
            .red_obelisk_origin
            .or(map_ents.red_flag_origin)
            .or(ctf_entities.red_flag_origin)
            .unwrap_or(DEFAULT_RED_BASE);
        let blue_origin = map_ents
            .blue_obelisk_origin
            .or(map_ents.blue_flag_origin)
            .or(ctf_entities.blue_flag_origin)
            .unwrap_or(DEFAULT_BLUE_BASE);
        let fallback_center = [
            f32::midpoint(red_origin[0], blue_origin[0]),
            f32::midpoint(red_origin[1], blue_origin[1]),
            f32::midpoint(red_origin[2], blue_origin[2]),
        ];
        let center_origin = match TeamArenaGameType::from_i32(gametype) {
            Some(TeamArenaGameType::OneFlagCtf) => map_ents
                .neutral_flag_origin
                .or(map_ents.neutral_obelisk_origin)
                .unwrap_or(fallback_center),
            Some(TeamArenaGameType::Harvester) => map_ents
                .neutral_obelisk_origin
                .or(map_ents.neutral_flag_origin)
                .unwrap_or(fallback_center),
            _ => fallback_center,
        };

        let mut state = Self::new(gametype, center_origin, red_origin, blue_origin);
        state.world_pickups = map_ents.pickups;
        state
    }

    /// Resets match scores, objectives, proximity mines, runes, and shields for `map_restart`.
    pub fn reset(&mut self) {
        self.mode = build_mode_state(
            self.gametype,
            self.center_origin,
            self.red_base_origin,
            self.blue_base_origin,
        );
        self.prox_mines.clear();
        self.next_mine_id = 1;
        self.player_runes.clear();
        self.invuln_shields.clear();
        for pickup in &mut self.world_pickups {
            pickup.respawn_at_ms = None;
        }
    }

    /// Returns the active [`TeamArenaGameType`], or `None` for base Quake III Arena modes.
    #[must_use]
    pub const fn gametype(&self) -> Option<TeamArenaGameType> {
        self.gametype
    }

    /// Returns `true` when running a Team Arena gametype (`GT_1FCTF`, `GT_OBELISK`, `GT_HARVESTER`).
    #[must_use]
    pub const fn is_active_mode(&self) -> bool {
        self.gametype.is_some()
    }

    /// Borrows the current mode-specific state.
    #[must_use]
    pub const fn mode(&self) -> &TeamArenaModeState {
        &self.mode
    }

    /// Returns the neutral center objective origin (white flag or skull generator).
    #[must_use]
    pub const fn center_origin(&self) -> [f32; 3] {
        self.center_origin
    }

    /// Returns the Red team base/obelisk origin.
    #[must_use]
    pub const fn red_base_origin(&self) -> [f32; 3] {
        self.red_base_origin
    }

    /// Returns the Blue team base/obelisk origin.
    #[must_use]
    pub const fn blue_base_origin(&self) -> [f32; 3] {
        self.blue_base_origin
    }

    /// Returns the current `(red_score, blue_score)` for the active Team Arena gametype.
    #[must_use]
    pub const fn team_scores(&self) -> (i32, i32) {
        match &self.mode {
            TeamArenaModeState::Inactive => (0, 0),
            TeamArenaModeState::OneFlag(m) => (m.red_score, m.blue_score),
            TeamArenaModeState::Overload(m) => (m.red_score, m.blue_score),
            TeamArenaModeState::Harvester(m) => (m.red_score, m.blue_score),
        }
    }

    /// Returns the authentic `CS_FLAGSTATUS` string for `GT_1FCTF` (`oneFlagStatusRemap`),
    /// or `None` when not in `GT_1FCTF`.
    #[must_use]
    pub fn flag_status_configstring(&self) -> Option<String> {
        let TeamArenaModeState::OneFlag(match_state) = &self.mode else {
            return None;
        };
        let code = match match_state.state {
            OneFlagState::AtCenter => "0",
            OneFlagState::Carried {
                team: Team::Red, ..
            } => "2",
            OneFlagState::Carried {
                team: Team::Blue, ..
            } => "3",
            OneFlagState::Carried { .. } => "1",
            OneFlagState::Dropped { .. } => "4",
        };
        Some(code.to_owned())
    }

    /// Returns the slice of currently deployed proximity mines.
    #[must_use]
    pub fn prox_mines(&self) -> &[ProxMine] {
        &self.prox_mines
    }

    /// Configures per-player and global proximity mine caps (clamped to at least `1`).
    pub fn set_prox_mine_caps(&mut self, per_player: usize, total: usize) {
        self.max_mines_per_player = per_player.max(1);
        self.max_mines_total = total.max(self.max_mines_per_player);
    }

    /// Borrows all map-placed Team Arena pickups.
    #[must_use]
    pub fn world_pickups(&self) -> &[TeamArenaWorldPickup] {
        &self.world_pickups
    }

    // -----------------------------------------------------------------------
    // Runes (`PW_SCOUT`, `PW_GUARD`, `PW_DOUBLER`, `PW_AMMOREGEN`)
    // -----------------------------------------------------------------------

    /// Returns the active [`TeamRune`] held by `slot`.
    #[must_use]
    pub fn player_rune(&self, slot: usize) -> TeamRune {
        self.player_runes
            .get(&slot)
            .map_or(TeamRune::None, |s| s.rune)
    }

    /// Grants `rune` to `slot`, applying immediate `PlayerState` updates and syncing `ps.powerups`.
    pub fn grant_rune(
        &mut self,
        slot: usize,
        ps: &mut PlayerState,
        rune: TeamRune,
        base_max_health: i32,
    ) -> RuneModifiers {
        clear_rune_powerup_slots(ps);
        let mods = apply_rune_pickup(ps, rune, base_max_health);
        if rune == TeamRune::None {
            self.player_runes.remove(&slot);
        } else {
            ps.powerups[rune.powerup_tag()] = i32::MAX;
            self.player_runes.insert(
                slot,
                PlayerRuneState {
                    rune,
                    guard_regen_residual_ms: 0,
                    ammo_regen_timers: AmmoRegenTimers::new(),
                },
            );
        }
        mods
    }

    /// Clears any persistent rune held by `slot`.
    pub fn clear_rune(&mut self, slot: usize, ps: Option<&mut PlayerState>) {
        self.player_runes.remove(&slot);
        if let Some(player_state) = ps {
            clear_rune_powerup_slots(player_state);
        }
    }

    /// Refreshes `ps.powerups[PW_*]` for `slot`'s active rune so `bg_pmove` and snapshots see it.
    pub fn sync_rune_powerup(&self, slot: usize, ps: &mut PlayerState) {
        clear_rune_powerup_slots(ps);
        let rune = self.player_rune(slot);
        if rune != TeamRune::None {
            ps.powerups[rune.powerup_tag()] = i32::MAX;
        }
    }

    /// Computes effective movement speed for `slot`, applying `PW_SCOUT` (`1.5x`) or `PW_HASTE` (`1.3x`).
    #[must_use]
    pub fn effective_speed(&self, slot: usize, base_speed: i32, haste: HasteState) -> i32 {
        match self.player_rune(slot) {
            TeamRune::Scout => {
                f64_to_i32_trunc(f64::from(base_speed) * f64::from(SCOUT_SPEED_SCALE))
            }
            _ if haste == HasteState::Active => (base_speed.saturating_mul(13)) / 10,
            _ => base_speed,
        }
    }

    /// Computes outgoing damage multiplier for `slot`, stacking `PW_DOUBLER` (`2x`) with `PW_QUAD` (`3x`).
    #[must_use]
    pub fn effective_damage_multiplier(&self, slot: usize, quad: QuadState) -> i32 {
        let mut mult: i32 = match quad {
            QuadState::Active => 3,
            QuadState::Inactive => 1,
        };
        if self.player_rune(slot) == TeamRune::Doubler {
            mult = mult.saturating_mul(2);
        }
        mult
    }

    /// Returns whether `slot` may pick up armor items (blocked by `PW_SCOUT`).
    #[must_use]
    pub fn can_pickup_armor(&self, slot: usize, current_armor: i32, base_max_health: i32) -> bool {
        let mods = apply_rune_modifiers(self.player_rune(slot), base_max_health);
        mods.can_pickup_armor(current_armor)
    }

    /// Advances passive `PW_GUARD` health/armor regeneration and `PW_AMMOREGEN` owned-weapon
    /// ammo regeneration for `slot` by `delta_ms`.
    pub fn step_player_runes(
        &mut self,
        slot: usize,
        ps: &mut PlayerState,
        delta_ms: i32,
    ) -> RuneTickOutcome {
        if delta_ms <= 0 || ps.stats[STAT_HEALTH] <= 0 {
            return RuneTickOutcome::default();
        }
        let Some(state) = self.player_runes.get_mut(&slot) else {
            return RuneTickOutcome::default();
        };

        match state.rune {
            TeamRune::Guard => step_guard_player(state, ps, delta_ms),
            TeamRune::AmmoRegen => {
                let updated = step_owned_ammo_regen(&mut state.ammo_regen_timers, ps, delta_ms);
                RuneTickOutcome {
                    ammo_slots_updated: updated,
                    ..RuneTickOutcome::default()
                }
            }
            TeamRune::None | TeamRune::Scout | TeamRune::Doubler => RuneTickOutcome::default(),
        }
    }

    // -----------------------------------------------------------------------
    // Weapons (`WP_NAILGUN`, `WP_PROX_LAUNCHER`, `WP_CHAINGUN`)
    // -----------------------------------------------------------------------

    /// Fires the Team Arena Nailgun (`NUM_NAILSHOTS = 15` nails, `20` base dmg each).
    #[must_use]
    pub fn fire_nailgun_burst(
        &self,
        owner_slot: usize,
        aim: FireAim,
        now_ms: i32,
        quad: QuadState,
        seed: &mut i32,
    ) -> [NailProjectile; NUM_NAILSHOTS] {
        let owner_id = i32::try_from(owner_slot).unwrap_or(0);
        let mult = i32_to_f32(self.effective_damage_multiplier(owner_slot, quad));
        fire_nailgun(owner_id, aim, now_ms, mult, seed)
    }

    /// Fires a single Team Arena Chaingun round (`7` base dmg, `600` spread, `30` ms base refire).
    #[must_use]
    pub fn fire_chaingun_round(
        &self,
        owner_slot: usize,
        aim: FireAim,
        quad: QuadState,
        seed: &mut i32,
    ) -> ChaingunShot {
        let owner_id = i32::try_from(owner_slot).unwrap_or(0);
        let rune = self.player_rune(owner_slot);
        let mut shot = fire_chaingun(owner_id, aim, rune, seed);
        if quad == QuadState::Active {
            shot.damage = shot.damage.saturating_mul(3);
        }
        shot.fire_interval_ms = weapon_fire_interval_ms(WP_CHAINGUN, rune, HasteState::Inactive);
        shot
    }

    /// Plants a sticky proximity mine at `origin`, enforcing per-player and arena mine caps.
    pub fn plant_prox_mine(
        &mut self,
        owner_slot: usize,
        owner_team: Team,
        origin: [f32; 3],
        now_ms: i32,
    ) -> ProxMinePlantOutcome {
        let owner_id = i32::try_from(owner_slot).unwrap_or(0);
        let mut evicted_mine_id = None;

        let owner_count = self
            .prox_mines
            .iter()
            .filter(|m| m.owner_id == owner_id)
            .count();
        if owner_count >= self.max_mines_per_player
            && let Some(pos) = self.prox_mines.iter().position(|m| m.owner_id == owner_id)
        {
            evicted_mine_id = Some(self.prox_mines.remove(pos).id);
        } else if self.prox_mines.len() >= self.max_mines_total && !self.prox_mines.is_empty() {
            evicted_mine_id = Some(self.prox_mines.remove(0).id);
        }

        let planted_id = self.next_mine_id;
        self.next_mine_id = self.next_mine_id.saturating_add(1);
        let mine = ProxMine::new(planted_id, owner_id, owner_team, origin, now_ms);
        self.prox_mines.push(mine);

        ProxMinePlantOutcome {
            planted_id,
            evicted_mine_id,
        }
    }

    /// Steps all deployed proximity mines against `combatants` at `now_ms`.
    pub fn step_prox_mines(
        &mut self,
        combatants: &[CombatantSnapshot],
        now_ms: i32,
    ) -> Vec<ProxMineEvent> {
        step_prox_mines(&mut self.prox_mines, combatants, now_ms)
    }

    // -----------------------------------------------------------------------
    // Holdables (`HI_KAMIKAZE`, `HI_INVULNERABILITY`)
    // -----------------------------------------------------------------------

    /// Triggers a Kamikaze shockwave centered at `origin` against `combatants`.
    #[must_use]
    pub fn activate_kamikaze(
        activator_slot: usize,
        origin: [f32; 3],
        combatants: &[CombatantSnapshot],
    ) -> KamikazeExplosion {
        let activator_id = i32::try_from(activator_slot).unwrap_or(0);
        trigger_kamikaze(activator_id, origin, combatants)
    }

    /// Activates a 10-second stationary reflective [`InvulnShield`] around `slot`.
    pub fn activate_invulnerability(
        &mut self,
        slot: usize,
        ps: &mut PlayerState,
        now_ms: i32,
    ) -> InvulnShield {
        let owner_id = i32::try_from(slot).unwrap_or(0);
        let shield = InvulnShield::activate(owner_id, ps.origin, now_ms);
        ps.velocity = [0.0; 3];
        ps.powerups[PW_INVULNERABILITY] = shield.expires_at_ms;
        self.invuln_shields.insert(slot, shield);
        shield
    }

    /// Returns the active [`InvulnShield`] for `slot` at `now_ms`, if any.
    #[must_use]
    pub fn active_invuln_shield(&self, slot: usize, now_ms: i32) -> Option<&InvulnShield> {
        self.invuln_shields
            .get(&slot)
            .filter(|s| s.is_active(now_ms))
    }

    /// Returns `true` if `slot` currently has an active invulnerability sphere at `now_ms`.
    #[must_use]
    pub fn is_invulnerable(&self, slot: usize, now_ms: i32) -> bool {
        self.active_invuln_shield(slot, now_ms).is_some()
    }

    /// Filters incoming damage to `victim_slot` against any active [`InvulnShield`].
    pub fn filter_incoming_damage(
        &mut self,
        victim_slot: usize,
        incoming_damage: i32,
        method_of_death: i32,
        now_ms: i32,
    ) -> ShieldDamageOutcome {
        let Some(shield) = self.invuln_shields.get_mut(&victim_slot) else {
            return ShieldDamageOutcome::PassedThrough {
                damage: incoming_damage,
            };
        };
        let outcome = shield.filter_damage(incoming_damage, method_of_death, now_ms);
        if matches!(
            outcome,
            ShieldDamageOutcome::Juiced { .. } | ShieldDamageOutcome::PassedThrough { .. }
        ) {
            self.invuln_shields.remove(&victim_slot);
        }
        outcome
    }

    /// Checks whether a projectile intersects any active [`InvulnShield`] (excluding `owner_slot`)
    /// and returns `(shield_owner_slot, ShieldReflection)`.
    #[must_use]
    pub fn reflect_projectile_off_shields(
        &self,
        projectile_origin: [f32; 3],
        projectile_velocity: [f32; 3],
        owner_slot: usize,
        now_ms: i32,
    ) -> Option<(usize, ShieldReflection)> {
        for (&slot, shield) in &self.invuln_shields {
            if slot == owner_slot {
                continue;
            }
            if let Some(reflection) =
                shield.reflect_projectile(projectile_origin, projectile_velocity, now_ms)
            {
                return Some((slot, reflection));
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // Map Pickups & Gametype Objectives (`GT_1FCTF`, `GT_OBELISK`, `GT_HARVESTER`)
    // -----------------------------------------------------------------------

    /// Evaluates player touches against map-placed Team Arena pickups at `origin`.
    pub fn touch_world_pickups(
        &mut self,
        slot: usize,
        ps: &mut PlayerState,
        origin: [f32; 3],
        base_max_health: i32,
        now_ms: i32,
    ) -> Vec<String> {
        let mut collected = Vec::new();
        let mut granted_rune = None;
        for pickup in &mut self.world_pickups {
            if pickup.respawn_at_ms.is_some() {
                continue;
            }
            if !point_near_objective(origin, pickup.origin) {
                continue;
            }
            match pickup.kind {
                TeamArenaPickupKind::Rune(rune) => {
                    granted_rune = Some(rune);
                }
                TeamArenaPickupKind::Weapon { weapon, ammo } => {
                    if weapon < ps.ammo.len() {
                        ps.stats[STAT_WEAPONS] |= 1_i32 << weapon;
                        ps.ammo[weapon] = ps.ammo[weapon].saturating_add(ammo).min(200);
                    }
                }
                TeamArenaPickupKind::Holdable(holdable) => {
                    if ps.stats[STAT_HOLDABLE_ITEM] != 0 {
                        continue;
                    }
                    holdable.grant_to_player_state(ps);
                }
            }
            pickup.respawn_at_ms = Some(now_ms.saturating_add(pickup.respawn_delay_ms));
            collected.push(pickup.classname.clone());
        }
        if let Some(rune) = granted_rune {
            let _ = self.grant_rune(slot, ps, rune, base_max_health);
        }
        collected
    }

    /// Evaluates player touches against active `GT_1FCTF` or `GT_HARVESTER` objectives.
    pub fn check_player_objectives(
        &mut self,
        slot: usize,
        team: Team,
        origin: [f32; 3],
    ) -> Vec<TeamArenaObjectiveEvent> {
        let player_id = i32::try_from(slot).unwrap_or(0);
        let mut events = Vec::new();
        match &mut self.mode {
            TeamArenaModeState::OneFlag(one_flag) => {
                check_one_flag_touch(one_flag, player_id, team, origin, &mut events);
            }
            TeamArenaModeState::Harvester(harvester) => {
                check_harvester_touch(
                    harvester,
                    self.red_base_origin,
                    self.blue_base_origin,
                    player_id,
                    team,
                    origin,
                    &mut events,
                );
            }
            TeamArenaModeState::Inactive | TeamArenaModeState::Overload(_) => {}
        }
        events
    }

    /// Applies direct damage to `target_team`'s obelisk in `GT_OBELISK`.
    pub fn damage_obelisk(
        &mut self,
        target_team: Team,
        attacker_slot: usize,
        attacker_team: Team,
        damage: i32,
        now_ms: i32,
    ) -> Option<OverloadDamageOutcome> {
        let TeamArenaModeState::Overload(overload) = &mut self.mode else {
            return None;
        };
        let attacker_id = i32::try_from(attacker_slot).unwrap_or(0);
        Some(overload.damage_obelisk(target_team, attacker_id, attacker_team, damage, now_ms))
    }

    /// Checks whether a hitscan ray from `start` to `end` strikes the enemy obelisk in `GT_OBELISK`
    /// and applies `damage` if hit.
    pub fn damage_obelisk_ray(
        &mut self,
        attacker_slot: usize,
        attacker_team: Team,
        start: [f32; 3],
        end: [f32; 3],
        damage: i32,
        now_ms: i32,
    ) -> Option<OverloadDamageOutcome> {
        let enemy_team = enemy_team_if_playing(attacker_team)?;
        let obelisk_origin = self.obelisk_origin_if_intact(enemy_team)?;
        if !segment_intersects_obelisk(start, end, obelisk_origin) {
            return None;
        }
        self.damage_obelisk(enemy_team, attacker_slot, attacker_team, damage, now_ms)
    }

    /// Checks whether a point or splash blast at `blast_origin` with `radius` hits the enemy obelisk
    /// in `GT_OBELISK` and applies linearly fallen-off damage.
    pub fn damage_obelisk_radius(
        &mut self,
        attacker_slot: usize,
        attacker_team: Team,
        blast_origin: [f32; 3],
        radius: f32,
        max_damage: i32,
        now_ms: i32,
    ) -> Option<OverloadDamageOutcome> {
        if radius <= 0.0 || max_damage <= 0 {
            return None;
        }
        let enemy_team = enemy_team_if_playing(attacker_team)?;
        let obelisk_origin = self.obelisk_origin_if_intact(enemy_team)?;
        let center = [
            obelisk_origin[0],
            obelisk_origin[1],
            obelisk_origin[2] + OBELISK_MAXS[2] * 0.5,
        ];
        let dist = distance_3d(blast_origin, center);
        if dist >= radius {
            return None;
        }
        let falloff = 1.0 - (dist / radius);
        let scaled = f64_to_i32_trunc(f64::from(max_damage) * f64::from(falloff));
        if scaled <= 0 {
            return None;
        }
        self.damage_obelisk(enemy_team, attacker_slot, attacker_team, scaled, now_ms)
    }

    /// Handles a player death in Team Arena modes (drops 1FCTF white flag, spawns Harvester skull
    /// & clears victim's carried skulls, clears active invulnerability shield).
    pub fn on_player_killed(
        &mut self,
        victim_slot: usize,
        victim_team: Team,
        origin: [f32; 3],
        now_ms: i32,
    ) -> TeamArenaDeathOutcome {
        let victim_id = i32::try_from(victim_slot).unwrap_or(0);
        let cleared_invuln = self.invuln_shields.remove(&victim_slot).is_some();
        let mut dropped_white_flag = None;
        let mut harvester_kill = None;

        match &mut self.mode {
            TeamArenaModeState::OneFlag(one_flag) => {
                let ev = one_flag.drop_flag(victim_id, origin, now_ms);
                if ev != OneFlagEvent::Ignored {
                    dropped_white_flag = Some(ev);
                }
            }
            TeamArenaModeState::Harvester(harvester) => {
                harvester_kill = Some(harvester.on_player_killed(victim_id, victim_team, now_ms));
            }
            TeamArenaModeState::Inactive | TeamArenaModeState::Overload(_) => {}
        }

        TeamArenaDeathOutcome {
            dropped_white_flag,
            harvester_kill,
            cleared_invuln,
        }
    }

    /// Handles player disconnect or team switch (drops carried 1FCTF flag, clears carried skulls,
    /// clears invulnerability shield and rune).
    pub fn on_player_leave_or_switch(
        &mut self,
        slot: usize,
        origin: [f32; 3],
        now_ms: i32,
    ) -> TeamArenaDeathOutcome {
        let player_id = i32::try_from(slot).unwrap_or(0);
        let cleared_invuln = self.invuln_shields.remove(&slot).is_some();
        self.player_runes.remove(&slot);

        let mut dropped_white_flag = None;
        if let TeamArenaModeState::OneFlag(one_flag) = &mut self.mode {
            let ev = one_flag.drop_flag(player_id, origin, now_ms);
            if ev != OneFlagEvent::Ignored {
                dropped_white_flag = Some(ev);
            }
        }
        TeamArenaDeathOutcome {
            dropped_white_flag,
            harvester_kill: None,
            cleared_invuln,
        }
    }

    /// Advances all periodic Team Arena timers to `now_ms`:
    /// - `GT_1FCTF` dropped flag auto-return (`30s`)
    /// - `GT_OBELISK` obelisk regeneration (`15 HP/s` after `3s` cooldown) and respawn (`10s`)
    /// - `GT_HARVESTER` skull expiration (`30s`)
    /// - Invulnerability sphere expiration (`10s`)
    /// - Map-placed Team Arena pickup respawns
    pub fn tick_objectives(&mut self, now_ms: i32) -> TeamArenaTickOutcome {
        let mut out = TeamArenaTickOutcome::default();

        match &mut self.mode {
            TeamArenaModeState::OneFlag(one_flag) => {
                let ev = one_flag.tick_auto_return(now_ms);
                if ev != OneFlagEvent::Ignored {
                    out.one_flag_returned = Some(ev);
                }
            }
            TeamArenaModeState::Overload(overload) => {
                out.overload_events = overload.tick(now_ms);
            }
            TeamArenaModeState::Harvester(harvester) => {
                out.expired_skulls = harvester.tick_expired_skulls(now_ms);
            }
            TeamArenaModeState::Inactive => {}
        }

        let expired_slots: Vec<usize> = self
            .invuln_shields
            .iter()
            .filter_map(|(&slot, shield)| (!shield.is_active(now_ms)).then_some(slot))
            .collect();
        for slot in &expired_slots {
            self.invuln_shields.remove(slot);
        }
        out.expired_invuln_slots = expired_slots;

        for pickup in &mut self.world_pickups {
            if let Some(respawn_ms) = pickup.respawn_at_ms
                && now_ms >= respawn_ms
            {
                pickup.respawn_at_ms = None;
                out.respawned_pickups = out.respawned_pickups.saturating_add(1);
            }
        }

        out
    }

    fn obelisk_origin_if_intact(&self, team: Team) -> Option<[f32; 3]> {
        let TeamArenaModeState::Overload(overload) = &self.mode else {
            return None;
        };
        let obelisk = overload.obelisk(team)?;
        (!obelisk.destroyed).then_some(obelisk.origin)
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn build_mode_state(
    gametype: Option<TeamArenaGameType>,
    center_origin: [f32; 3],
    red_base_origin: [f32; 3],
    blue_base_origin: [f32; 3],
) -> TeamArenaModeState {
    match gametype {
        None => TeamArenaModeState::Inactive,
        Some(TeamArenaGameType::OneFlagCtf) => TeamArenaModeState::OneFlag(OneFlagMatch::new(
            center_origin,
            red_base_origin,
            blue_base_origin,
        )),
        Some(TeamArenaGameType::Obelisk) => {
            TeamArenaModeState::Overload(OverloadMatch::new(red_base_origin, blue_base_origin))
        }
        Some(TeamArenaGameType::Harvester) => {
            TeamArenaModeState::Harvester(HarvesterMatch::new(center_origin))
        }
    }
}

fn clear_rune_powerup_slots(ps: &mut PlayerState) {
    ps.powerups[PW_SCOUT] = 0;
    ps.powerups[PW_GUARD] = 0;
    ps.powerups[PW_DOUBLER] = 0;
    ps.powerups[PW_AMMOREGEN] = 0;
}

fn step_guard_player(
    state: &mut PlayerRuneState,
    ps: &mut PlayerState,
    delta_ms: i32,
) -> RuneTickOutcome {
    let max_health = ps.stats[STAT_MAX_HEALTH].max(GUARD_MAX_HEALTH);
    let max_armor = max_health.max(GUARD_MAX_ARMOR);
    let mut residual = state.guard_regen_residual_ms;
    let mut armor_residual = state.guard_regen_residual_ms;

    let mut health = ps.stats[STAT_HEALTH];
    let health_gained = step_guard_health_regen(&mut health, &mut residual, delta_ms, max_health);
    ps.stats[STAT_HEALTH] = health;

    armor_residual = armor_residual.saturating_add(delta_ms);
    let mut armor_gained = 0;
    while armor_residual >= GUARD_REGEN_INTERVAL_MS {
        armor_residual -= GUARD_REGEN_INTERVAL_MS;
        if ps.stats[STAT_ARMOR] < max_armor {
            let next = ps.stats[STAT_ARMOR]
                .saturating_add(GUARD_ARMOR_REGEN_RATE)
                .min(max_armor);
            armor_gained += next - ps.stats[STAT_ARMOR];
            ps.stats[STAT_ARMOR] = next;
        }
    }
    state.guard_regen_residual_ms = residual;

    RuneTickOutcome {
        health_gained,
        armor_gained,
        ammo_slots_updated: 0,
        emit_regen_event: health_gained > 0 || armor_gained > 0,
    }
}

fn step_owned_ammo_regen(
    timers: &mut AmmoRegenTimers,
    ps: &mut PlayerState,
    delta_ms: i32,
) -> usize {
    let weapons_mask = ps.stats[STAT_WEAPONS];
    let mut slots_updated = 0;
    for spec in AMMO_REGEN_TABLE {
        let slot = spec.weapon;
        if slot >= ps.ammo.len() || (weapons_mask & (1_i32 << slot)) == 0 {
            timers.ammo_times_ms[slot] = 0;
            continue;
        }
        timers.ammo_times_ms[slot] = timers.ammo_times_ms[slot].saturating_add(delta_ms);
        if ps.ammo[slot] >= spec.max_ammo || ps.ammo[slot] < 0 {
            timers.ammo_times_ms[slot] = 0;
            continue;
        }
        if timers.ammo_times_ms[slot] >= spec.interval_ms {
            let mut ticks = 0;
            while timers.ammo_times_ms[slot] >= spec.interval_ms {
                timers.ammo_times_ms[slot] -= spec.interval_ms;
                ticks += 1;
            }
            let added = spec.increment.saturating_mul(ticks);
            let next = ps.ammo[slot].saturating_add(added).min(spec.max_ammo);
            if next > ps.ammo[slot] {
                ps.ammo[slot] = next;
                slots_updated += 1;
            }
        }
    }
    slots_updated
}

fn check_one_flag_touch(
    one_flag: &mut OneFlagMatch,
    player_id: i32,
    team: Team,
    origin: [f32; 3],
    events: &mut Vec<TeamArenaObjectiveEvent>,
) {
    match one_flag.state {
        OneFlagState::AtCenter => {
            if point_near_objective(origin, one_flag.center_origin) {
                let ev = one_flag.touch_white_flag(player_id, team);
                if ev != OneFlagEvent::Ignored {
                    events.push(TeamArenaObjectiveEvent::OneFlag(ev));
                }
            }
        }
        OneFlagState::Dropped {
            origin: flag_origin,
            ..
        } => {
            if point_near_objective(origin, flag_origin) {
                let ev = one_flag.touch_white_flag(player_id, team);
                if ev != OneFlagEvent::Ignored {
                    events.push(TeamArenaObjectiveEvent::OneFlag(ev));
                }
            }
        }
        OneFlagState::Carried { carrier_id, .. } if carrier_id == player_id => {
            let enemy_base = match team {
                Team::Red => Some((Team::Blue, one_flag.blue_base_origin)),
                Team::Blue => Some((Team::Red, one_flag.red_base_origin)),
                Team::Free | Team::Spectator => None,
            };
            if let Some((enemy_team, base_origin)) = enemy_base
                && point_near_objective(origin, base_origin)
            {
                let ev = one_flag.touch_enemy_base(player_id, team, enemy_team);
                if ev != OneFlagEvent::Ignored {
                    events.push(TeamArenaObjectiveEvent::OneFlag(ev));
                }
            }
        }
        OneFlagState::Carried { .. } => {}
    }
}

fn check_harvester_touch(
    harvester: &mut HarvesterMatch,
    red_obelisk_origin: [f32; 3],
    blue_obelisk_origin: [f32; 3],
    player_id: i32,
    team: Team,
    origin: [f32; 3],
    events: &mut Vec<TeamArenaObjectiveEvent>,
) {
    let touched_ids: Vec<u64> = harvester
        .active_skulls()
        .iter()
        .filter(|s| point_near_objective(origin, s.origin))
        .map(|s| s.id)
        .collect();
    for skull_id in touched_ids {
        let ev = harvester.touch_skull(player_id, team, skull_id);
        if ev != HarvesterEvent::Ignored {
            events.push(TeamArenaObjectiveEvent::Harvester(ev));
        }
    }

    if harvester.carried_skulls(player_id) > 0 {
        let enemy_obelisk = match team {
            Team::Red => Some((Team::Blue, blue_obelisk_origin)),
            Team::Blue => Some((Team::Red, red_obelisk_origin)),
            Team::Free | Team::Spectator => None,
        };
        if let Some((obelisk_team, obelisk_origin)) = enemy_obelisk
            && point_near_obelisk(origin, obelisk_origin)
        {
            let ev = harvester.touch_obelisk(player_id, team, obelisk_team);
            if ev != HarvesterEvent::Ignored {
                events.push(TeamArenaObjectiveEvent::Harvester(ev));
            }
        }
    }
}

fn point_near_objective(player_origin: [f32; 3], target_origin: [f32; 3]) -> bool {
    let pmin = [
        player_origin[0] - 15.0,
        player_origin[1] - 15.0,
        player_origin[2] - 24.0,
    ];
    let pmax = [
        player_origin[0] + 15.0,
        player_origin[1] + 15.0,
        player_origin[2] + 32.0,
    ];
    let tmin = [
        target_origin[0] - OBJECTIVE_TOUCH_HALF_XY,
        target_origin[1] - OBJECTIVE_TOUCH_HALF_XY,
        target_origin[2] - OBJECTIVE_TOUCH_HALF_Z,
    ];
    let tmax = [
        target_origin[0] + OBJECTIVE_TOUCH_HALF_XY,
        target_origin[1] + OBJECTIVE_TOUCH_HALF_XY,
        target_origin[2] + OBJECTIVE_TOUCH_HALF_Z,
    ];
    bounds_intersect(&pmin, &pmax, &tmin, &tmax)
}

fn point_near_obelisk(player_origin: [f32; 3], obelisk_origin: [f32; 3]) -> bool {
    let pmin = [
        player_origin[0] - 15.0,
        player_origin[1] - 15.0,
        player_origin[2] - 24.0,
    ];
    let pmax = [
        player_origin[0] + 15.0,
        player_origin[1] + 15.0,
        player_origin[2] + 32.0,
    ];
    let omin = [
        obelisk_origin[0] + OBELISK_MINS[0] - 16.0,
        obelisk_origin[1] + OBELISK_MINS[1] - 16.0,
        obelisk_origin[2] + OBELISK_MINS[2] - 8.0,
    ];
    let omax = [
        obelisk_origin[0] + OBELISK_MAXS[0] + 16.0,
        obelisk_origin[1] + OBELISK_MAXS[1] + 16.0,
        obelisk_origin[2] + OBELISK_MAXS[2] + 8.0,
    ];
    bounds_intersect(&pmin, &pmax, &omin, &omax)
}

fn segment_intersects_obelisk(start: [f32; 3], end: [f32; 3], obelisk_origin: [f32; 3]) -> bool {
    let bmin = vector_add(&obelisk_origin, &OBELISK_MINS);
    let bmax = vector_add(&obelisk_origin, &OBELISK_MAXS);
    let dir = vector_subtract(&end, &start);
    let mut tmin = 0.0_f32;
    let mut tmax = 1.0_f32;

    for axis in 0..3 {
        if dir[axis].abs() < 1.0e-6 {
            if start[axis] < bmin[axis] || start[axis] > bmax[axis] {
                return false;
            }
        } else {
            let inv_d = 1.0 / dir[axis];
            let mut t1 = (bmin[axis] - start[axis]) * inv_d;
            let mut t2 = (bmax[axis] - start[axis]) * inv_d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return false;
            }
        }
    }
    true
}

const fn enemy_team_if_playing(team: Team) -> Option<Team> {
    match team {
        Team::Red => Some(Team::Blue),
        Team::Blue => Some(Team::Red),
        Team::Free | Team::Spectator => None,
    }
}

fn distance_3d(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = vector_subtract(&a, &b);
    vector_length(&d)
}

#[expect(
    clippy::cast_precision_loss,
    clippy::as_conversions,
    reason = "Small integer combat damage multipliers convert cleanly to single-precision float."
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bg_public::{MOD_ROCKET, WP_MACHINEGUN, WP_ROCKET_LAUNCHER};
    use crate::g_team::CTF_CAPTURE_BONUS;

    fn forward_aim() -> FireAim {
        FireAim::new(
            [0.0, 0.0, 26.0],
            [1.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 0.0, 1.0],
        )
    }

    #[test]
    fn one_flag_ctf_pickup_capture_drop_and_auto_return() {
        let center = [0.0, 0.0, 0.0];
        let red_base = [-400.0, 0.0, 0.0];
        let blue_base = [400.0, 0.0, 0.0];
        let mut state = TeamArenaState::new(GT_1FCTF, center, red_base, blue_base);

        assert_eq!(
            state.flag_status_configstring().as_deref(),
            Some("0"),
            "1FCTF white flag starts at center ('0')"
        );

        let picked = state.check_player_objectives(0, Team::Red, center);
        assert_eq!(
            picked,
            vec![TeamArenaObjectiveEvent::OneFlag(OneFlagEvent::PickedUp {
                carrier_id: 0,
                team: Team::Red,
                source: FlagPickupSource::Center,
            })],
            "Red player must pick up white flag at center"
        );
        assert_eq!(
            state.flag_status_configstring().as_deref(),
            Some("2"),
            "CS_FLAGSTATUS must report '2' while Red carries the white flag"
        );

        let own_base_touch = state.check_player_objectives(0, Team::Red, red_base);
        assert!(
            own_base_touch.is_empty(),
            "Touching own base must not score in 1FCTF"
        );

        let captured = state.check_player_objectives(0, Team::Red, blue_base);
        assert_eq!(
            captured,
            vec![TeamArenaObjectiveEvent::OneFlag(OneFlagEvent::Captured {
                carrier_id: 0,
                scoring_team: Team::Red,
                new_team_score: 1,
                player_bonus: CTF_CAPTURE_BONUS,
            })],
            "Carrying white flag to Blue base must score 1 point for Red"
        );
        assert_eq!(state.team_scores(), (1, 0), "Red score must equal 1");
        assert_eq!(
            state.flag_status_configstring().as_deref(),
            Some("0"),
            "White flag resets to center after capture"
        );

        let _ = state.check_player_objectives(1, Team::Blue, center);
        assert_eq!(
            state.flag_status_configstring().as_deref(),
            Some("3"),
            "CS_FLAGSTATUS must report '3' while Blue carries the white flag"
        );
        let death = state.on_player_killed(1, Team::Blue, [100.0, 20.0, 0.0], 5_000);
        assert!(
            matches!(
                death.dropped_white_flag,
                Some(OneFlagEvent::Dropped {
                    carrier_id: 1,
                    team: Team::Blue,
                    ..
                })
            ),
            "Carrier death must drop the white flag"
        );
        assert_eq!(
            state.flag_status_configstring().as_deref(),
            Some("4"),
            "CS_FLAGSTATUS must report '4' while white flag is dropped"
        );

        let before = state.tick_objectives(5_000 + ONE_FLAG_RETURN_TIME_MS - 1);
        assert!(
            before.one_flag_returned.is_none(),
            "Flag must not auto-return before timeout"
        );
        let after = state.tick_objectives(5_000 + ONE_FLAG_RETURN_TIME_MS);
        assert!(
            matches!(
                after.one_flag_returned,
                Some(OneFlagEvent::AutoReturned { .. })
            ),
            "Flag must auto-return to center at 30 seconds"
        );
        assert_eq!(
            state.flag_status_configstring().as_deref(),
            Some("0"),
            "CS_FLAGSTATUS must return to '0' after auto-return"
        );
    }

    #[test]
    fn overload_obelisk_damage_regen_destruction_and_respawn() {
        let mut state =
            TeamArenaState::new(GT_OBELISK, [0.0; 3], [-500.0, 0.0, 0.0], [500.0, 0.0, 0.0]);

        let ff = state.damage_obelisk(Team::Red, 0, Team::Red, 200, 1_000);
        assert_eq!(
            ff,
            Some(OverloadDamageOutcome::Ignored),
            "Friendly fire must not damage own obelisk"
        );

        let ray_hit = state.damage_obelisk_ray(
            0,
            Team::Red,
            [400.0, 0.0, 30.0],
            [600.0, 0.0, 30.0],
            100,
            1_000,
        );
        assert!(
            matches!(
                ray_hit,
                Some(OverloadDamageOutcome::Damaged {
                    target_team: Team::Blue,
                    remaining_health: 2_400,
                    ..
                })
            ),
            "Ray intersecting Blue obelisk must reduce its health from 2500 to 2400"
        );

        let no_regen = state.tick_objectives(1_000 + OBELISK_REGEN_COOLDOWN_MS - 1);
        assert!(
            no_regen.overload_events.is_empty(),
            "Obelisk must not regenerate during 3s damage cooldown"
        );

        let regened = state.tick_objectives(1_000 + OBELISK_REGEN_COOLDOWN_MS);
        assert_eq!(
            regened.overload_events,
            vec![OverloadTickEvent::Regenerated {
                team: Team::Blue,
                healed: OBELISK_REGEN_RATE,
                new_health: 2_400 + OBELISK_REGEN_RATE,
            }],
            "Obelisk must regenerate 15 HP once cooldown expires"
        );

        let destroyed = state.damage_obelisk(Team::Blue, 0, Team::Red, 5_000, 6_000);
        assert!(
            matches!(
                destroyed,
                Some(OverloadDamageOutcome::Destroyed {
                    target_team: Team::Blue,
                    scoring_team: Team::Red,
                    new_team_score: 1,
                    ..
                })
            ),
            "Reducing Blue obelisk to 0 HP must destroy it and score 1 point for Red"
        );
        assert_eq!(state.team_scores(), (1, 0), "Red score must be 1");

        let respawned = state.tick_objectives(6_000 + OBELISK_RESPAWN_DELAY_MS);
        assert_eq!(
            respawned.overload_events,
            vec![OverloadTickEvent::Respawned {
                team: Team::Blue,
                health: OBELISK_DEFAULT_HEALTH,
            }],
            "Destroyed obelisk must respawn at full 2500 HP after respawn delay"
        );
    }

    #[test]
    fn harvester_skull_spawn_cap_capture_and_death_clear() {
        let center = [0.0, 0.0, 0.0];
        let red_base = [-500.0, 0.0, 0.0];
        let blue_base = [500.0, 0.0, 0.0];
        let mut state = TeamArenaState::new(GT_HARVESTER, center, red_base, blue_base);

        // Spawn 11 Blue skulls by killing Blue players, verifying MAX_SKULLTRAIL (10) cap.
        for i in 0..11_i32 {
            let death = state.on_player_killed(2, Team::Blue, [10.0, 0.0, 0.0], 1_000 + i * 10);
            assert!(
                death.harvester_kill.and_then(|k| k.spawned_skull).is_some(),
                "Killing Blue player must spawn a Blue skull at center generator"
            );
        }

        let skull_pos = [0.0, 0.0, HARVESTER_SPAWN_Z_OFFSET];
        let events = state.check_player_objectives(0, Team::Red, skull_pos);
        let collected_count = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    TeamArenaObjectiveEvent::Harvester(HarvesterEvent::SkullCollected { .. })
                )
            })
            .count();
        let cap_hit = events.iter().any(|e| {
            matches!(
                e,
                TeamArenaObjectiveEvent::Harvester(HarvesterEvent::CarryLimitReached {
                    carried_total: MAX_SKULLTRAIL,
                    ..
                })
            )
        });
        assert_eq!(
            collected_count, MAX_SKULLTRAIL,
            "Player may collect at most MAX_SKULLTRAIL (10) skulls"
        );
        assert!(cap_hit, "11th skull must trigger CarryLimitReached");

        // Score all 10 skulls at the Blue obelisk.
        let scored = state.check_player_objectives(0, Team::Red, blue_base);
        assert_eq!(
            scored,
            vec![TeamArenaObjectiveEvent::Harvester(
                HarvesterEvent::SkullsCaptured {
                    player_id: 0,
                    scoring_team: Team::Red,
                    skulls_scored: MAX_SKULLTRAIL,
                    new_team_score: 10,
                    player_bonus: CTF_CAPTURE_BONUS * 10,
                }
            )],
            "Touching enemy obelisk with 10 skulls must score 10 team points"
        );
        assert_eq!(state.team_scores(), (10, 0), "Red score must be 10");

        // Pick up the remaining 11th skull, then die -> carried skull cleared & Red skull spawned.
        let _ = state.check_player_objectives(0, Team::Red, skull_pos);
        let death = state.on_player_killed(0, Team::Red, [0.0; 3], 5_000);
        let Some(kill_out) = death.harvester_kill else {
            panic!("Harvester death must return HarvesterKillOutcome");
        };
        assert_eq!(
            kill_out.destroyed_carried_skulls, 1,
            "Dying must clear/destroy carried skulls"
        );
        assert!(
            kill_out.spawned_skull.is_some_and(|s| s.team == Team::Red),
            "Red player death must spawn a Red skull at center"
        );
    }

    #[test]
    fn team_arena_weapons_nailgun_prox_launcher_and_chaingun() {
        let mut state = TeamArenaState::inactive();
        let mut ps = PlayerState::default();
        let mut seed = 1337;

        // Nailgun: 15 nails, 20 dmg each, 1000 ms base refire.
        let nails =
            state.fire_nailgun_burst(0, forward_aim(), 2_000, QuadState::Inactive, &mut seed);
        assert_eq!(nails.len(), NUM_NAILSHOTS, "Nailgun must fire 15 nails");
        assert!(
            nails
                .iter()
                .all(|n| n.damage == NAILGUN_DAMAGE && n.method_of_death == MOD_NAIL),
            "Each nail must deal 20 base damage with MOD_NAIL"
        );
        assert_eq!(
            weapon_fire_interval_ms(WP_NAILGUN, TeamRune::None, HasteState::Inactive),
            1_000,
            "Nailgun refire must be 1000 ms"
        );

        // Chaingun: 30 ms refire, 7 dmg, wide spread, Doubler scales to 14.
        let shot = state.fire_chaingun_round(0, forward_aim(), QuadState::Inactive, &mut seed);
        assert_eq!(shot.damage, CHAINGUN_DAMAGE, "Chaingun base dmg must be 7");
        assert_eq!(
            shot.fire_interval_ms, CHAINGUN_FIRE_INTERVAL_MS,
            "Chaingun base refire must be 30 ms"
        );
        let _ = state.grant_rune(0, &mut ps, TeamRune::Doubler, 100);
        let doubled = state.fire_chaingun_round(0, forward_aim(), QuadState::Inactive, &mut seed);
        assert_eq!(doubled.damage, 14, "Doubler must double chaingun dmg to 14");

        // Prox Launcher: arming delay, friendly-safe trigger, enemy trigger + 100 splash dmg, cap.
        state.set_prox_mine_caps(2, 4);
        let p1 = state.plant_prox_mine(0, Team::Red, [0.0, 0.0, 0.0], 1_000);
        let p2 = state.plant_prox_mine(0, Team::Red, [300.0, 0.0, 0.0], 1_100);
        let p3 = state.plant_prox_mine(0, Team::Red, [600.0, 0.0, 0.0], 1_200);
        assert_eq!(
            p3.evicted_mine_id,
            Some(p1.planted_id),
            "Planting beyond max_mines_per_player must evict oldest mine"
        );
        assert_eq!(
            state.prox_mines().len(),
            2,
            "Mine count must respect per-player cap"
        );

        let friendly = CombatantSnapshot {
            id: 5,
            team: Team::Red,
            origin: [310.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        };
        let enemy = CombatantSnapshot {
            id: 6,
            team: Team::Blue,
            origin: [300.0, 0.0, 0.0],
            life: CombatantLife::Alive,
        };

        // Arm at plant_time + 3000 ms; friendly next to mine must NOT trigger it.
        let armed = state.step_prox_mines(&[friendly], 1_100 + PROX_MINE_ARM_TIME_MS);
        assert!(
            armed.iter().any(
                |e| matches!(e, ProxMineEvent::Armed { mine_id } if *mine_id == p2.planted_id)
            ),
            "Mine must arm after arming delay"
        );
        assert!(
            !armed
                .iter()
                .any(|e| matches!(e, ProxMineEvent::Triggered { .. })),
            "Teammate must never trigger a friendly proximity mine"
        );

        // Enemy enters trigger radius -> triggers -> detonates 500 ms later for 100 dmg.
        let trig = state.step_prox_mines(&[enemy], 5_000);
        assert!(
            trig.iter().any(|e| matches!(
                e,
                ProxMineEvent::Triggered { mine_id, triggered_by: 6, .. } if *mine_id == p2.planted_id
            )),
            "Enemy inside trigger radius must trigger armed mine"
        );
        let det = state.step_prox_mines(&[enemy], 5_000 + PROX_MINE_TRIGGER_FUSE_MS);
        let hit_dmg = det.iter().find_map(|e| match e {
            ProxMineEvent::Detonated { hits, .. } => hits.first().map(|h| h.damage),
            _ => None,
        });
        assert_eq!(
            hit_dmg,
            Some(PROX_MINE_SPLASH_DAMAGE),
            "Direct enemy on detonating proximity mine must take 100 splash damage"
        );
    }

    #[test]
    fn all_four_team_arena_runes_work_end_to_end() {
        let mut state = TeamArenaState::inactive();
        let mut ps = PlayerState::default();

        // 1. PW_SCOUT: 1.5x speed, ~0.66x weapon time, no armor pickup.
        let _ = state.grant_rune(0, &mut ps, TeamRune::Scout, 100);
        assert_eq!(
            state.effective_speed(0, 320, HasteState::Inactive),
            480,
            "Scout must multiply 320 speed by 1.5x to 480"
        );
        assert_eq!(
            weapon_fire_interval_ms(WP_NAILGUN, TeamRune::Scout, HasteState::Inactive),
            666,
            "Scout must scale 1000 ms weapon time to 666 ms (0.66x)"
        );
        assert!(
            !state.can_pickup_armor(0, 0, 100),
            "Scout must forbid armor pickups"
        );

        // 2. PW_GUARD: max health/armor raised to 200 + passive health AND armor regen.
        let _ = state.grant_rune(0, &mut ps, TeamRune::Guard, 100);
        assert_eq!(ps.stats[STAT_MAX_HEALTH], 200, "Guard max health is 200");
        assert_eq!(ps.stats[STAT_HEALTH], 200, "Guard fills health to 200");
        assert_eq!(ps.stats[STAT_ARMOR], 200, "Guard fills armor to 200");
        ps.stats[STAT_HEALTH] = 80;
        ps.stats[STAT_ARMOR] = 150;
        let tick = state.step_player_runes(0, &mut ps, 1_000);
        assert_eq!(tick.health_gained, 15, "Guard regens +15 HP/s below 100");
        assert_eq!(tick.armor_gained, 5, "Guard regens +5 armor/s below 200");
        assert_eq!(ps.stats[STAT_HEALTH], 95, "Health updated to 95");
        assert_eq!(ps.stats[STAT_ARMOR], 155, "Armor updated to 155");

        // 3. PW_DOUBLER: 2x damage (stacks with Quad to 6x).
        let _ = state.grant_rune(0, &mut ps, TeamRune::Doubler, 100);
        assert_eq!(
            state.effective_damage_multiplier(0, QuadState::Inactive),
            2,
            "Doubler alone gives 2x outgoing damage"
        );
        assert_eq!(
            state.effective_damage_multiplier(0, QuadState::Active),
            6,
            "Doubler + Quad gives 6x outgoing damage"
        );

        // 4. PW_AMMOREGEN: regenerates ONLY owned weapons + 0.77x weapon time.
        let _ = state.grant_rune(0, &mut ps, TeamRune::AmmoRegen, 100);
        ps.stats[STAT_WEAPONS] = (1 << WP_MACHINEGUN) | (1 << WP_CHAINGUN);
        ps.ammo[WP_MACHINEGUN] = 10;
        ps.ammo[WP_CHAINGUN] = 10;
        ps.ammo[WP_ROCKET_LAUNCHER] = 0; // not owned!
        let ammo_tick = state.step_player_runes(0, &mut ps, 2_000);
        assert_eq!(
            ammo_tick.ammo_slots_updated, 2,
            "Only the 2 owned weapons must regenerate ammo"
        );
        assert_eq!(ps.ammo[WP_MACHINEGUN], 18, "MG regens +4/s * 2s = +8");
        assert_eq!(ps.ammo[WP_CHAINGUN], 20, "Chaingun regens +5/s * 2s = +10");
        assert_eq!(
            ps.ammo[WP_ROCKET_LAUNCHER], 0,
            "Unowned Rocket Launcher must not regenerate ammo"
        );
        assert_eq!(
            weapon_fire_interval_ms(WP_NAILGUN, TeamRune::AmmoRegen, HasteState::Inactive),
            769,
            "AmmoRegen must scale 1000 ms weapon time to 769 ms (~0.77x)"
        );
    }

    #[test]
    fn holdables_kamikaze_and_invulnerability_sphere() {
        let mut state = TeamArenaState::inactive();
        let mut ps = PlayerState {
            origin: [100.0, 0.0, 0.0],
            velocity: [300.0, 0.0, 0.0],
            ..PlayerState::default()
        };

        // HI_KAMIKAZE shockwave blast radius & damage.
        let targets = [
            CombatantSnapshot {
                id: 0,
                team: Team::Red,
                origin: [0.0, 0.0, 0.0],
                life: CombatantLife::Alive,
            },
            CombatantSnapshot {
                id: 1,
                team: Team::Blue,
                origin: [175.0, 0.0, 0.0],
                life: CombatantLife::Alive,
            },
            CombatantSnapshot {
                id: 2,
                team: Team::Blue,
                origin: [525.0, 0.0, 0.0],
                life: CombatantLife::Alive,
            },
            CombatantSnapshot {
                id: 3,
                team: Team::Blue,
                origin: [900.0, 0.0, 0.0],
                life: CombatantLife::Alive,
            },
        ];
        let boom = TeamArenaState::activate_kamikaze(0, [0.0, 0.0, 0.0], &targets);
        assert_eq!(boom.hits.len(), 3, "Target beyond 700u must not be hit");
        assert_eq!(
            boom.hits[0].damage, KAMIKAZE_SELF_DAMAGE,
            "Activator takes 100000 self-damage"
        );
        assert_eq!(
            boom.hits[1].zone,
            KamikazeZone::InnerBlast,
            "175u target is in inner blast zone"
        );
        assert_eq!(
            boom.hits[2].zone,
            KamikazeZone::OuterShockwave,
            "525u target is in outer shockwave zone"
        );

        // HI_INVULNERABILITY: 10s protective sphere, stationary, blocks normal dmg, reflects rockets.
        let shield = state.activate_invulnerability(1, &mut ps, 5_000);
        assert_eq!(
            shield.expires_at_ms,
            5_000 + INVULN_DURATION_MS,
            "Invulnerability sphere lasts 10 seconds"
        );
        assert_eq!(ps.velocity, [0.0; 3], "Invuln zeroes player velocity");
        assert!(
            state.is_invulnerable(1, 14_999),
            "Shield active up to 10s boundary"
        );
        assert_eq!(
            state.filter_incoming_damage(1, 100, MOD_ROCKET, 8_000),
            ShieldDamageOutcome::Blocked,
            "Normal rocket damage must be blocked by invulnerability sphere"
        );

        let refl =
            state.reflect_projectile_off_shields([0.0, 0.0, 0.0], [900.0, 0.0, 0.0], 0, 8_000);
        let Some((shield_slot, reflection)) = refl else {
            panic!("Incoming rocket toward shielded player must reflect off sphere");
        };
        assert_eq!(shield_slot, 1, "Reflected off slot 1's sphere");
        assert!(
            reflection.reflected_velocity[0] < -800.0,
            "Head-on rocket must bounce backwards along -X"
        );

        // MOD_JUICED penetrates & ends the sphere.
        assert_eq!(
            state.filter_incoming_damage(1, 1_000, MOD_JUICED, 9_000),
            ShieldDamageOutcome::Juiced { damage: 1_000 },
            "MOD_JUICED must penetrate and end invulnerability sphere"
        );
        assert!(
            !state.is_invulnerable(1, 9_001),
            "Shield must be removed after being juiced"
        );
    }

    #[test]
    fn map_entity_extraction_and_world_pickups_work() {
        let lump = concat!(
            "{\n\"classname\" \"team_CTF_redflag\"\n\"origin\" \"-600 0 16\"\n}\n",
            "{\n\"classname\" \"team_CTF_blueflag\"\n\"origin\" \"600 0 16\"\n}\n",
            "{\n\"classname\" \"item_scout\"\n\"origin\" \"100 0 16\"\n}\n",
            "{\n\"classname\" \"weapon_nailgun\"\n\"origin\" \"200 0 16\"\n}\n",
            "{\n\"classname\" \"holdable_kamikaze\"\n\"origin\" \"300 0 16\"\n}\n",
        );
        let vars = crate::g_spawn::parse_entity_lump(lump);
        let ctf = crate::g_team::extract_ctf_map_entities(&vars);
        let mut state = TeamArenaState::from_map(GT_1FCTF, &vars, &ctf);

        // Fallback neutral center is midpoint of red (-600) and blue (+600) flags -> [0, 0, 16].
        assert_eq!(
            state.center_origin(),
            [0.0, 0.0, 16.0],
            "1FCTF center origin must fall back to midpoint between red and blue flags"
        );
        assert_eq!(
            state.world_pickups().len(),
            3,
            "All 3 Team Arena pickups must be extracted"
        );

        let mut ps = PlayerState::default();
        let picked_rune = state.touch_world_pickups(0, &mut ps, [100.0, 0.0, 16.0], 100, 1_000);
        assert_eq!(picked_rune, vec!["item_scout"], "Scout rune pickup works");
        assert_eq!(state.player_rune(0), TeamRune::Scout, "Player owns Scout");

        let picked_wp = state.touch_world_pickups(0, &mut ps, [200.0, 0.0, 16.0], 100, 1_000);
        assert_eq!(picked_wp, vec!["weapon_nailgun"], "Nailgun pickup works");
        assert_ne!(
            ps.stats[STAT_WEAPONS] & (1 << WP_NAILGUN),
            0,
            "Nailgun bit must be set in STAT_WEAPONS"
        );

        let picked_hi = state.touch_world_pickups(0, &mut ps, [300.0, 0.0, 16.0], 100, 1_000);
        assert_eq!(
            picked_hi,
            vec!["holdable_kamikaze"],
            "Kamikaze holdable pickup works"
        );
        assert_eq!(
            ps.stats[STAT_HOLDABLE_ITEM],
            i32::try_from(HI_KAMIKAZE).unwrap_or(3),
            "Kamikaze holdable tag must be stored in STAT_HOLDABLE_ITEM"
        );
    }
}
