//! Active player frame logic, world environmental effects, predictable event
//! extraction, and client command parsing ported from `code/game/g_active.c`
//! and `code/game/g_cmds.c`.

use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, UserCmd};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::vectoangles;
use ioq3_qcommon::q_shared::q_is_color_string;

use crate::bg_pmove::{PmoveHost, pmove};
use crate::bg_public::{
    CONTENTS_BODY, CONTENTS_LAVA, CONTENTS_SLIME, EV_EVENT_BIT1, EV_EVENT_BITS, EV_FALL_FAR,
    EV_FALL_MEDIUM, EV_FIRE_WEAPON, EV_FOOTSPLASH, EV_FOOTSTEP, EV_FOOTSTEP_METAL, EV_FOOTWADE,
    EV_JUMP_PAD, EV_NONE, EV_PAIN, EV_POWERUP_BATTLESUIT, EV_POWERUP_REGEN, EV_TAUNT,
    EV_TAUNT_FOLLOWME, EV_TAUNT_GETFLAG, EV_TAUNT_GUARDBASE, EV_TAUNT_NO, EV_TAUNT_PATROL,
    EV_TAUNT_YES, EV_USE_ITEM1, EV_USE_ITEM2, MASK_PLAYERSOLID, MAX_PS_EVENTS, MOD_LAVA, MOD_SLIME,
    MOD_UNKNOWN, MOD_WATER, PM_DEAD, PM_FREEZE, PM_INTERMISSION, PM_NOCLIP, PM_NORMAL,
    PM_SPECTATOR, PM_SPINTERMISSION, PW_BATTLESUIT, PW_HASTE, PW_REGEN, Pmove, STAT_ARMOR,
    STAT_HEALTH, STAT_MAX_HEALTH,
};
use crate::g_combat::{DAMAGE_NO_ARMOR, f64_to_i32_trunc};

/// Interval between once-per-second `ClientTimerActions` ticks in milliseconds.
pub const TIMER_ACTION_INTERVAL_MS: i32 = 1000;
/// Health gained per tick by `PW_REGEN` while below `STAT_MAX_HEALTH`.
pub const REGEN_LOW_AMOUNT: i32 = 15;
/// Health gained per tick by `PW_REGEN` while between `STAT_MAX_HEALTH` and `2 * STAT_MAX_HEALTH`.
pub const REGEN_HIGH_AMOUNT: i32 = 5;
/// Soft cap multiplier applied to the `+15` `PW_REGEN` burst (`max_health * 1.1`).
pub const REGEN_SOFT_CAP_MULTIPLIER: f64 = 1.1;

/// Initial breath duration before drowning starts (`12000` ms).
pub const AIR_OUT_INITIAL_MS: i32 = 12_000;
/// Breath refresh duration while carrying `PW_BATTLESUIT` underwater (`10000` ms).
pub const AIR_OUT_BATTLESUIT_MS: i32 = 10_000;
/// Interval between drowning damage ticks once out of air (`1000` ms).
pub const DROWN_TICK_MS: i32 = 1000;
/// Baseline drowning damage stored while above water (`ent->damage = 2`).
pub const DROWN_INITIAL_DAMAGE: i32 = 2;
/// Drowning damage increment applied each tick (`ent->damage += 2`).
pub const DROWN_DAMAGE_STEP: i32 = 2;
/// Maximum drowning damage per tick (`15`).
pub const DROWN_MAX_DAMAGE: i32 = 15;
/// Pain debounce window applied on drowning (`200` ms).
pub const DROWN_PAIN_DEBOUNCE_MS: i32 = 200;

/// Lava sizzle damage multiplier per unit of `waterlevel` (`30 * waterlevel`).
pub const LAVA_DAMAGE_PER_LEVEL: i32 = 30;
/// Slime sizzle damage multiplier per unit of `waterlevel` (`10 * waterlevel`).
pub const SLIME_DAMAGE_PER_LEVEL: i32 = 10;

/// Falling damage for `EV_FALL_MEDIUM` (`5`).
pub const FALL_MEDIUM_DAMAGE: i32 = 5;
/// Falling damage for `EV_FALL_FAR` (`10`).
pub const FALL_FAR_DAMAGE: i32 = 10;
/// Health bonus granted above `STAT_MAX_HEALTH` by the medkit (`EV_USE_ITEM2`).
pub const MEDKIT_BONUS_HEALTH: i32 = 25;

/// Maximum milliseconds a client's `UserCmd::server_time` may lead `now_ms` (`+200` ms).
pub const CMD_MAX_AHEAD_MS: i32 = 200;
/// Maximum milliseconds a client's `UserCmd::server_time` may lag `now_ms` (`-1000` ms).
pub const CMD_MAX_BEHIND_MS: i32 = 1000;
/// Maximum single-frame `msec` delta forwarded to [`client_timer_actions`] (`200` ms).
pub const MAX_FRAME_MSEC: i32 = 200;

/// Default player movement speed (`g_speed = 320`).
pub const DEFAULT_PLAYER_SPEED: i32 = 320;
/// Spectator movement speed (`SpectatorThink` sets `400`).
pub const SPECTATOR_SPEED: i32 = 400;
/// Default player gravity (`g_gravity = 800`).
pub const DEFAULT_PLAYER_GRAVITY: i32 = 800;
/// Haste powerup speed multiplier (`1.3`).
pub const HASTE_SPEED_MULTIPLIER: f64 = 1.3;

/// Default inactivity timeout in milliseconds (`60 * 1000`).
pub const DEFAULT_INACTIVITY_MS: i32 = 60_000;
/// Pain sound debounce interval in `P_DamageFeedback` (`700` ms).
pub const PAIN_DEBOUNCE_MS: i32 = 700;
/// Maximum HUD damage blend count in `P_DamageFeedback` (`255`).
pub const MAX_DAMAGE_FEEDBACK: i32 = 255;

/// Entity flag: godmode (`FL_GODMODE` from `g_local.h`).
pub const FL_GODMODE: i32 = 0x0000_0010;
/// Entity flag: AI ignores this entity (`FL_NOTARGET` from `g_local.h`).
pub const FL_NOTARGET: i32 = 0x0000_0020;

const VALID_CALLVOTE_COMMANDS: [&str; 9] = [
    "map_restart",
    "nextmap",
    "map",
    "g_gametype",
    "kick",
    "clientkick",
    "g_doWarmup",
    "timelimit",
    "fraglimit",
];

/// Per-client timer, drowning, damage-accumulation, and event-cursor state
/// mirrored from `gclient_t` (`code/game/g_local.h`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClientTimers {
    /// Accumulated milliseconds toward the next 1000ms timer tick (`timeResidual`).
    pub time_residual: i32,
    /// Server time in milliseconds when breath runs out underwater (`airOutTime`).
    pub air_out_finished: i32,
    /// Server time in milliseconds when an idle client is dropped (`inactivityTime`).
    pub inactivity_time: i32,
    /// Client slot of the last victim killed by this client, or `-1` (`lastkilled_client`).
    pub last_killed_client: i32,
    /// Armor damage accumulated during the current server frame (`damage_armor`).
    pub damage_armor: i32,
    /// Health damage accumulated during the current server frame (`damage_blood`).
    pub damage_blood: i32,
    /// Knockback accumulated during the current server frame (`damage_knockback`).
    pub damage_knockback: i32,
    /// Direction/origin vector of incoming damage for HUD feedback (`damage_from`).
    pub damage_from: [f32; 3],
    /// Most recently processed `PlayerState::event_sequence` (`oldEventSequence`).
    pub old_event_sequence: i32,
    /// Escalating drowning damage counter (`ent->damage`, resets to `2` out of water, caps at `15`).
    pub drown_damage: i32,
    /// Server time until which pain/sizzle ticks are suppressed (`ent->pain_debounce_time`).
    pub pain_debounce_time: i32,
}

impl Default for ClientTimers {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ClientTimers {
    /// Initializes timers for a newly spawned client at `now_ms`.
    #[must_use]
    pub const fn new(now_ms: i32) -> Self {
        Self {
            time_residual: 0,
            air_out_finished: now_ms.saturating_add(AIR_OUT_INITIAL_MS),
            inactivity_time: now_ms.saturating_add(DEFAULT_INACTIVITY_MS),
            last_killed_client: -1,
            damage_armor: 0,
            damage_blood: 0,
            damage_knockback: 0,
            damage_from: [0.0; 3],
            old_event_sequence: 0,
            drown_damage: DROWN_INITIAL_DAMAGE,
            pain_debounce_time: 0,
        }
    }
}

/// Environmental damage and battlesuit protection output from [`world_effects`]
/// (`P_WorldEffects`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldEffectDamage {
    /// Total damage inflicted this frame (`drown_damage + lava_damage + slime_damage`).
    pub damage: i32,
    /// Primary means of death (`MOD_WATER`, `MOD_LAVA`, `MOD_SLIME`, or `MOD_UNKNOWN`).
    pub means_of_death: i32,
    /// `DAMAGE_*` flags (contains [`DAMAGE_NO_ARMOR`] for drowning, `0` for lava/slime).
    pub dflags: i32,
    /// Drowning damage component (`MOD_WATER`, bypasses armor).
    pub drown_damage: i32,
    /// Lava sizzle damage component (`30 * waterlevel`, `MOD_LAVA`).
    pub lava_damage: i32,
    /// Slime sizzle damage component (`10 * waterlevel`, `MOD_SLIME`).
    pub slime_damage: i32,
    /// True when `PW_BATTLESUIT` shielded the player from lava/slime this frame.
    pub battlesuit_protected: bool,
}

impl WorldEffectDamage {
    /// Returns `true` when any environmental damage was produced this frame.
    #[must_use]
    pub const fn has_damage(&self) -> bool {
        self.damage > 0
    }
}

/// Server-side player effects extracted from predictable `PlayerState` events
/// by [`process_client_events`] (`ClientEvents`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerEventEffect {
    /// Fall impact damage (`5` for `EV_FALL_MEDIUM`, `10` for `EV_FALL_FAR`).
    FallDamage(i32),
    /// Weapon shot fired (`EV_FIRE_WEAPON`), carrying `ps.weapon` (`WP_*`).
    FireWeapon(i32),
    /// Medkit holdable used (`EV_USE_ITEM2`), restoring health to `STAT_MAX_HEALTH + 25`.
    UseMedkit,
    /// Personal teleporter holdable used (`EV_USE_ITEM1`).
    UseTeleporter,
    /// Footstep sound event (`EV_FOOTSTEP`, `EV_FOOTSTEP_METAL`, `EV_FOOTSPLASH`, `EV_FOOTWADE`).
    Footstep,
    /// Jump pad launch event (`EV_JUMP_PAD`).
    JumpPad,
    /// Player gesture/taunt event (`EV_TAUNT`..=`EV_TAUNT_PATROL`).
    Taunt,
}

/// Results of running a single player movement and event frame via
/// [`client_think_real`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClientThinkOutcome {
    /// Frame step in milliseconds forwarded to [`client_timer_actions`] (`0` if skipped, `<= 200`).
    pub msec: i32,
    /// `UserCmd::server_time` after anti-speedhack clamping to `[now_ms - 1000, now_ms + 200]`.
    pub clamped_server_time: i32,
    /// Water immersion depth computed by `pmove` (`0..=3`).
    pub waterlevel: i32,
    /// Water brush contents bitmask computed by `pmove`.
    pub watertype: i32,
    /// Player bounding-box minimum from `pmove`.
    pub mins: [f32; 3],
    /// Player bounding-box maximum from `pmove`.
    pub maxs: [f32; 3],
    /// Non-world entity numbers touched during `pmove`.
    pub touched_entities: Vec<i32>,
    /// Predictable event effects processed during this frame.
    pub effects: Vec<PlayerEventEffect>,
}

/// Affirmative or negative vote choice parsed from `vote <arg>` (`Cmd_Vote_f`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteChoice {
    /// Affirmative vote (argument begins with `'y'`, `'Y'`, or `'1'`).
    Yes,
    /// Negative vote (any other or missing argument).
    No,
}

/// Parsed client command corresponding to `ClientCommand` in `code/game/g_cmds.c`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientCommand {
    /// `kill` (`Cmd_Kill_f`).
    Kill,
    /// `say <text>` (`Cmd_Say_f`, `SAY_ALL`).
    Say(String),
    /// `say_team <text>` (`Cmd_Say_f`, `SAY_TEAM`).
    SayTeam(String),
    /// `tell <target> <text>` (`Cmd_Tell_f`).
    Tell {
        /// Target client slot number or player name (`argv[1]`).
        target: String,
        /// Sanitized message body (`ConcatArgs(2)`).
        text: String,
    },
    /// `team [team]` (`Cmd_Team_f`).
    Team(String),
    /// `score` (`Cmd_Score_f`).
    Score,
    /// `give <item>` (`Cmd_Give_f`).
    Give(String),
    /// `god` (`Cmd_God_f`).
    God,
    /// `noclip` (`Cmd_Noclip_f`).
    Noclip,
    /// `notarget` (`Cmd_Notarget_f`).
    Notarget,
    /// `callvote <vote_string>` (`Cmd_CallVote_f`).
    CallVote(String),
    /// `vote <yes|no|1|0>` (`Cmd_Vote_f`).
    Vote(VoteChoice),
    /// `follownext` (`Cmd_FollowCycle_f(ent, 1)`).
    FollowNext,
    /// `followprev` (`Cmd_FollowCycle_f(ent, -1)`).
    FollowPrev,
    /// Unrecognized or empty client command.
    Unknown(String),
}

struct DynPmoveHost<'a>(&'a mut dyn PmoveHost);

impl PmoveHost for DynPmoveHost<'_> {
    fn trace(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        pass: i32,
        mask: i32,
    ) -> (TraceResult, i32) {
        self.0.trace(start, end, mins, maxs, pass, mask)
    }

    fn point_contents(&mut self, point: [f32; 3], pass: i32) -> i32 {
        self.0.point_contents(point, pass)
    }
}

/// Records an external server event on a client's [`PlayerState`] (`G_AddEvent`
/// client path in `code/game/g_utils.c`).
fn add_client_event(ps: &mut PlayerState, event: i32, event_parm: i32, now_ms: i32) {
    if event == EV_NONE {
        return;
    }
    let bits = (ps.external_event & EV_EVENT_BITS).wrapping_add(EV_EVENT_BIT1) & EV_EVENT_BITS;
    ps.external_event = event | bits;
    ps.external_event_parm = event_parm;
    ps.external_event_time = now_ms;
}

/// `ClientTimerActions`: advances `timers.time_residual` by `msec` and runs
/// once-per-second (`1000` ms) health regeneration, health overheal decay, and
/// armor decay.
///
/// Mirrors `code/game/g_active.c`:
/// - While `ps.powerups[PW_REGEN] != 0`:
///   - If `health < max_health`, adds `+15` capped at `trunc(max_health * 1.1)`
///     and emits `EV_POWERUP_REGEN`.
///   - Else if `health < 2 * max_health`, adds `+5` capped at `2 * max_health`
///     and emits `EV_POWERUP_REGEN`.
/// - Otherwise, if `health > max_health`, decrements health by `1`.
/// - Independently of `PW_REGEN`, if `armor > max_health`, decrements armor by `1`.
pub fn client_timer_actions(ps: &mut PlayerState, timers: &mut ClientTimers, msec: i32) {
    if msec <= 0 {
        return;
    }
    timers.time_residual = timers.time_residual.saturating_add(msec);

    while timers.time_residual >= TIMER_ACTION_INTERVAL_MS {
        timers.time_residual -= TIMER_ACTION_INTERVAL_MS;

        let max_health = ps.stats[STAT_MAX_HEALTH];
        if ps.powerups[PW_REGEN] != 0 {
            let health = ps.stats[STAT_HEALTH];
            if health < max_health {
                let mut next_health = health.saturating_add(REGEN_LOW_AMOUNT);
                let soft_cap_f64 = f64::from(max_health) * REGEN_SOFT_CAP_MULTIPLIER;
                if f64::from(next_health) > soft_cap_f64 {
                    next_health = f64_to_i32_trunc(soft_cap_f64);
                }
                ps.stats[STAT_HEALTH] = next_health;
                add_client_event(ps, EV_POWERUP_REGEN, 0, ps.command_time);
            } else if health < max_health.saturating_mul(2) {
                let max_regen = max_health.saturating_mul(2);
                ps.stats[STAT_HEALTH] = health.saturating_add(REGEN_HIGH_AMOUNT).min(max_regen);
                add_client_event(ps, EV_POWERUP_REGEN, 0, ps.command_time);
            }
        } else if ps.stats[STAT_HEALTH] > max_health {
            ps.stats[STAT_HEALTH] -= 1;
        }

        if ps.stats[STAT_ARMOR] > max_health {
            ps.stats[STAT_ARMOR] -= 1;
        }
    }
}

/// `P_WorldEffects`: evaluates drowning (`waterlevel == 3`), lava sizzle
/// (`30 * waterlevel`), slime sizzle (`10 * waterlevel`), and `PW_BATTLESUIT`
/// environmental immunity.
///
/// Matches `code/game/g_active.c`:
/// - `PM_NOCLIP` clients continuously refresh `air_out_finished = now_ms + 12000`
///   and take no environmental damage.
/// - Fully submerged clients (`waterlevel == 3`) hold breath until
///   `air_out_finished < now_ms`, after which `air_out_finished` advances by
///   `+1000` ms per tick and drowning damage escalates by `+2` up to `15` with
///   [`DAMAGE_NO_ARMOR`] and `MOD_WATER`.
/// - `PW_BATTLESUIT` (`ps.powerups[PW_BATTLESUIT] > now_ms`) refreshes air to
///   `now_ms + 10000` while submerged and blocks lava/slime damage while
///   emitting `EV_POWERUP_BATTLESUIT`.
#[must_use]
pub fn world_effects(
    ps: &mut PlayerState,
    timers: &mut ClientTimers,
    waterlevel: i32,
    watertype: i32,
    now_ms: i32,
) -> WorldEffectDamage {
    if ps.pm_type == PM_NOCLIP {
        timers.air_out_finished = now_ms.saturating_add(AIR_OUT_INITIAL_MS);
        return WorldEffectDamage::default();
    }

    let envirosuit = ps.powerups[PW_BATTLESUIT] > now_ms;
    let mut outcome = WorldEffectDamage {
        means_of_death: MOD_UNKNOWN,
        ..WorldEffectDamage::default()
    };

    if waterlevel == 3 {
        if envirosuit {
            timers.air_out_finished = now_ms.saturating_add(AIR_OUT_BATTLESUIT_MS);
        }

        if timers.air_out_finished < now_ms {
            timers.air_out_finished = timers.air_out_finished.saturating_add(DROWN_TICK_MS);
            if ps.stats[STAT_HEALTH] > 0 {
                timers.drown_damage = timers
                    .drown_damage
                    .saturating_add(DROWN_DAMAGE_STEP)
                    .min(DROWN_MAX_DAMAGE);
                timers.pain_debounce_time = now_ms.saturating_add(DROWN_PAIN_DEBOUNCE_MS);
                outcome.drown_damage = timers.drown_damage;
                outcome.damage = outcome.damage.saturating_add(timers.drown_damage);
                outcome.means_of_death = MOD_WATER;
                outcome.dflags |= DAMAGE_NO_ARMOR;
            }
        }
    } else {
        timers.air_out_finished = now_ms.saturating_add(AIR_OUT_INITIAL_MS);
        timers.drown_damage = DROWN_INITIAL_DAMAGE;
    }

    if waterlevel > 0
        && (watertype & (CONTENTS_LAVA | CONTENTS_SLIME)) != 0
        && ps.stats[STAT_HEALTH] > 0
        && timers.pain_debounce_time <= now_ms
    {
        if envirosuit {
            add_client_event(ps, EV_POWERUP_BATTLESUIT, 0, now_ms);
            outcome.battlesuit_protected = true;
        } else {
            if (watertype & CONTENTS_LAVA) != 0 {
                let lava = LAVA_DAMAGE_PER_LEVEL.saturating_mul(waterlevel);
                outcome.lava_damage = lava;
                outcome.damage = outcome.damage.saturating_add(lava);
                outcome.means_of_death = MOD_LAVA;
            }
            if (watertype & CONTENTS_SLIME) != 0 {
                let slime = SLIME_DAMAGE_PER_LEVEL.saturating_mul(waterlevel);
                outcome.slime_damage = slime;
                outcome.damage = outcome.damage.saturating_add(slime);
                if outcome.means_of_death == MOD_UNKNOWN {
                    outcome.means_of_death = MOD_SLIME;
                }
            }
        }
    }

    outcome
}

/// `ClientEvents`: drains pending predictable events from `ps.events` in
/// `[old_event_sequence, ps.event_sequence)` (clamped to the last
/// `MAX_PS_EVENTS` entries), applies direct state updates such as medkit
/// healing, advances `*old_event_sequence`, and returns the emitted
/// [`PlayerEventEffect`] list.
pub fn process_client_events(
    ps: &mut PlayerState,
    old_event_sequence: &mut i32,
) -> Vec<PlayerEventEffect> {
    let min_sequence = ps.event_sequence.saturating_sub(MAX_PS_EVENTS);
    if *old_event_sequence < min_sequence {
        *old_event_sequence = min_sequence;
    }

    let mut effects = Vec::new();
    let mask = MAX_PS_EVENTS - 1;
    let mut seq = *old_event_sequence;
    while seq < ps.event_sequence {
        let slot = usize::try_from(seq & mask).unwrap_or(0);
        let event = ps.events.get(slot).copied().unwrap_or(EV_NONE) & !EV_EVENT_BITS;

        match event {
            EV_FALL_MEDIUM => {
                effects.push(PlayerEventEffect::FallDamage(FALL_MEDIUM_DAMAGE));
            }
            EV_FALL_FAR => {
                effects.push(PlayerEventEffect::FallDamage(FALL_FAR_DAMAGE));
            }
            EV_FIRE_WEAPON => {
                effects.push(PlayerEventEffect::FireWeapon(ps.weapon));
            }
            EV_USE_ITEM1 => {
                effects.push(PlayerEventEffect::UseTeleporter);
            }
            EV_USE_ITEM2 => {
                ps.stats[STAT_HEALTH] =
                    ps.stats[STAT_MAX_HEALTH].saturating_add(MEDKIT_BONUS_HEALTH);
                effects.push(PlayerEventEffect::UseMedkit);
            }
            EV_FOOTSTEP | EV_FOOTSTEP_METAL | EV_FOOTSPLASH | EV_FOOTWADE => {
                effects.push(PlayerEventEffect::Footstep);
            }
            EV_JUMP_PAD => {
                effects.push(PlayerEventEffect::JumpPad);
            }
            EV_TAUNT | EV_TAUNT_YES | EV_TAUNT_NO | EV_TAUNT_FOLLOWME | EV_TAUNT_GETFLAG
            | EV_TAUNT_GUARDBASE | EV_TAUNT_PATROL => {
                effects.push(PlayerEventEffect::Taunt);
            }
            _ => {}
        }

        seq = seq.wrapping_add(1);
    }

    *old_event_sequence = ps.event_sequence;
    effects
}

/// `ClientThink_real`: clamps `cmd.server_time` to `[now_ms - 1000, now_ms + 200]`,
/// configures player movement parameters, steps [`crate::bg_pmove::pmove`],
/// extracts server event effects via [`process_client_events`], and runs
/// [`client_timer_actions`] for living non-spectator players.
pub fn client_think_real(
    ps: &mut PlayerState,
    cmd: UserCmd,
    timers: &mut ClientTimers,
    host: &mut dyn PmoveHost,
    now_ms: i32,
) -> ClientThinkOutcome {
    let mut clamped_cmd = cmd;
    let max_server_time = now_ms.saturating_add(CMD_MAX_AHEAD_MS);
    let min_server_time = now_ms.saturating_sub(CMD_MAX_BEHIND_MS);
    if clamped_cmd.server_time > max_server_time {
        clamped_cmd.server_time = max_server_time;
    }
    if clamped_cmd.server_time < min_server_time {
        clamped_cmd.server_time = min_server_time;
    }

    let raw_msec = clamped_cmd.server_time.saturating_sub(ps.command_time);
    if raw_msec < 1 {
        return ClientThinkOutcome {
            msec: 0,
            clamped_server_time: clamped_cmd.server_time,
            ..ClientThinkOutcome::default()
        };
    }
    let msec = raw_msec.min(MAX_FRAME_MSEC);

    if ps.pm_type != PM_NOCLIP
        && ps.pm_type != PM_SPECTATOR
        && ps.pm_type != PM_FREEZE
        && ps.pm_type != PM_INTERMISSION
        && ps.pm_type != PM_SPINTERMISSION
    {
        ps.pm_type = if ps.stats[STAT_HEALTH] <= 0 {
            PM_DEAD
        } else {
            PM_NORMAL
        };
    }

    if ps.gravity == 0 {
        ps.gravity = DEFAULT_PLAYER_GRAVITY;
    }

    if ps.pm_type == PM_SPECTATOR {
        ps.speed = SPECTATOR_SPEED;
    } else {
        ps.speed = if ps.powerups[PW_HASTE] != 0 {
            f64_to_i32_trunc(f64::from(DEFAULT_PLAYER_SPEED) * HASTE_SPEED_MULTIPLIER)
        } else {
            DEFAULT_PLAYER_SPEED
        };
    }

    if timers.old_event_sequence > ps.event_sequence {
        timers.old_event_sequence = ps.event_sequence;
    }

    let tracemask = if ps.pm_type == PM_DEAD || ps.pm_type == PM_SPECTATOR {
        MASK_PLAYERSOLID & !CONTENTS_BODY
    } else {
        MASK_PLAYERSOLID
    };

    let mut pm = Pmove {
        ps: *ps,
        cmd: clamped_cmd,
        tracemask,
        ..Pmove::default()
    };

    let mut host_adapter = DynPmoveHost(host);
    pmove(&mut pm, &mut host_adapter);
    *ps = pm.ps;

    let effects = process_client_events(ps, &mut timers.old_event_sequence);

    if ps.pm_type != PM_SPECTATOR
        && ps.pm_type != PM_INTERMISSION
        && ps.pm_type != PM_SPINTERMISSION
        && ps.stats[STAT_HEALTH] > 0
    {
        client_timer_actions(ps, timers, msec);
    }

    let numtouch = pm.numtouch.min(pm.touchents.len());
    ClientThinkOutcome {
        msec,
        clamped_server_time: clamped_cmd.server_time,
        waterlevel: pm.waterlevel,
        watertype: pm.watertype,
        mins: pm.mins,
        maxs: pm.maxs,
        touched_entities: pm.touchents[..numtouch].to_vec(),
        effects,
    }
}

/// `P_DamageFeedback`: summarizes accumulated frame damage into `PlayerState`
/// HUD feedback (`damage_count`, `damage_pitch`, `damage_yaw`, `damage_event`,
/// `EV_PAIN`) and clears the per-frame accumulators on `timers`.
///
/// A zero `timers.damage_from` vector is treated as non-positional world
/// damage (`damage_pitch = 255`, `damage_yaw = 255`).
pub fn damage_feedback(
    ps: &mut PlayerState,
    timers: &mut ClientTimers,
    now_ms: i32,
    entity_flags: i32,
) {
    if ps.pm_type == PM_DEAD {
        return;
    }

    let total = timers.damage_blood.saturating_add(timers.damage_armor);
    if total <= 0 {
        return;
    }

    let count = total.min(MAX_DAMAGE_FEEDBACK);

    let is_world_damage = timers
        .damage_from
        .iter()
        .all(|component| component.abs().to_bits() == 0);
    if is_world_damage {
        ps.damage_pitch = MAX_DAMAGE_FEEDBACK;
        ps.damage_yaw = MAX_DAMAGE_FEEDBACK;
    } else {
        let angles = vectoangles(&timers.damage_from);
        ps.damage_pitch = f64_to_i32_trunc(f64::from(angles[0]) / 360.0 * 256.0);
        ps.damage_yaw = f64_to_i32_trunc(f64::from(angles[1]) / 360.0 * 256.0);
    }

    if now_ms > timers.pain_debounce_time && (entity_flags & FL_GODMODE) == 0 {
        timers.pain_debounce_time = now_ms.saturating_add(PAIN_DEBOUNCE_MS);
        add_client_event(ps, EV_PAIN, ps.stats[STAT_HEALTH], now_ms);
        ps.damage_event = ps.damage_event.wrapping_add(1);
    }

    ps.damage_count = count;
    timers.damage_blood = 0;
    timers.damage_armor = 0;
    timers.damage_knockback = 0;
}

/// Clears expired powerup timestamps (`ClientEndFrame` powerup loop).
pub fn expire_powerups(ps: &mut PlayerState, now_ms: i32) {
    for powerup_end in &mut ps.powerups {
        if *powerup_end < now_ms {
            *powerup_end = 0;
        }
    }
}

/// `ConcatArgs`: joins `argv[start..]` with single spaces, stopping before
/// exceeding `MAX_STRING_CHARS - 1` bytes (`1023`), matching `code/game/g_cmds.c`.
#[must_use]
pub fn concat_args(argv: &[&str], start: usize) -> String {
    let Some(slice) = argv.get(start..) else {
        return String::new();
    };
    let mut out = String::new();
    for (idx, arg) in slice.iter().enumerate() {
        if out.len().saturating_add(arg.len()) >= MAX_STRING_CHARS - 1 {
            break;
        }
        out.push_str(arg);
        if idx + 1 != slice.len() {
            out.push(' ');
        }
    }
    out
}

/// `SanitizeChatText`: replaces CR/LF line breaks in chat payloads with spaces.
#[must_use]
pub fn sanitize_chat_text(input: &str) -> String {
    input
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect()
}

/// `SanitizeString`: strips Q3 `^<alnum>` color codes and legacy `ESC` (`0x1b`)
/// escape pairs, drops non-printable control characters outside `0x20..=0x7e`,
/// and folds ASCII letters to lowercase.
#[must_use]
pub fn sanitize_string(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut idx = 0_usize;
    while idx < bytes.len() {
        let byte = bytes[idx];
        if q_is_color_string(Some(&bytes[idx..])) {
            idx += 2;
            continue;
        }
        if byte == 0x1b {
            idx = (idx + 2).min(bytes.len());
            continue;
        }
        if (0x20..=0x7e).contains(&byte) {
            out.push(char::from(byte.to_ascii_lowercase()));
        }
        idx += 1;
    }
    out
}

/// Validates a `callvote` string against the `Cmd_CallVote_f` rules:
/// rejects command separators (`\n`, `\r`, `;`) and verifies the leading vote
/// command is one of the nine standard Q3A vote targets.
#[must_use]
pub fn is_valid_callvote(vote_str: &str) -> bool {
    if vote_str.bytes().any(|b| matches!(b, b'\n' | b'\r' | b';')) {
        return false;
    }
    let Some(cmd) = vote_str.split_ascii_whitespace().next() else {
        return false;
    };
    VALID_CALLVOTE_COMMANDS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(cmd))
}

fn parse_vote_choice(arg: Option<&str>) -> VoteChoice {
    match arg.and_then(|value| value.as_bytes().first()) {
        Some(b'y' | b'Y' | b'1') => VoteChoice::Yes,
        _ => VoteChoice::No,
    }
}

/// `ClientCommand`: parses a tokenized client command `argv` case-insensitively
/// into a strongly-typed [`ClientCommand`].
#[must_use]
pub fn parse_client_command(argv: &[&str]) -> ClientCommand {
    let Some(&raw_cmd) = argv.first() else {
        return ClientCommand::Unknown(String::new());
    };

    if raw_cmd.eq_ignore_ascii_case("kill") {
        ClientCommand::Kill
    } else if raw_cmd.eq_ignore_ascii_case("say") {
        ClientCommand::Say(sanitize_chat_text(&concat_args(argv, 1)))
    } else if raw_cmd.eq_ignore_ascii_case("say_team") {
        ClientCommand::SayTeam(sanitize_chat_text(&concat_args(argv, 1)))
    } else if raw_cmd.eq_ignore_ascii_case("tell") {
        let target = argv.get(1).copied().unwrap_or("").to_owned();
        let text = sanitize_chat_text(&concat_args(argv, 2));
        ClientCommand::Tell { target, text }
    } else if raw_cmd.eq_ignore_ascii_case("team") {
        ClientCommand::Team(argv.get(1).copied().unwrap_or("").to_owned())
    } else if raw_cmd.eq_ignore_ascii_case("score") {
        ClientCommand::Score
    } else if raw_cmd.eq_ignore_ascii_case("give") {
        ClientCommand::Give(concat_args(argv, 1))
    } else if raw_cmd.eq_ignore_ascii_case("god") {
        ClientCommand::God
    } else if raw_cmd.eq_ignore_ascii_case("noclip") {
        ClientCommand::Noclip
    } else if raw_cmd.eq_ignore_ascii_case("notarget") {
        ClientCommand::Notarget
    } else if raw_cmd.eq_ignore_ascii_case("callvote") {
        ClientCommand::CallVote(concat_args(argv, 1))
    } else if raw_cmd.eq_ignore_ascii_case("vote") {
        ClientCommand::Vote(parse_vote_choice(argv.get(1).copied()))
    } else if raw_cmd.eq_ignore_ascii_case("follownext") {
        ClientCommand::FollowNext
    } else if raw_cmd.eq_ignore_ascii_case("followprev") {
        ClientCommand::FollowPrev
    } else {
        ClientCommand::Unknown(raw_cmd.to_owned())
    }
}
