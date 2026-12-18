//! Full Quake III Arena game client command handlers ported from
//! `code/game/g_cmds.c`.
//!
//! This module provides pure, allocation-light, panic-free Rust equivalents of
//! the server-side client commands in `g_cmds.c`:
//! - Security & chat sanitization (`CheatsOk`, `SanitizeChatText`)
//! - Cheat, movement, and utility commands (`Cmd_Give_f`, `Cmd_God_f`,
//!   `Cmd_Notarget_f`, `Cmd_Noclip_f`, `Cmd_Kill_f`, `Cmd_LevelShot_f`,
//!   `Cmd_Where_f`, `Cmd_SetViewpos_f`, `Cmd_Stats_f`)
//! - Spectator follow and team switching (`Cmd_Follow_f`, `Cmd_FollowCycle_f`,
//!   `StopFollowing`, `Cmd_Team_f`, `SetTeam`, `BroadcastTeamChange`,
//!   `ClientNumberFromString`)
//! - Voting, chat formatting, and radio game commands (`Cmd_CallVote_f`,
//!   `Cmd_Vote_f`, `Cmd_CallTeamVote_f`, `Cmd_TeamVote_f`, `Cmd_Say_f`,
//!   `Cmd_Tell_f`, `Cmd_GameCommand_f`)

use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_shared::q_clean_str;

use crate::bg_misc::{BG_NUM_ITEMS, bg_find_item, bg_itemlist, item_index};
use crate::bg_public::{
    EF_DEAD, GItem, GT_FFA, GT_MAX_GAME_TYPE, GT_SINGLE_PLAYER, IT_AMMO, IT_ARMOR, IT_HEALTH,
    IT_HOLDABLE, IT_POWERUP, IT_TEAM, IT_WEAPON, MAX_WEAPONS, MOD_SUICIDE, PERS_ASSIST_COUNT,
    PERS_DEFEND_COUNT, PERS_EXCELLENT_COUNT, PERS_GAUNTLET_FRAG_COUNT, PERS_IMPRESSIVE_COUNT,
    PERS_TEAM, PM_DEAD, PM_NOCLIP, PM_NORMAL, PMF_FOLLOW, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH,
    STAT_WEAPONS, TEAM_SPECTATOR, WP_GRAPPLING_HOOK, WP_NONE, WP_NUM_WEAPONS,
};
use crate::g_items::{
    ItemRules, MAX_AMMO, pickup_ammo, pickup_holdable, pickup_powerup, pickup_weapon,
};
use crate::g_main::{GameType, VoteChoice};
use crate::g_team::{SpectatorState, Team, pick_team};
use crate::g_trigger::teleport_player;
use crate::g_utils::{GEntity, vtos};

// ---------------------------------------------------------------------------
// Constants (`code/game/g_cmds.c`, `code/game/g_local.h`, `code/qcommon/q_shared.h`)
// ---------------------------------------------------------------------------

/// Maximum byte length of a sanitized chat message (`MAX_SAY_TEXT` in `q_shared.h`).
pub const MAX_SAY_TEXT: usize = 150;

/// Maximum number of votes a single client may call per match
/// (`MAX_VOTE_COUNT` in `g_local.h`).
pub const MAX_VOTE_COUNT: usize = 3;

/// Entity flag bit enabling invulnerability (`FL_GODMODE` in `g_local.h`).
pub const FL_GODMODE: i32 = crate::g_active::FL_GODMODE;

/// Entity flag bit preventing AI targeting (`FL_NOTARGET` in `g_local.h`).
pub const FL_NOTARGET: i32 = crate::g_active::FL_NOTARGET;

/// Minimum interval in milliseconds between `kill` commands from the same client.
pub const KILL_ANTI_SPAM_MS: i32 = 1_000;

/// Cooldown in milliseconds between `team` switch requests (`Cmd_Team_f`: `5000` ms).
pub const TEAM_SWITCH_COOLDOWN_MS: i32 = 5_000;

/// Default maximum health fallback when `STAT_MAX_HEALTH` has not been initialized.
pub const DEFAULT_MAX_HEALTH: i32 = 100;

/// Default armor granted by `give all` and `give armor` (`Cmd_Give_f`: `200`).
pub const GIVE_DEFAULT_ARMOR: i32 = 200;

/// Default ammo granted per weapon by `give all` and `give ammo` (matches [`MAX_AMMO`]).
pub const GIVE_DEFAULT_AMMO: i32 = MAX_AMMO;

/// Maximum explicit stat/ammo value accepted by `give health/armor/ammo N`.
pub const GIVE_MAX_VALUE: i32 = 999;

/// Health value assigned on `kill` (`Cmd_Kill_f`: `-999`).
pub const KILL_SUICIDE_HEALTH: i32 = -999;

/// Lethal self-damage value passed to `player_die` by `Cmd_Kill_f` (`100000`).
pub const KILL_SUICIDE_DAMAGE: i32 = 100_000;

/// Bitmask of all standard Quake III Arena weapons granted by `give all` / `give weapons`
/// (`(1 << WP_NUM_WEAPONS) - 1 - (1 << WP_GRAPPLING_HOOK) - (1 << WP_NONE)`).
pub const ALL_WEAPONS_MASK: i32 =
    (1 << WP_NUM_WEAPONS) - 1 - (1 << WP_GRAPPLING_HOOK) - (1 << WP_NONE);

/// Exact Q3A message returned by `CheatsOk` when `g_cheats` is disabled.
pub const CHEATS_NOT_ENABLED_MSG: &str = "Cheats are not enabled on this server.\n";

/// Exact Q3A message returned by `CheatsOk` when the player is dead.
pub const MUST_BE_ALIVE_MSG: &str = "You must be alive to use this command.\n";

/// Exact Q3A chat escape prefix byte (`EC = "\x19"` in `g_cmds.c`).
pub const CHAT_ESCAPE: char = '\x19';

/// Allowed `callvote` commands (standard Q3A vote commands plus `capturelimit`).
pub const ALLOWED_VOTE_COMMANDS: [&str; 10] = [
    "map_restart",
    "nextmap",
    "map",
    "g_gametype",
    "kick",
    "clientkick",
    "g_doWarmup",
    "timelimit",
    "fraglimit",
    "capturelimit",
];

/// Display names for `g_gametype` indices (`gameNames[]` in `g_cmds.c`).
pub const GAME_TYPE_NAMES: [&str; 8] = [
    "Free For All",
    "Tournament",
    "Single Player",
    "Team Deathmatch",
    "Capture the Flag",
    "One Flag CTF",
    "Overload",
    "Harvester",
];

/// Built-in tactical radio orders (`gc_orders[]` in `g_cmds.c`).
pub const GC_ORDERS: [&str; 7] = [
    "hold your position",
    "hold this position",
    "come here",
    "cover me",
    "guard location",
    "search and destroy",
    "report",
];

// ---------------------------------------------------------------------------
// Section 1: Security & Chat Sanitization (`SanitizeChatText`, `CheatsOk`)
// ---------------------------------------------------------------------------

/// Whether server cheats (`sv_cheats` / `g_cheats`) are permitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CheatPolicy {
    /// Cheats are forbidden (`g_cheats = 0`).
    #[default]
    Disabled,
    /// Cheats are permitted (`g_cheats = 1`).
    Enabled,
}

/// Whether client voting (`g_allowVote`) is permitted on the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AllowVotePolicy {
    /// Voting commands are rejected (`g_allowVote = 0`).
    Disabled,
    /// Voting commands are permitted (`g_allowVote = 1`).
    #[default]
    Enabled,
}

/// Whether a player is currently alive for commands guarded by `CheatsOk`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlayerLifeState {
    /// Player has positive health (`health > 0`).
    #[default]
    Alive,
    /// Player has zero or negative health (`health <= 0`).
    Dead,
}

impl PlayerLifeState {
    /// Derives [`PlayerLifeState`] from a raw health value (`> 0` is alive).
    #[must_use]
    pub const fn from_health(health: i32) -> Self {
        if health > 0 { Self::Alive } else { Self::Dead }
    }

    /// Derives [`PlayerLifeState`] from `ps.stats[STAT_HEALTH]`.
    #[must_use]
    pub const fn from_player_state(ps: &PlayerState) -> Self {
        Self::from_health(ps.stats[STAT_HEALTH])
    }
}

/// Distinguishes a listen-server host (`localClient`) from remote network clients.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ClientLocality {
    /// Client connected over the network (`!pers.localClient`).
    #[default]
    Remote,
    /// Client running locally on the listen server (`pers.localClient`).
    Local,
}

/// Strips ASCII control characters (`< 32`) and double quotes (`"`) from `text`
/// and truncates cleanly on UTF-8 character boundaries to at most
/// [`MAX_SAY_TEXT`] (`150`) bytes.
#[must_use]
pub fn sanitize_chat_text(text: &str) -> String {
    sanitize_wire_fragment(text, MAX_SAY_TEXT)
}

fn sanitize_wire_fragment(text: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_bytes));
    for ch in text.chars() {
        if u32::from(ch) < 32 || ch == '"' {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

/// `CheatsOk`: verifies that cheats are enabled and the caller is alive,
/// returning the exact Quake III Arena error messages on failure.
///
/// # Errors
///
/// - Returns [`CHEATS_NOT_ENABLED_MSG`] when `cheats` is [`CheatPolicy::Disabled`].
/// - Returns [`MUST_BE_ALIVE_MSG`] when `life_state` is [`PlayerLifeState::Dead`].
pub const fn check_cheats_ok(
    cheats: CheatPolicy,
    life_state: PlayerLifeState,
) -> Result<(), &'static str> {
    if matches!(cheats, CheatPolicy::Disabled) {
        return Err(CHEATS_NOT_ENABLED_MSG);
    }
    if matches!(life_state, PlayerLifeState::Dead) {
        return Err(MUST_BE_ALIVE_MSG);
    }
    Ok(())
}

/// `StringIsInteger`: returns `true` when `s` is non-empty and consists solely
/// of ASCII decimal digits (`'0'..='9'`).
#[must_use]
pub fn string_is_integer(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Strips Quake III Arena `^<color>` escapes and control characters using
/// [`q_clean_str`], matching `Q_CleanStr`.
#[must_use]
pub fn strip_color_codes(s: &str) -> String {
    let mut bytes = s.as_bytes().to_vec();
    let new_len = q_clean_str(&mut bytes);
    bytes.truncate(new_len);
    String::from_utf8_lossy(&bytes).into_owned()
}

// ---------------------------------------------------------------------------
// Section 2: Cheat, Movement & Utility Commands
// ---------------------------------------------------------------------------

/// Per-player cheat flags corresponding to `ent->flags` (`FL_GODMODE`,
/// `FL_NOTARGET`) and `ent->client->noclip` in `code/game/g_cmds.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PlayerCheatFlags {
    /// Entity flag bitmask containing [`FL_GODMODE`] and/or [`FL_NOTARGET`].
    pub entity_flags: i32,
    /// Whether noclip free-flight (`PM_NOCLIP`) is currently active.
    pub noclip: bool,
}

impl PlayerCheatFlags {
    /// Entity flag bit for godmode (`FL_GODMODE`).
    pub const FL_GODMODE: i32 = FL_GODMODE;
    /// Entity flag bit for AI invisibility (`FL_NOTARGET`).
    pub const FL_NOTARGET: i32 = FL_NOTARGET;

    /// Returns `true` when [`FL_GODMODE`] is set.
    #[must_use]
    pub const fn is_godmode(self) -> bool {
        (self.entity_flags & Self::FL_GODMODE) != 0
    }

    /// Returns `true` when [`FL_NOTARGET`] is set.
    #[must_use]
    pub const fn is_notarget(self) -> bool {
        (self.entity_flags & Self::FL_NOTARGET) != 0
    }

    /// Returns `true` when `noclip` is enabled.
    #[must_use]
    pub const fn is_noclip(self) -> bool {
        self.noclip
    }

    /// Clears [`FL_GODMODE`] (used by `Cmd_Kill_f` and `SetTeam`).
    pub const fn clear_godmode(&mut self) {
        self.entity_flags &= !Self::FL_GODMODE;
    }
}

/// Parsed target of a `give` client command (`Cmd_Give_f`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GiveTarget {
    /// `give all`: restores health, grants all weapons, full ammo, and 200 armor.
    All,
    /// `give health [N]`: restores health to `STAT_MAX_HEALTH` or an explicit amount `N`.
    Health(Option<i32>),
    /// `give armor [N]`: sets armor to `200` or an explicit amount `N`.
    Armor(Option<i32>),
    /// `give weapons`: grants all standard weapons (`ALL_WEAPONS_MASK`).
    Weapons,
    /// `give ammo [N]`: fills every weapon ammo slot to [`GIVE_DEFAULT_AMMO`] or `N`.
    Ammo(Option<i32>),
    /// `give <item>`: grants a Q3A award shortcut or a named item from `bg_itemlist`.
    ItemByName(String),
}

/// Parses the argument tail of a `give` command into a [`GiveTarget`].
///
/// Recognizes `all`, `health [N]`, `armor [N]`, `weapons`, and `ammo [N]`
/// case-insensitively. Multi-word item names that begin with `"armor"` or
/// `"health"` (such as `"armor shard"`) fall through cleanly to
/// [`GiveTarget::ItemByName`].
#[must_use]
pub fn parse_give_target(args: &str) -> GiveTarget {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return GiveTarget::ItemByName(String::new());
    }

    let mut parts = trimmed.split_ascii_whitespace();
    let Some(first) = parts.next() else {
        return GiveTarget::ItemByName(String::new());
    };
    let rest: Vec<&str> = parts.collect();

    if first.eq_ignore_ascii_case("all") && rest.is_empty() {
        return GiveTarget::All;
    }
    if first.eq_ignore_ascii_case("weapons") && rest.is_empty() {
        return GiveTarget::Weapons;
    }

    if first.eq_ignore_ascii_case("health") {
        if rest.is_empty() {
            return GiveTarget::Health(None);
        }
        if rest.len() == 1
            && let Ok(amount) = rest[0].parse::<i32>()
        {
            return GiveTarget::Health(Some(amount));
        }
    }

    if first.eq_ignore_ascii_case("armor") {
        if rest.is_empty() {
            return GiveTarget::Armor(None);
        }
        if rest.len() == 1
            && let Ok(amount) = rest[0].parse::<i32>()
        {
            return GiveTarget::Armor(Some(amount));
        }
    }

    if first.eq_ignore_ascii_case("ammo") {
        if rest.is_empty() {
            return GiveTarget::Ammo(None);
        }
        if rest.len() == 1
            && let Ok(amount) = rest[0].parse::<i32>()
        {
            return GiveTarget::Ammo(Some(amount));
        }
    }

    GiveTarget::ItemByName(trimmed.to_owned())
}

const fn effective_max_health(ps: &PlayerState) -> i32 {
    if ps.stats[STAT_MAX_HEALTH] > 0 {
        ps.stats[STAT_MAX_HEALTH]
    } else {
        DEFAULT_MAX_HEALTH
    }
}

fn find_item_by_name_or_classname(name: &str) -> Option<&'static GItem> {
    bg_find_item(name).or_else(|| {
        bg_itemlist()
            .iter()
            .skip(1)
            .take(BG_NUM_ITEMS - 1)
            .find(|item| item.classname.eq_ignore_ascii_case(name))
    })
}

fn apply_award_shortcut(name: &str, ps: &mut PlayerState) -> Option<String> {
    let slot = if name.eq_ignore_ascii_case("excellent") {
        PERS_EXCELLENT_COUNT
    } else if name.eq_ignore_ascii_case("impressive") {
        PERS_IMPRESSIVE_COUNT
    } else if name.eq_ignore_ascii_case("gauntletaward") {
        PERS_GAUNTLET_FRAG_COUNT
    } else if name.eq_ignore_ascii_case("defend") {
        PERS_DEFEND_COUNT
    } else if name.eq_ignore_ascii_case("assist") {
        PERS_ASSIST_COUNT
    } else {
        return None;
    };

    ps.persistant[slot] = ps.persistant[slot].saturating_add(1);
    Some(format!("Gave {name}\n"))
}

fn apply_bg_item(item: &'static GItem, ps: &mut PlayerState) -> Result<String, &'static str> {
    let max_health = effective_max_health(ps);
    let dummy = GEntity::default();

    match item.gi_type {
        IT_WEAPON => {
            let _ = pickup_weapon(&dummy, item, ps, &ItemRules::default());
        }
        IT_AMMO => {
            let _ = pickup_ammo(&dummy, item, ps);
        }
        IT_ARMOR => {
            let cap = max_health.saturating_mul(2);
            ps.stats[STAT_ARMOR] = ps.stats[STAT_ARMOR].saturating_add(item.quantity).min(cap);
        }
        IT_HEALTH => {
            let cap = if item.quantity == 5 || item.quantity == 100 {
                max_health.saturating_mul(2)
            } else {
                max_health
            };
            ps.stats[STAT_HEALTH] = ps.stats[STAT_HEALTH].saturating_add(item.quantity).min(cap);
        }
        IT_POWERUP => {
            let _ = pickup_powerup(&dummy, item, ps, ps.command_time);
        }
        IT_HOLDABLE => {
            let idx = item_index(item).ok_or("Unknown item.\n")?;
            let _ = pickup_holdable(idx, item, ps);
        }
        IT_TEAM => {
            if let Ok(tag) = usize::try_from(item.gi_tag)
                && let Some(slot) = ps.powerups.get_mut(tag)
            {
                *slot = i32::MAX;
            }
        }
        _ => return Err("Unknown item.\n"),
    }

    Ok(format!("Gave {}\n", item.pickup_name))
}

/// `Cmd_Give_f`: applies a [`GiveTarget`] mutation to `ps` when cheats are
/// enabled and the player is alive.
///
/// # Errors
///
/// - Returns [`CHEATS_NOT_ENABLED_MSG`] when `cheats` is [`CheatPolicy::Disabled`].
/// - Returns [`MUST_BE_ALIVE_MSG`] when `ps.stats[STAT_HEALTH] <= 0`.
/// - Returns `"Unknown item.\n"` when `GiveTarget::ItemByName` does not match
///   any Q3A award shortcut or `bg_itemlist` entry.
pub fn apply_give_command(
    target: &GiveTarget,
    ps: &mut PlayerState,
    cheats: CheatPolicy,
) -> Result<String, &'static str> {
    check_cheats_ok(cheats, PlayerLifeState::from_player_state(ps))?;
    let max_health = effective_max_health(ps);

    match target {
        GiveTarget::All => {
            ps.stats[STAT_HEALTH] = max_health;
            ps.stats[STAT_WEAPONS] = ALL_WEAPONS_MASK;
            for ammo_slot in &mut ps.ammo[..MAX_WEAPONS] {
                *ammo_slot = GIVE_DEFAULT_AMMO;
            }
            ps.stats[STAT_ARMOR] = GIVE_DEFAULT_ARMOR;
            Ok("Gave all\n".to_owned())
        }
        GiveTarget::Health(amount) => {
            let value = amount.map_or(max_health, |n| n.clamp(1, GIVE_MAX_VALUE));
            ps.stats[STAT_HEALTH] = value;
            Ok(format!("Gave {value} health\n"))
        }
        GiveTarget::Armor(amount) => {
            let value = amount.map_or(GIVE_DEFAULT_ARMOR, |n| n.clamp(0, GIVE_MAX_VALUE));
            ps.stats[STAT_ARMOR] = value;
            Ok(format!("Gave {value} armor\n"))
        }
        GiveTarget::Weapons => {
            ps.stats[STAT_WEAPONS] = ALL_WEAPONS_MASK;
            Ok("Gave weapons\n".to_owned())
        }
        GiveTarget::Ammo(amount) => {
            let value = amount.map_or(GIVE_DEFAULT_AMMO, |n| n.clamp(0, GIVE_MAX_VALUE));
            for ammo_slot in &mut ps.ammo[..MAX_WEAPONS] {
                *ammo_slot = value;
            }
            Ok(format!("Gave {value} ammo\n"))
        }
        GiveTarget::ItemByName(raw_name) => {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                return Err("Unknown item.\n");
            }
            if let Some(msg) = apply_award_shortcut(trimmed, ps) {
                return Ok(msg);
            }
            let item = find_item_by_name_or_classname(trimmed).ok_or("Unknown item.\n")?;
            apply_bg_item(item, ps)
        }
    }
}

/// `Cmd_God_f`: toggles [`FL_GODMODE`] in `flags` and returns the exact Q3A
/// console confirmation (`"godmode ON\n"` or `"godmode OFF\n"`).
///
/// # Errors
///
/// Returns [`CHEATS_NOT_ENABLED_MSG`] or [`MUST_BE_ALIVE_MSG`] via
/// [`check_cheats_ok`].
pub const fn toggle_god(
    flags: &mut PlayerCheatFlags,
    cheats: CheatPolicy,
    life_state: PlayerLifeState,
) -> Result<&'static str, &'static str> {
    if let Err(msg) = check_cheats_ok(cheats, life_state) {
        return Err(msg);
    }
    flags.entity_flags ^= FL_GODMODE;
    if flags.is_godmode() {
        Ok("godmode ON\n")
    } else {
        Ok("godmode OFF\n")
    }
}

/// `Cmd_Notarget_f`: toggles [`FL_NOTARGET`] in `flags` and returns the exact
/// Q3A console confirmation (`"notarget ON\n"` or `"notarget OFF\n"`).
///
/// # Errors
///
/// Returns [`CHEATS_NOT_ENABLED_MSG`] or [`MUST_BE_ALIVE_MSG`] via
/// [`check_cheats_ok`].
pub const fn toggle_notarget(
    flags: &mut PlayerCheatFlags,
    cheats: CheatPolicy,
    life_state: PlayerLifeState,
) -> Result<&'static str, &'static str> {
    if let Err(msg) = check_cheats_ok(cheats, life_state) {
        return Err(msg);
    }
    flags.entity_flags ^= FL_NOTARGET;
    if flags.is_notarget() {
        Ok("notarget ON\n")
    } else {
        Ok("notarget OFF\n")
    }
}

/// `Cmd_Noclip_f`: toggles `flags.noclip` and returns the exact Q3A console
/// confirmation (`"noclip ON\n"` or `"noclip OFF\n"`).
///
/// # Errors
///
/// Returns [`CHEATS_NOT_ENABLED_MSG`] or [`MUST_BE_ALIVE_MSG`] via
/// [`check_cheats_ok`].
pub const fn toggle_noclip(
    flags: &mut PlayerCheatFlags,
    cheats: CheatPolicy,
    life_state: PlayerLifeState,
) -> Result<&'static str, &'static str> {
    if let Err(msg) = check_cheats_ok(cheats, life_state) {
        return Err(msg);
    }
    flags.noclip = !flags.noclip;
    if flags.noclip {
        Ok("noclip ON\n")
    } else {
        Ok("noclip OFF\n")
    }
}

/// Synchronizes `ps.pm_type` with `flags.noclip` for an active living player
/// (`ClientThink_real` noclip branch in `code/game/g_active.c`).
pub const fn apply_noclip_to_player_state(flags: &PlayerCheatFlags, ps: &mut PlayerState) {
    if flags.noclip {
        ps.pm_type = PM_NOCLIP;
    } else if ps.pm_type == PM_NOCLIP {
        ps.pm_type = if ps.stats[STAT_HEALTH] <= 0 {
            PM_DEAD
        } else {
            PM_NORMAL
        };
    }
}

/// Result of executing `kill` (`Cmd_Kill_f`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillOutcome {
    /// Player was killed cleanly (`FL_GODMODE` cleared, health set to `-999`).
    Killed {
        /// Lethal self-damage value (`100000`).
        damage: i32,
        /// Means of death (`MOD_SUICIDE`).
        means_of_death: i32,
        /// Server timestamp (ms) recorded for subsequent anti-spam checks.
        timestamp_ms: i32,
    },
    /// Spectators cannot suicide; command was silently ignored.
    IgnoredSpectator,
    /// Player is already dead (`STAT_HEALTH <= 0`); command was silently ignored.
    IgnoredAlreadyDead,
    /// Command was rejected by the 1000ms anti-spam throttle.
    RateLimited {
        /// Remaining milliseconds before `kill` is accepted again.
        retry_after_ms: i32,
    },
}

/// `Cmd_Kill_f`: kills a living non-spectator player, clearing [`FL_GODMODE`],
/// setting `STAT_HEALTH` to [`KILL_SUICIDE_HEALTH`] (`-999`), and enforcing a
/// [`KILL_ANTI_SPAM_MS`] (`1000` ms) anti-spam window.
pub const fn cmd_kill(
    team: Team,
    ps: &mut PlayerState,
    cheat_flags: &mut PlayerCheatFlags,
    last_kill_time_ms: Option<i32>,
    now_ms: i32,
) -> KillOutcome {
    if matches!(team, Team::Spectator) {
        return KillOutcome::IgnoredSpectator;
    }
    if ps.stats[STAT_HEALTH] <= 0 {
        return KillOutcome::IgnoredAlreadyDead;
    }
    if let Some(prev_ms) = last_kill_time_ms
        && now_ms >= prev_ms
    {
        let elapsed = now_ms.saturating_sub(prev_ms);
        if elapsed < KILL_ANTI_SPAM_MS {
            return KillOutcome::RateLimited {
                retry_after_ms: KILL_ANTI_SPAM_MS.saturating_sub(elapsed),
            };
        }
    }

    cheat_flags.clear_godmode();
    ps.stats[STAT_HEALTH] = KILL_SUICIDE_HEALTH;
    ps.pm_type = PM_DEAD;
    ps.e_flags |= EF_DEAD;

    KillOutcome::Killed {
        damage: KILL_SUICIDE_DAMAGE,
        means_of_death: MOD_SUICIDE,
        timestamp_ms: now_ms,
    }
}

/// `Cmd_Where_f`: formats a world origin as `"(x y z)\n"` using integer
/// truncation matching `vtos`.
#[must_use]
pub fn cmd_where(origin: [f32; 3]) -> String {
    format!("{}\n", vtos(origin))
}

/// `Cmd_SetViewpos_f`: parses `setviewpos x y z yaw` (either `[x, y, z, yaw]`
/// or `["setviewpos", x, y, z, yaw]`), teleports `ps` via [`teleport_player`],
/// and returns the landed `ps.origin` (`[x, y, z + 1.0]`).
///
/// # Errors
///
/// - Returns [`CHEATS_NOT_ENABLED_MSG`] when `cheats` is [`CheatPolicy::Disabled`].
/// - Returns `"usage: setviewpos x y z yaw\n"` when the argument count is not
///   4 coordinates (or 5 with leading `"setviewpos"`) or any coordinate is not
///   a finite `f32`.
pub fn cmd_setviewpos(
    args: &[&str],
    ps: &mut PlayerState,
    cheats: CheatPolicy,
) -> Result<[f32; 3], &'static str> {
    if matches!(cheats, CheatPolicy::Disabled) {
        return Err(CHEATS_NOT_ENABLED_MSG);
    }

    let coords = if args.len() == 5 && args[0].eq_ignore_ascii_case("setviewpos") {
        &args[1..5]
    } else if args.len() == 4 {
        args
    } else {
        return Err("usage: setviewpos x y z yaw\n");
    };

    let parse_finite = |token: &str| -> Result<f32, &'static str> {
        let Ok(value) = token.trim().parse::<f32>() else {
            return Err("usage: setviewpos x y z yaw\n");
        };
        if value.is_finite() {
            Ok(value)
        } else {
            Err("usage: setviewpos x y z yaw\n")
        }
    };

    let origin = [
        parse_finite(coords[0])?,
        parse_finite(coords[1])?,
        parse_finite(coords[2])?,
    ];
    let yaw = parse_finite(coords[3])?;
    let angles = [0.0_f32, yaw, 0.0_f32];

    let outcome = teleport_player(ps, [0; 3], ps.persistant[PERS_TEAM], origin, angles);
    Ok(outcome.destination_origin)
}

/// `Cmd_LevelShot_f`: validates local-client, cheat, and non-singleplayer
/// preconditions before issuing `"clientLevelShot"`.
///
/// # Errors
///
/// - Returns `"The levelshot command must be executed by a local client\n"` for
///   remote clients.
/// - Returns [`CHEATS_NOT_ENABLED_MSG`] or [`MUST_BE_ALIVE_MSG`] via
///   [`check_cheats_ok`].
/// - Returns `"Must not be in singleplayer mode for levelshot\n"` when
///   `gametype` is [`GameType::SinglePlayer`].
pub const fn cmd_levelshot(
    locality: ClientLocality,
    cheats: CheatPolicy,
    life_state: PlayerLifeState,
    gametype: GameType,
) -> Result<&'static str, &'static str> {
    if matches!(locality, ClientLocality::Remote) {
        return Err("The levelshot command must be executed by a local client\n");
    }
    if let Err(msg) = check_cheats_ok(cheats, life_state) {
        return Err(msg);
    }
    if matches!(gametype, GameType::SinglePlayer) {
        return Err("Must not be in singleplayer mode for levelshot\n");
    }
    Ok("clientLevelShot")
}

/// `Cmd_Stats_f`: formats AAS area exploration coverage (`"<pct>% level coverage\n"`)
/// matching the diagnostic formula in `code/game/g_cmds.c`, returning `None`
/// when `total_areas == 0` (avoiding division by zero).
#[must_use]
pub fn cmd_stats(visited_areas: usize, total_areas: usize) -> Option<String> {
    if total_areas == 0 {
        return None;
    }
    let clamped = visited_areas.min(total_areas);
    let percent = clamped.saturating_mul(100) / total_areas;
    Some(format!("{percent}% level coverage\n"))
}

// ---------------------------------------------------------------------------
// Section 3: Spectator Follow & Team Switching
// ---------------------------------------------------------------------------

/// Direction for spectator follow cycling (`Cmd_FollowCycle_f`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FollowDir {
    /// Cycle forward to the next eligible client (`follownext`, `dir = +1`).
    Next,
    /// Cycle backward to the previous eligible client (`followprev`, `dir = -1`).
    Prev,
}

/// Compact client roster entry consulted by follow, lookup, voting, and chat
/// handlers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientSummary {
    /// Client slot index (`0..MAX_CLIENTS`).
    pub client_num: usize,
    /// Client display name (`pers.netname`, may include `^<color>` codes).
    pub name: String,
    /// Session team affiliation (`sess.sessionTeam`).
    pub team: Team,
    /// Whether this client is fully connected (`pers.connected == CON_CONNECTED`).
    pub is_connected: bool,
    /// Whether this client is currently spectating.
    pub is_spectator: bool,
}

impl ClientSummary {
    /// Returns `true` when this client is connected and actively playing (not a
    /// spectator).
    #[must_use]
    pub const fn is_followable(&self) -> bool {
        self.is_connected && !self.is_spectator && !matches!(self.team, Team::Spectator)
    }
}

/// Matching mode for [`client_number_from_string`] (`ClientNumberFromString`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ClientLookupMode {
    /// Try numeric slot match first, then case-insensitive cleaned name match.
    #[default]
    NumAndName,
    /// Match numeric client slot indices only (`clientkick`).
    NumOnly,
    /// Match cleaned player names only (`kick`).
    NameOnly,
}

/// `ClientNumberFromString`: resolves a connected client slot by slot number
/// and/or cleaned player name.
///
/// # Errors
///
/// Returns `format!("User {query} is not on the server\n")` when no connected
/// client matches `query` under `mode`.
pub fn client_number_from_string(
    clients: &[ClientSummary],
    query: &str,
    mode: ClientLookupMode,
) -> Result<usize, String> {
    let check_nums = matches!(
        mode,
        ClientLookupMode::NumAndName | ClientLookupMode::NumOnly
    );
    let check_names = matches!(
        mode,
        ClientLookupMode::NumAndName | ClientLookupMode::NameOnly
    );

    if check_nums
        && string_is_integer(query)
        && let Ok(slot) = query.parse::<usize>()
        && clients
            .iter()
            .any(|client| client.is_connected && client.client_num == slot)
    {
        return Ok(slot);
    }

    if check_names {
        for client in clients {
            if !client.is_connected {
                continue;
            }
            if strip_color_codes(&client.name).eq_ignore_ascii_case(query) {
                return Ok(client.client_num);
            }
        }
    }

    Err(format!("User {query} is not on the server\n"))
}

/// `Cmd_FollowCycle_f`: advances or rewinds a spectator's followed client
/// target, skipping `self_num`, disconnected slots, and spectators, and
/// wrapping around the `clients` roster.
///
/// Returns `None` when no eligible client exists to follow.
#[must_use]
pub fn follow_cycle(
    clients: &[ClientSummary],
    self_num: usize,
    current_target: Option<usize>,
    dir: FollowDir,
) -> Option<usize> {
    let len = clients.len();
    if len == 0 {
        return None;
    }

    let is_valid = |client: &ClientSummary| client.is_followable() && client.client_num != self_num;

    if let Some(target_num) = current_target
        && let Some(start_idx) = clients.iter().position(|c| c.client_num == target_num)
    {
        for step in 1..=len {
            let idx = match dir {
                FollowDir::Next => (start_idx + step) % len,
                FollowDir::Prev => (start_idx + len - step) % len,
            };
            if let Some(candidate) = clients.get(idx)
                && is_valid(candidate)
            {
                return Some(candidate.client_num);
            }
        }
        return None;
    }

    match dir {
        FollowDir::Next => clients.iter().find(|c| is_valid(c)).map(|c| c.client_num),
        FollowDir::Prev => clients
            .iter()
            .rev()
            .find(|c| is_valid(c))
            .map(|c| c.client_num),
    }
}

/// Outcome of `Cmd_Follow_f` (`resolve_follow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FollowOutcome {
    /// Spectator should begin following the resolved client slot.
    Following(usize),
    /// `follow` with no argument while following drops back to free spectator mode.
    StoppedFollowing,
    /// Command had no effect (target was self, another spectator, or not following).
    Unchanged,
    /// Target client string was not found on the server.
    UserNotFound(String),
}

/// `Cmd_Follow_f`: resolves a `follow [target]` command for client `self_num`.
#[must_use]
pub fn resolve_follow(
    clients: &[ClientSummary],
    self_num: usize,
    arg: Option<&str>,
    current_state: SpectatorState,
) -> FollowOutcome {
    let Some(query) = arg else {
        return if current_state == SpectatorState::Follow {
            FollowOutcome::StoppedFollowing
        } else {
            FollowOutcome::Unchanged
        };
    };

    let target_num = match client_number_from_string(clients, query, ClientLookupMode::NumAndName) {
        Ok(num) => num,
        Err(msg) => return FollowOutcome::UserNotFound(msg),
    };

    if target_num == self_num {
        return FollowOutcome::Unchanged;
    }

    let Some(target) = clients.iter().find(|c| c.client_num == target_num) else {
        return FollowOutcome::Unchanged;
    };
    if !target.is_followable() {
        return FollowOutcome::Unchanged;
    }

    FollowOutcome::Following(target_num)
}

/// `StopFollowing`: drops a client out of chasecam follow mode back to free
/// spectator control, restoring `ps.client_num` and clearing `PMF_FOLLOW`.
pub const fn stop_following(ps: &mut PlayerState, own_client_num: i32) {
    ps.persistant[PERS_TEAM] = TEAM_SPECTATOR;
    ps.pm_flags &= !PMF_FOLLOW;
    ps.client_num = own_client_num;
    if ps.stats[STAT_HEALTH] <= 0 {
        ps.stats[STAT_HEALTH] = 1;
    }
}

/// Team balance enforcement policy (`g_teamForceBalance` in `g_cmds.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamBalancePolicy {
    /// Allow switching to either team regardless of player counts (`g_teamForceBalance = 0`).
    #[default]
    Unrestricted,
    /// Enforce Q3A team balance (`g_teamForceBalance = 1`), permitting a post-switch
    /// player-count spread of at most two.
    Enforced,
}

/// Result of resolving a `team <arg>` switch request (`SetTeam` / `Cmd_Team_f`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamSwitchOutcome {
    /// Player should transition to the resolved [`Team`].
    Switched(Team),
    /// Player is already on the requested team; no change needed.
    AlreadyOnTeam,
    /// Switch was rejected with an exact Q3A message (e.g. team balance overflow).
    Denied(&'static str),
}

/// `SetTeam` / `Cmd_Team_f`: resolves a team switch argument against the active
/// [`GameType`], current team, current red/blue team sizes, and
/// [`TeamBalancePolicy`].
///
/// `red_count` and `blue_count` represent the current player counts on Red and
/// Blue (including the requesting player if `current_team` is `Red` or `Blue`).
/// When `force_balance` is [`TeamBalancePolicy::Enforced`], switching onto a
/// team that already has more than 1 extra player relative to the opposing team
/// (excluding the requesting player, matching C `TeamCount(clientNum, ...)`)
/// is denied with the exact Q3A message.
#[must_use]
pub fn resolve_team_switch(
    arg: &str,
    current_team: Team,
    gametype: GameType,
    red_count: usize,
    blue_count: usize,
    force_balance: TeamBalancePolicy,
) -> TeamSwitchOutcome {
    let trimmed = arg.trim();

    let other_red = if current_team == Team::Red {
        red_count.saturating_sub(1)
    } else {
        red_count
    };
    let other_blue = if current_team == Team::Blue {
        blue_count.saturating_sub(1)
    } else {
        blue_count
    };

    let requested_team = if trimmed.eq_ignore_ascii_case("scoreboard")
        || trimmed.eq_ignore_ascii_case("score")
        || trimmed.eq_ignore_ascii_case("follow1")
        || trimmed.eq_ignore_ascii_case("follow2")
        || trimmed.eq_ignore_ascii_case("spectator")
        || trimmed.eq_ignore_ascii_case("s")
    {
        Team::Spectator
    } else if gametype.is_team_game() {
        if trimmed.eq_ignore_ascii_case("red") || trimmed.eq_ignore_ascii_case("r") {
            Team::Red
        } else if trimmed.eq_ignore_ascii_case("blue") || trimmed.eq_ignore_ascii_case("b") {
            Team::Blue
        } else {
            pick_team(other_red, other_blue, 0, 0)
        }
    } else {
        Team::Free
    };

    if requested_team == current_team {
        return TeamSwitchOutcome::AlreadyOnTeam;
    }

    if gametype.is_team_game() && force_balance == TeamBalancePolicy::Enforced {
        if requested_team == Team::Red && other_red.saturating_sub(other_blue) > 1 {
            return TeamSwitchOutcome::Denied("Red team has too many players.\n");
        }
        if requested_team == Team::Blue && other_blue.saturating_sub(other_red) > 1 {
            return TeamSwitchOutcome::Denied("Blue team has too many players.\n");
        }
    }

    TeamSwitchOutcome::Switched(requested_team)
}

/// `Cmd_Team_f` (no-argument query): returns the exact Q3A team label message.
#[must_use]
pub const fn cmd_team_query(current_team: Team) -> &'static str {
    match current_team {
        Team::Blue => "Blue team\n",
        Team::Red => "Red team\n",
        Team::Free => "Free team\n",
        Team::Spectator => "Spectator team\n",
    }
}

/// Checks the 5-second `switchTeamTime` anti-spam guard from `Cmd_Team_f`.
///
/// # Errors
///
/// Returns `"May not switch teams more than once per 5 seconds.\n"` when
/// `switch_team_time_ms > now_ms`.
pub const fn check_team_switch_cooldown(
    switch_team_time_ms: i32,
    now_ms: i32,
) -> Result<(), &'static str> {
    if switch_team_time_ms > now_ms {
        Err("May not switch teams more than once per 5 seconds.\n")
    } else {
        Ok(())
    }
}

/// `BroadcastTeamChange`: formats the server center-print command announcing a
/// client's team transition, or `None` when a spectator remains a spectator.
#[must_use]
pub fn format_broadcast_team_change(
    netname: &str,
    new_team: Team,
    old_team: Team,
) -> Option<String> {
    let clean_name = sanitize_wire_fragment(netname, MAX_SAY_TEXT);
    match new_team {
        Team::Red => Some(format!("cp \"{clean_name}^7 joined the red team.\n\"")),
        Team::Blue => Some(format!("cp \"{clean_name}^7 joined the blue team.\n\"")),
        Team::Spectator if old_team != Team::Spectator => {
            Some(format!("cp \"{clean_name}^7 joined the spectators.\n\""))
        }
        Team::Free => Some(format!("cp \"{clean_name}^7 joined the battle.\n\"")),
        Team::Spectator => None,
    }
}

// ---------------------------------------------------------------------------
// Section 4: Voting, Chat Formatting & Game Commands
// ---------------------------------------------------------------------------

/// Whether a server or team ballot is currently active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VoteActivity {
    /// No vote is currently running.
    #[default]
    Idle,
    /// A vote is already in progress.
    InProgress,
}

/// Whether a client has already cast a ballot in the active vote (`EF_VOTED` /
/// `EF_TEAMVOTED`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VotedStatus {
    /// Client has not voted yet in this ballot.
    #[default]
    NotVoted,
    /// Client has already cast a ballot in this ballot.
    AlreadyVoted,
}

/// Validation result for `Cmd_CallVote_f` (`validate_callvote`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallVoteValidation {
    /// Vote passed all security, quota, and command checks.
    Accepted {
        /// Canonical Q3A vote command keyword.
        command: String,
        /// Console command string to execute if the vote passes (`level.voteString`).
        vote_string: String,
        /// Human-readable banner displayed to clients (`level.voteDisplayString`).
        display_string: String,
    },
    /// Vote was rejected with the exact Q3A message.
    Rejected(&'static str),
}

fn has_vote_injection(text: &str) -> bool {
    text.bytes()
        .any(|b| matches!(b, b'\n' | b'\r' | b';' | b'"'))
}

fn canonical_vote_command(cmd: &str) -> Option<&'static str> {
    ALLOWED_VOTE_COMMANDS
        .iter()
        .copied()
        .find(|allowed| allowed.eq_ignore_ascii_case(cmd))
}

fn validate_callvote_preconditions(
    allow_vote: AllowVotePolicy,
    activity: VoteActivity,
    caller_vote_count: usize,
    caller_team: Team,
) -> Result<(), &'static str> {
    if allow_vote == AllowVotePolicy::Disabled {
        return Err("Voting not allowed here.\n");
    }
    if activity == VoteActivity::InProgress {
        return Err("A vote is already in progress.\n");
    }
    if caller_vote_count >= MAX_VOTE_COUNT {
        return Err("You have called the maximum number of votes.\n");
    }
    if caller_team == Team::Spectator {
        return Err("Not allowed to call a vote as spectator.\n");
    }
    Ok(())
}

fn format_validated_callvote(canonical: &'static str, trimmed_arg: &str) -> CallVoteValidation {
    match canonical {
        "g_gametype" => {
            let Ok(gt) = trimmed_arg.parse::<i32>() else {
                return CallVoteValidation::Rejected("Invalid gametype.\n");
            };
            if gt == GT_SINGLE_PLAYER || !(GT_FFA..GT_MAX_GAME_TYPE).contains(&gt) {
                return CallVoteValidation::Rejected("Invalid gametype.\n");
            }
            let gt_idx = usize::try_from(gt).unwrap_or(0);
            let name = GAME_TYPE_NAMES.get(gt_idx).copied().unwrap_or("Unknown");
            CallVoteValidation::Accepted {
                command: canonical.to_owned(),
                vote_string: format!("{canonical} {gt}"),
                display_string: format!("{canonical} {name}"),
            }
        }
        "map" => {
            if trimmed_arg.is_empty() || trimmed_arg.split_ascii_whitespace().count() != 1 {
                return CallVoteValidation::Rejected("Invalid vote string.\n");
            }
            let formatted = format!("map {trimmed_arg}");
            CallVoteValidation::Accepted {
                command: canonical.to_owned(),
                vote_string: formatted.clone(),
                display_string: formatted,
            }
        }
        "nextmap" => CallVoteValidation::Accepted {
            command: canonical.to_owned(),
            vote_string: "vstr nextmap".to_owned(),
            display_string: "vstr nextmap".to_owned(),
        },
        "kick" => {
            if trimmed_arg.is_empty() {
                return CallVoteValidation::Rejected("Invalid vote string.\n");
            }
            CallVoteValidation::Accepted {
                command: canonical.to_owned(),
                vote_string: format!("kick \"{trimmed_arg}\""),
                display_string: format!("kick {trimmed_arg}"),
            }
        }
        "clientkick" => {
            if !string_is_integer(trimmed_arg) {
                return CallVoteValidation::Rejected("Invalid vote string.\n");
            }
            let formatted = format!("clientkick {trimmed_arg}");
            CallVoteValidation::Accepted {
                command: canonical.to_owned(),
                vote_string: formatted.clone(),
                display_string: formatted,
            }
        }
        "timelimit" | "fraglimit" | "capturelimit" => {
            if trimmed_arg.parse::<u32>().is_err() {
                return CallVoteValidation::Rejected("Invalid vote string.\n");
            }
            CallVoteValidation::Accepted {
                command: canonical.to_owned(),
                vote_string: format!("{canonical} \"{trimmed_arg}\""),
                display_string: format!("{canonical} {trimmed_arg}"),
            }
        }
        _ => {
            // `map_restart` and `g_doWarmup` accept an optional value argument.
            if trimmed_arg.is_empty() {
                CallVoteValidation::Accepted {
                    command: canonical.to_owned(),
                    vote_string: canonical.to_owned(),
                    display_string: canonical.to_owned(),
                }
            } else {
                CallVoteValidation::Accepted {
                    command: canonical.to_owned(),
                    vote_string: format!("{canonical} \"{trimmed_arg}\""),
                    display_string: format!("{canonical} {trimmed_arg}"),
                }
            }
        }
    }
}

/// `Cmd_CallVote_f`: validates a client's `callvote <cmd> [arg]` request
/// against server voting policy, active ballot status, per-player
/// [`MAX_VOTE_COUNT`] (`3`) quota, spectator restriction, command injection
/// guards (`;`, `\n`, `\r`, `"`), and the [`ALLOWED_VOTE_COMMANDS`] allowlist.
#[must_use]
pub fn validate_callvote(
    vote_cmd: &str,
    vote_arg: &str,
    allow_vote: AllowVotePolicy,
    activity: VoteActivity,
    caller_vote_count: usize,
    caller_team: Team,
) -> CallVoteValidation {
    if let Err(msg) =
        validate_callvote_preconditions(allow_vote, activity, caller_vote_count, caller_team)
    {
        return CallVoteValidation::Rejected(msg);
    }

    if has_vote_injection(vote_cmd) || has_vote_injection(vote_arg) {
        return CallVoteValidation::Rejected("Invalid vote string.\n");
    }

    let trimmed_cmd = vote_cmd.trim();
    let trimmed_arg = vote_arg.trim();
    let Some(canonical) = canonical_vote_command(trimmed_cmd) else {
        return CallVoteValidation::Rejected("Invalid vote string.\n");
    };

    format_validated_callvote(canonical, trimmed_arg)
}

/// Convenience wrapper around [`validate_callvote`] that accepts a single raw
/// argument line (e.g. `"map q3dm17"`, `"fraglimit 20"`, `"map q3dm17; quit"`).
#[must_use]
pub fn validate_callvote_line(
    raw_line: &str,
    allow_vote: AllowVotePolicy,
    activity: VoteActivity,
    caller_vote_count: usize,
    caller_team: Team,
) -> CallVoteValidation {
    if let Err(msg) =
        validate_callvote_preconditions(allow_vote, activity, caller_vote_count, caller_team)
    {
        return CallVoteValidation::Rejected(msg);
    }
    if has_vote_injection(raw_line) {
        return CallVoteValidation::Rejected("Invalid vote string.\n");
    }

    let trimmed = raw_line.trim();
    let (cmd, arg) = trimmed
        .find(|c: char| c.is_ascii_whitespace())
        .map_or((trimmed, ""), |idx| {
            (&trimmed[..idx], trimmed[idx..].trim_start())
        });

    validate_callvote(
        cmd,
        arg,
        allow_vote,
        activity,
        caller_vote_count,
        caller_team,
    )
}

/// Full server context for [`validate_callvote_with_clients`], supporting
/// `kick`/`clientkick` roster resolution, listen-server host protection, and
/// `nextmap` rotation preservation (`Cmd_CallVote_f`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallVoteContext<'a> {
    /// Whether voting is enabled (`g_allowVote`).
    pub allow_vote: AllowVotePolicy,
    /// Whether another global vote is currently in progress.
    pub activity: VoteActivity,
    /// Number of votes this client has already called (`pers.voteCount`).
    pub caller_vote_count: usize,
    /// Calling client's team (`sess.sessionTeam`).
    pub caller_team: Team,
    /// Connected client roster for resolving `kick` / `clientkick` targets.
    pub clients: &'a [ClientSummary],
    /// Optional client slot of the local listen-server host (cannot be kicked).
    pub local_host_client: Option<usize>,
    /// Optional current value of the `nextmap` cvar (for `map` and `nextmap` votes).
    pub nextmap_cvar: Option<&'a str>,
}

/// Full `Cmd_CallVote_f` validator that resolves `kick`/`clientkick` against
/// `ctx.clients`, refuses to kick `ctx.local_host_client`, and preserves
/// `ctx.nextmap_cvar` on `map` votes (or rejects `nextmap` when unset).
#[must_use]
pub fn validate_callvote_with_clients(
    vote_cmd: &str,
    vote_arg: &str,
    ctx: &CallVoteContext<'_>,
) -> CallVoteValidation {
    let base = validate_callvote(
        vote_cmd,
        vote_arg,
        ctx.allow_vote,
        ctx.activity,
        ctx.caller_vote_count,
        ctx.caller_team,
    );
    let CallVoteValidation::Accepted {
        command,
        vote_string,
        display_string,
    } = base
    else {
        return base;
    };

    let trimmed_arg = vote_arg.trim();

    match command.as_str() {
        "nextmap" => {
            let nextmap = ctx.nextmap_cvar.map_or("", str::trim);
            if nextmap.is_empty() {
                return CallVoteValidation::Rejected("nextmap not set.\n");
            }
            CallVoteValidation::Accepted {
                command,
                vote_string,
                display_string,
            }
        }
        "map" => {
            let nextmap = ctx.nextmap_cvar.map_or("", str::trim);
            if nextmap.is_empty() || has_vote_injection(nextmap) {
                CallVoteValidation::Accepted {
                    command,
                    vote_string,
                    display_string,
                }
            } else {
                let combined = format!("map {trimmed_arg}; set nextmap \"{nextmap}\"");
                CallVoteValidation::Accepted {
                    command,
                    vote_string: combined.clone(),
                    display_string: combined,
                }
            }
        }
        "kick" | "clientkick" => {
            let mode = if command == "clientkick" {
                ClientLookupMode::NumOnly
            } else {
                ClientLookupMode::NameOnly
            };
            let Ok(target_num) = client_number_from_string(ctx.clients, trimmed_arg, mode) else {
                return CallVoteValidation::Rejected("User is not on the server.\n");
            };
            if ctx.local_host_client == Some(target_num) {
                return CallVoteValidation::Rejected("Cannot kick host player.\n");
            }
            let target_name = ctx
                .clients
                .iter()
                .find(|c| c.client_num == target_num)
                .map_or(trimmed_arg, |c| c.name.as_str());
            CallVoteValidation::Accepted {
                command,
                vote_string: format!("clientkick {target_num}"),
                display_string: format!("kick {target_name}"),
            }
        }
        _ => CallVoteValidation::Accepted {
            command,
            vote_string,
            display_string,
        },
    }
}

/// Parses a `vote` / `teamvote` ballot argument matching C `Cmd_Vote_f` and
/// `Cmd_TeamVote_f`: leading `'y'`, `'Y'`, or `'1'` votes [`VoteChoice::Yes`];
/// anything else votes [`VoteChoice::No`].
#[must_use]
pub fn parse_vote_ballot(arg: &str) -> VoteChoice {
    match arg.trim().as_bytes().first() {
        Some(b'y' | b'Y' | b'1') => VoteChoice::Yes,
        _ => VoteChoice::No,
    }
}

/// `Cmd_Vote_f`: validates whether a client may cast a global vote and parses
/// their ballot.
///
/// # Errors
///
/// - Returns `"No vote in progress.\n"` when `activity` is [`VoteActivity::Idle`].
/// - Returns `"Vote already cast.\n"` when `voted` is [`VotedStatus::AlreadyVoted`].
/// - Returns `"Not allowed to vote as spectator.\n"` when `caller_team` is
///   [`Team::Spectator`].
pub fn validate_vote_cast(
    activity: VoteActivity,
    voted: VotedStatus,
    caller_team: Team,
    arg: &str,
) -> Result<VoteChoice, &'static str> {
    if activity == VoteActivity::Idle {
        return Err("No vote in progress.\n");
    }
    if voted == VotedStatus::AlreadyVoted {
        return Err("Vote already cast.\n");
    }
    if caller_team == Team::Spectator {
        return Err("Not allowed to vote as spectator.\n");
    }
    Ok(parse_vote_ballot(arg))
}

/// Input context for [`validate_call_team_vote`] (`Cmd_CallTeamVote_f`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamVoteContext<'a> {
    /// Calling client's slot index (`ps.clientNum`).
    pub caller_client_num: usize,
    /// Calling client's team (`Team::Red` or `Team::Blue` required).
    pub caller_team: Team,
    /// Number of team votes this client has already called (`pers.teamVoteCount`).
    pub caller_team_vote_count: usize,
    /// Whether voting is enabled (`g_allowVote`).
    pub allow_vote: AllowVotePolicy,
    /// Whether a team vote is already active for `caller_team`.
    pub team_vote_activity: VoteActivity,
    /// Connected client roster used to resolve `leader <player>`.
    pub clients: &'a [ClientSummary],
}

/// Validation outcome for `Cmd_CallTeamVote_f`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamVoteValidation {
    /// Team vote passed all checks and may begin.
    Accepted {
        /// Owning team (`Team::Red` or `Team::Blue`).
        team: Team,
        /// Configstring offset (`0` for Red, `1` for Blue).
        cs_offset: usize,
        /// Resolved client slot nominated as team leader.
        target_client_num: usize,
        /// Formatted `level.teamVoteString[cs_offset]` (`"leader <slot>"`).
        vote_string: String,
    },
    /// Team vote was rejected with an exact Q3A message.
    Rejected(String),
}

/// `Cmd_CallTeamVote_f`: validates a Red/Blue `callteamvote leader [player]`
/// request against voting policy, quota, command injection, and teammate
/// resolution.
#[must_use]
pub fn validate_call_team_vote(
    vote_cmd: &str,
    vote_arg: &str,
    ctx: &TeamVoteContext<'_>,
) -> TeamVoteValidation {
    let cs_offset = match ctx.caller_team {
        Team::Red => 0_usize,
        Team::Blue => 1_usize,
        Team::Spectator => {
            return TeamVoteValidation::Rejected(
                "Not allowed to call a vote as spectator.\n".to_owned(),
            );
        }
        Team::Free => {
            return TeamVoteValidation::Rejected(
                "Team votes require Red or Blue team.\n".to_owned(),
            );
        }
    };

    if ctx.allow_vote == AllowVotePolicy::Disabled {
        return TeamVoteValidation::Rejected("Voting not allowed here.\n".to_owned());
    }
    if ctx.team_vote_activity == VoteActivity::InProgress {
        return TeamVoteValidation::Rejected("A team vote is already in progress.\n".to_owned());
    }
    if ctx.caller_team_vote_count >= MAX_VOTE_COUNT {
        return TeamVoteValidation::Rejected(
            "You have called the maximum number of team votes.\n".to_owned(),
        );
    }
    if has_vote_injection(vote_cmd) || has_vote_injection(vote_arg) {
        return TeamVoteValidation::Rejected("Invalid vote string.\n".to_owned());
    }

    let trimmed_cmd = vote_cmd.trim();
    let trimmed_arg = vote_arg.trim();
    if !trimmed_cmd.eq_ignore_ascii_case("leader") {
        return TeamVoteValidation::Rejected("Invalid vote string.\n".to_owned());
    }

    let target_client_num = if trimmed_arg.is_empty() {
        ctx.caller_client_num
    } else if string_is_integer(trimmed_arg) {
        let Ok(slot) = trimmed_arg.parse::<usize>() else {
            return TeamVoteValidation::Rejected(format!("Bad client slot: {trimmed_arg}\n"));
        };
        let Some(client) = ctx.clients.iter().find(|c| c.client_num == slot) else {
            return TeamVoteValidation::Rejected(format!("Bad client slot: {slot}\n"));
        };
        if !client.is_connected {
            return TeamVoteValidation::Rejected(format!("Client {slot} is not active\n"));
        }
        if client.team != ctx.caller_team {
            return TeamVoteValidation::Rejected(format!(
                "{trimmed_arg} is not a valid player on your team.\n"
            ));
        }
        slot
    } else {
        let clean_query = strip_color_codes(trimmed_arg);
        let found = ctx.clients.iter().find(|client| {
            client.is_connected
                && client.team == ctx.caller_team
                && strip_color_codes(&client.name).eq_ignore_ascii_case(&clean_query)
        });
        let Some(client) = found else {
            return TeamVoteValidation::Rejected(format!(
                "{trimmed_arg} is not a valid player on your team.\n"
            ));
        };
        client.client_num
    };

    TeamVoteValidation::Accepted {
        team: ctx.caller_team,
        cs_offset,
        target_client_num,
        vote_string: format!("leader {target_client_num}"),
    }
}

/// `Cmd_TeamVote_f`: validates whether a Red or Blue player may cast a team
/// ballot and parses their choice.
///
/// # Errors
///
/// - Returns `"Not allowed to vote as spectator.\n"` for spectators or
///   `"Team votes require Red or Blue team.\n"` for `Team::Free`.
/// - Returns `"No team vote in progress.\n"` when `activity` is [`VoteActivity::Idle`].
/// - Returns `"Team vote already cast.\n"` when `voted` is [`VotedStatus::AlreadyVoted`].
pub fn validate_team_vote_cast(
    activity: VoteActivity,
    voted: VotedStatus,
    caller_team: Team,
    arg: &str,
) -> Result<VoteChoice, &'static str> {
    match caller_team {
        Team::Red | Team::Blue => {}
        Team::Spectator => return Err("Not allowed to vote as spectator.\n"),
        Team::Free => return Err("Team votes require Red or Blue team.\n"),
    }
    if activity == VoteActivity::Idle {
        return Err("No team vote in progress.\n");
    }
    if voted == VotedStatus::AlreadyVoted {
        return Err("Team vote already cast.\n");
    }
    Ok(parse_vote_ballot(arg))
}

/// Delivery scope of a formatted chat message (`SAY_ALL`, `SAY_TEAM`, `SAY_TELL`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatScope {
    /// Global chat to all connected clients (`SAY_ALL`).
    All,
    /// Team chat to teammates (`SAY_TEAM`; downgrades to [`ChatScope::All`] outside team games).
    Team,
    /// Private whisper to a specific client slot (`SAY_TELL`).
    Tell(usize),
}

/// Sanitized and wire-formatted Q3A chat message produced by
/// [`format_chat_command`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedChat {
    /// Effective delivery scope after gametype downgrading.
    pub scope: ChatScope,
    /// Sanitized sender display name.
    pub sender_name: String,
    /// Sanitized chat message truncated to [`MAX_SAY_TEXT`].
    pub text: String,
    /// Complete Q3A server command (`chat "..."` or `tchat "..."`).
    pub wire_command: String,
}

/// `G_Say` / `G_SayTo` / `Cmd_Say_f`: sanitizes sender/text/location and
/// formats the exact Q3A server chat wire command (`chat "..."` or
/// `tchat "..."`) with `EC` (`\x19`) framing and Q3A scope color codes
/// (`^2` green for all, `^5` cyan for team, `^6` magenta for tell).
///
/// In non-team gametypes (`!gametype.is_team_game()`), [`ChatScope::Team`]
/// automatically downgrades to [`ChatScope::All`] matching `code/game/g_cmds.c`.
#[must_use]
pub fn format_chat_command(
    scope: ChatScope,
    sender_name: &str,
    raw_text: &str,
    gametype: GameType,
    location: Option<&str>,
) -> FormattedChat {
    let effective_scope = if !gametype.is_team_game() && scope == ChatScope::Team {
        ChatScope::All
    } else {
        scope
    };

    let clean_sender = sanitize_wire_fragment(sender_name, MAX_SAY_TEXT);
    let clean_text = sanitize_chat_text(raw_text);
    let clean_location = location
        .map(|loc| sanitize_wire_fragment(loc, 64))
        .filter(|loc| !loc.is_empty());

    let (cmd, prefix, color) = match effective_scope {
        ChatScope::All => ("chat", format!("{clean_sender}^7{CHAT_ESCAPE}: "), '2'),
        ChatScope::Team => {
            let name_prefix = match clean_location.as_deref() {
                Some(loc) => {
                    format!("{CHAT_ESCAPE}({clean_sender}^7{CHAT_ESCAPE}) ({loc}){CHAT_ESCAPE}: ")
                }
                None => format!("{CHAT_ESCAPE}({clean_sender}^7{CHAT_ESCAPE}){CHAT_ESCAPE}: "),
            };
            ("tchat", name_prefix, '5')
        }
        ChatScope::Tell(_) => {
            let name_prefix = match clean_location.as_deref() {
                Some(loc) => {
                    format!("{CHAT_ESCAPE}[{clean_sender}^7{CHAT_ESCAPE}] ({loc}){CHAT_ESCAPE}: ")
                }
                None => format!("{CHAT_ESCAPE}[{clean_sender}^7{CHAT_ESCAPE}]{CHAT_ESCAPE}: "),
            };
            ("chat", name_prefix, '6')
        }
    };

    let wire_command = format!("{cmd} \"{prefix}^{color}{clean_text}\"");

    FormattedChat {
        scope: effective_scope,
        sender_name: clean_sender,
        text: clean_text,
        wire_command,
    }
}

/// `G_SayTo` recipient selection: returns the client slots that should receive
/// a chat message sent by `sender_num` on `sender_team`.
///
/// Enforces:
/// - Disconnected clients never receive chat.
/// - [`ChatScope::Team`] downgrades to [`ChatScope::All`] in non-team gametypes;
///   in team gametypes it delivers only to clients on `sender_team`.
/// - In [`GameType::Tournament`], spectators cannot message active duelists.
/// - [`ChatScope::Tell`] delivers to the target client and echoes back to
///   `sender_num` when `sender_num != target_num` (matching `Cmd_Tell_f`).
#[must_use]
pub fn chat_recipients(
    sender_num: usize,
    sender_team: Team,
    scope: ChatScope,
    gametype: GameType,
    clients: &[ClientSummary],
) -> Vec<usize> {
    let effective_scope = if !gametype.is_team_game() && scope == ChatScope::Team {
        ChatScope::All
    } else {
        scope
    };

    let blocked_by_tournament = |recipient: &ClientSummary| -> bool {
        gametype == GameType::Tournament
            && recipient.team == Team::Free
            && sender_team != Team::Free
    };

    match effective_scope {
        ChatScope::All => clients
            .iter()
            .filter(|c| c.is_connected && !blocked_by_tournament(c))
            .map(|c| c.client_num)
            .collect(),
        ChatScope::Team => clients
            .iter()
            .filter(|c| c.is_connected && c.team == sender_team && !blocked_by_tournament(c))
            .map(|c| c.client_num)
            .collect(),
        ChatScope::Tell(target_num) => {
            let mut recipients = Vec::with_capacity(2);
            if let Some(target) = clients.iter().find(|c| c.client_num == target_num)
                && target.is_connected
                && !blocked_by_tournament(target)
            {
                recipients.push(target_num);
            }
            if sender_num != target_num
                && clients
                    .iter()
                    .any(|c| c.client_num == sender_num && c.is_connected)
            {
                recipients.push(sender_num);
            }
            recipients
        }
    }
}

/// `Cmd_Tell_f`: resolves a `tell <player id> <message>` command against
/// `clients` and returns the formatted private chat message.
///
/// Accepts either `[target, message...]` or `["tell", target, message...]`.
///
/// # Errors
///
/// - Returns `"Usage: tell <player id> <message>\n"` if fewer than two
///   arguments are supplied.
/// - Returns `"User <target> is not on the server\n"` if the recipient is not
///   found among connected clients.
pub fn cmd_tell(
    args: &[&str],
    clients: &[ClientSummary],
    sender_name: &str,
    gametype: GameType,
    location: Option<&str>,
) -> Result<FormattedChat, String> {
    let body = if args
        .first()
        .is_some_and(|cmd| cmd.eq_ignore_ascii_case("tell"))
    {
        &args[1..]
    } else {
        args
    };

    if body.len() < 2 {
        return Err("Usage: tell <player id> <message>\n".to_owned());
    }

    let target_num = client_number_from_string(clients, body[0], ClientLookupMode::NumAndName)?;
    let message = body[1..].join(" ");
    Ok(format_chat_command(
        ChatScope::Tell(target_num),
        sender_name,
        &message,
        gametype,
        location,
    ))
}

/// `Cmd_GameCommand_f`: validates a `gc <player id> <order 0-6>` radio order
/// and formats it as a private `SAY_TELL` message from [`GC_ORDERS`].
///
/// Accepts either `[target, order]` or `["gc", target, order]`.
///
/// # Errors
///
/// - Returns `"Usage: gc <player id> <order 0-6>\n"` if the argument count is
///   invalid.
/// - Returns `"Bad order: <n>\n"` if the order index is outside `0..=6`.
/// - Returns `"User <target> is not on the server\n"` if the target client is
///   not connected.
pub fn cmd_game_command(
    args: &[&str],
    clients: &[ClientSummary],
    sender_name: &str,
    gametype: GameType,
) -> Result<FormattedChat, String> {
    let body = if args
        .first()
        .is_some_and(|cmd| cmd.eq_ignore_ascii_case("gc"))
    {
        &args[1..]
    } else {
        args
    };

    if body.len() != 2 {
        return Err(format!(
            "Usage: gc <player id> <order 0-{}>\n",
            GC_ORDERS.len() - 1
        ));
    }

    let order = body[1].trim().parse::<i32>().unwrap_or(-1);
    let Ok(order_idx) = usize::try_from(order) else {
        return Err(format!("Bad order: {order}\n"));
    };
    let Some(&order_text) = GC_ORDERS.get(order_idx) else {
        return Err(format!("Bad order: {order}\n"));
    };

    let target_num = client_number_from_string(clients, body[0], ClientLookupMode::NumAndName)?;
    Ok(format_chat_command(
        ChatScope::Tell(target_num),
        sender_name,
        order_text,
        gametype,
        None,
    ))
}
