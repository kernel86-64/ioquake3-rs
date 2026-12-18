//! Server console commands, IP ban filter, and post-match arena/podium logic
//! ported from `code/game/g_svcmds.c` and `code/game/g_arenas.c`.
//!
//! This module provides three self-contained subsystems:
//! - IPv4 packet ban filtering ([`IpFilter`], [`IpFilterList`], [`parse_ip_filter`])
//! - Server console command parsing and formatting ([`GameSvCmd`], [`parse_game_svcmd`],
//!   [`format_entity_list_line`])
//! - Post-match victory podium placement and tournament/single-player progress reporting
//!   ([`compute_podium_placements`], [`update_tournament_info_string`],
//!   [`update_single_player_progress`])

use std::fmt::{self, Write as _};

use ioq3_qcommon::msg::MAX_STRING_CHARS;
use ioq3_qcommon::q_math::{angle_vectors, vectoangles, vector_ma, vector_subtract};
use ioq3_qcommon::q_shared::{com_clamp, info_set_value_for_key, info_value_for_key};

use crate::bg_public::{
    ARENAS_PER_TIER, ET_BEAM, ET_GENERAL, ET_GRAPPLE, ET_INVISIBLE, ET_ITEM, ET_MISSILE, ET_MOVER,
    ET_PLAYER, ET_PORTAL, ET_PUSH_TRIGGER, ET_SPEAKER, ET_TELEPORT_TRIGGER, RANK_TIED_FLAG,
    TEAM_SPECTATOR,
};
use crate::g_active::concat_args;
use crate::g_utils::GEntity;

// ---------------------------------------------------------------------------
// Constants (`code/game/g_svcmds.c`, `code/game/g_bot.c`, `code/game/g_arenas.c`)
// ---------------------------------------------------------------------------

/// Maximum number of IP filter entries (`MAX_IPFILTERS` in `code/game/g_svcmds.c`).
pub const MAX_IPFILTERS: usize = 1024;

/// Maximum cvar string buffer length including NUL (`MAX_CVAR_VALUE_STRING` in
/// `code/qcommon/q_shared.h`), limiting the serialized `g_banIPs` cvar.
pub const MAX_CVAR_VALUE_STRING: usize = 256;

/// Default bot skill level used when `addbot` omits the skill argument (`Svcmd_AddBot_f`).
pub const DEFAULT_BOT_SKILL: f32 = 4.0;

/// Minimum allowed bot skill level (`Com_Clamp(1, 5, ...)` in `Svcmd_AddBot_f`).
pub const MIN_BOT_SKILL: f32 = 1.0;

/// Maximum allowed bot skill level (`Com_Clamp(1, 5, ...)` in `Svcmd_AddBot_f`).
pub const MAX_BOT_SKILL: f32 = 5.0;

/// Local offset for the first-place player model relative to the victory podium
/// (`offsetFirst` in `code/game/g_arenas.c`).
pub const OFFSET_FIRST: [f32; 3] = [0.0, 0.0, 74.0];

/// Local offset for the second-place player model relative to the victory podium
/// (`offsetSecond` in `code/game/g_arenas.c`).
pub const OFFSET_SECOND: [f32; 3] = [-10.0, 60.0, 54.0];

/// Local offset for the third-place player model relative to the victory podium
/// (`offsetThird` in `code/game/g_arenas.c`).
pub const OFFSET_THIRD: [f32; 3] = [-19.0, -60.0, 45.0];

/// Default forward distance from the intermission camera to the victory podium
/// (`g_podiumDist` placement distance).
pub const PODIUM_DIST: f32 = 110.0;

/// Default downward Z drop from the intermission camera to the podium base
/// (`g_podiumDrop` default in `code/game/g_main.c`).
pub const PODIUM_DROP: f32 = 70.0;

/// Delay in milliseconds before the first-place winner starts celebrating on the podium
/// (`SpawnModelsOnVictoryPads` in `code/game/g_arenas.c`).
pub const PODIUM_CELEBRATE_DELAY_MS: i32 = 2000;

/// Duration of the victory taunt gesture in milliseconds (`TIMER_GESTURE = 34*66+50`
/// in `code/game/g_arenas.c`).
pub const TIMER_GESTURE_MS: i32 = 34 * 66 + 50;

/// Think interval in milliseconds for `PodiumPlacementThink` (`code/game/g_arenas.c`).
pub const PODIUM_THINK_INTERVAL_MS: i32 = 100;

/// Minimum single-player skill tier for `g_spScores*` (`UI_SetBestScore`).
pub const MIN_SP_SKILL: i32 = 1;

/// Maximum single-player skill tier for `g_spScores*` (`UI_SetBestScore`).
pub const MAX_SP_SKILL: i32 = 5;

/// Minimum valid single-player finishing rank stored in `g_spScores*` (`1` = 1st place).
pub const MIN_SP_RANK: i32 = 1;

/// Maximum valid single-player finishing rank stored in `g_spScores*` (`8` = 8th / spectator).
pub const MAX_SP_RANK: i32 = 8;

// ---------------------------------------------------------------------------
// Section 1: IP Ban Filter (`code/game/g_svcmds.c`)
// ---------------------------------------------------------------------------

/// Packet filtering mode corresponding to the `g_filterBan` cvar in `code/game/g_svcmds.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FilterBanMode {
    /// `g_filterBan 1` (default): addresses matching the filter list are banned.
    #[default]
    Enabled,
    /// `g_filterBan 0`: ban filtering is inverted into allow-list mode so addresses
    /// matching the list bypass the ban and non-matching remote addresses are rejected.
    Disabled,
}

/// Errors produced when adding an IP address filter to [`IpFilterList`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpFilterError {
    /// The filter list already holds [`MAX_IPFILTERS`] entries.
    ListFull,
    /// The supplied string is not a valid IPv4 address or wildcard filter mask.
    InvalidAddress(String),
}

impl fmt::Display for IpFilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ListFull => f.write_str("IP filter list is full"),
            Self::InvalidAddress(addr) => write!(f, "Bad filter address: {addr}"),
        }
    }
}

impl std::error::Error for IpFilterError {}

/// Single IPv4 bitmask filter entry (`ipFilter_t` in `code/game/g_svcmds.c`).
///
/// Octets are packed in little-endian byte order (`[a, b, c, d]` -> `u32::from_le_bytes`),
/// matching C `*(unsigned *)b` on little-endian targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IpFilter {
    /// Octet match mask (`255` for exact octet, `0` for wildcard).
    pub mask: u32,
    /// Octet comparison value (`0` in wildcard positions).
    pub compare: u32,
}

impl IpFilter {
    /// Builds an [`IpFilter`] from 4-byte comparison and mask octet arrays.
    #[must_use]
    pub const fn from_octets(compare: [u8; 4], mask: [u8; 4]) -> Self {
        Self {
            mask: u32::from_le_bytes(mask),
            compare: u32::from_le_bytes(compare),
        }
    }

    /// Returns the four comparison octets in network order `[a, b, c, d]`.
    #[must_use]
    pub const fn compare_octets(self) -> [u8; 4] {
        self.compare.to_le_bytes()
    }

    /// Returns the four mask octets in network order `[m0, m1, m2, m3]`.
    #[must_use]
    pub const fn mask_octets(self) -> [u8; 4] {
        self.mask.to_le_bytes()
    }

    /// Reports whether the packed IPv4 address `addr` matches this filter.
    #[must_use]
    pub const fn matches_addr(self, addr: u32) -> bool {
        (addr & self.mask) == self.compare
    }

    /// Formats this filter in `UpdateIPBans` wildcard notation (e.g. `"192.168.1.*"`).
    #[must_use]
    pub fn format_pattern(self) -> String {
        self.to_string()
    }
}

impl fmt::Display for IpFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let compare = self.compare_octets();
        let mask = self.mask_octets();
        for idx in 0..4 {
            if idx > 0 {
                f.write_str(".")?;
            }
            if mask[idx] == 255 {
                write!(f, "{}", compare[idx])?;
            } else {
                f.write_str("*")?;
            }
        }
        Ok(())
    }
}

fn is_localhost(text: &str) -> bool {
    let trimmed = text.trim();
    let host = trimmed
        .split_once(':')
        .map_or(trimmed, |(host_part, _)| host_part);
    host.eq_ignore_ascii_case("localhost")
}

/// Parses an IPv4 address or wildcard filter mask (`StringToFilter` in `code/game/g_svcmds.c`).
///
/// Supports:
/// - Exact IPv4 addresses such as `"192.168.1.5"`
/// - Optional `:port` suffixes such as `"192.168.1.5:27960"`
/// - Explicit `*` wildcard octets such as `"192.168.1.*"` or `"10.*.*.*"`
/// - Trailing `0` wildcard octets when no `*` is present (e.g. `"192.168.1.0"`,
///   `"192.168.0.0"`, `"10.0.0.0"`), while preserving interior zeros such as `"10.0.1.5"`
/// - Partial subnets with fewer than four octets such as `"10.0"` or `"192.168"`
///
/// Returns `None` for `"localhost"`, empty strings, malformed octets, values above `255`,
/// or invalid port suffixes.
///
/// # Examples
///
/// ```
/// use ioq3_game::g_svcmds::parse_ip_filter;
///
/// let exact = parse_ip_filter("192.168.1.5:27960");
/// assert!(exact.is_some());
/// assert_eq!(parse_ip_filter("localhost"), None);
/// ```
#[must_use]
pub fn parse_ip_filter(text: &str) -> Option<IpFilter> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    let host = if let Some((host_part, port_part)) = trimmed.split_once(':') {
        if port_part.is_empty() || !port_part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        host_part
    } else {
        trimmed
    };

    if host.is_empty() || host.eq_ignore_ascii_case("localhost") {
        return None;
    }

    let mut compare = [0_u8; 4];
    let mut mask = [0_u8; 4];
    let mut count = 0_usize;
    let mut has_explicit_wildcard = false;

    for part in host.split('.') {
        if count >= 4 {
            return None;
        }
        if part == "*" {
            has_explicit_wildcard = true;
            compare[count] = 0;
            mask[count] = 0;
        } else {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let octet = part.parse::<u8>().ok()?;
            compare[count] = octet;
            mask[count] = 255;
        }
        count += 1;
    }

    if count == 0 {
        return None;
    }

    if !has_explicit_wildcard {
        for idx in (0..count).rev() {
            if compare[idx] == 0 {
                mask[idx] = 0;
            } else {
                break;
            }
        }
    }

    Some(IpFilter::from_octets(compare, mask))
}

/// Parses a packet source address string into a packed IPv4 `u32`, mirroring
/// the byte-parsing loop in `G_FilterPacket` (`code/game/g_svcmds.c`).
fn parse_packet_ip(from: &str) -> u32 {
    let bytes = from.trim().as_bytes();
    let mut octets = [0_u8; 4];
    let mut octet_idx = 0_usize;
    let mut cursor = 0_usize;

    while cursor < bytes.len() && octet_idx < 4 {
        let mut value = 0_u8;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            value = value.wrapping_mul(10).wrapping_add(bytes[cursor] - b'0');
            cursor += 1;
        }
        octets[octet_idx] = value;
        if cursor >= bytes.len() || bytes[cursor] == b':' {
            break;
        }
        octet_idx += 1;
        cursor += 1;
    }

    u32::from_le_bytes(octets)
}

/// Table of active IPv4 ban filters replacing the static `ipFilters` globals in
/// `code/game/g_svcmds.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IpFilterList {
    filters: Vec<IpFilter>,
}

impl IpFilterList {
    /// Creates an empty IP filter table.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            filters: Vec::new(),
        }
    }

    /// Returns the number of active filters stored in this table.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.filters.len()
    }

    /// Returns `true` when no IP filters are registered.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    /// Removes all entries from this filter table.
    pub fn clear(&mut self) {
        self.filters.clear();
    }

    /// Returns a slice of all active [`IpFilter`] entries in insertion order.
    #[must_use]
    pub fn filters(&self) -> &[IpFilter] {
        &self.filters
    }

    /// Parses and adds an IP address or subnet mask (`AddIP` in `code/game/g_svcmds.c`).
    ///
    /// # Errors
    ///
    /// - Returns [`IpFilterError::ListFull`] when the table already holds [`MAX_IPFILTERS`] entries.
    /// - Returns [`IpFilterError::InvalidAddress`] when `text` cannot be parsed by [`parse_ip_filter`].
    pub fn add_ip(&mut self, text: &str) -> Result<(), IpFilterError> {
        if self.filters.len() >= MAX_IPFILTERS {
            return Err(IpFilterError::ListFull);
        }
        let filter =
            parse_ip_filter(text).ok_or_else(|| IpFilterError::InvalidAddress(text.to_owned()))?;
        self.filters.push(filter);
        Ok(())
    }

    /// Removes the first filter matching `text` (`Svcmd_RemoveIP_f` in `code/game/g_svcmds.c`).
    ///
    /// Both `mask` and `compare` must match identically (removing a single host does not
    /// remove a broader subnet ban). Returns `true` if a matching filter was removed.
    pub fn remove_ip(&mut self, text: &str) -> bool {
        let Some(target) = parse_ip_filter(text) else {
            return false;
        };
        let Some(pos) = self
            .filters
            .iter()
            .position(|entry| entry.mask == target.mask && entry.compare == target.compare)
        else {
            return false;
        };
        self.filters.remove(pos);
        true
    }

    /// Loads whitespace-separated ban masks from a `g_banIPs` cvar value
    /// (`G_ProcessIPBans` in `code/game/g_svcmds.c`).
    ///
    /// Invalid tokens are skipped and loading stops if the table reaches [`MAX_IPFILTERS`].
    pub fn process_ip_bans(&mut self, cvar_value: &str) {
        for token in cvar_value.split_ascii_whitespace() {
            if matches!(self.add_ip(token), Err(IpFilterError::ListFull)) {
                break;
            }
        }
    }

    /// Serializes active filters into the `g_banIPs` cvar format (`UpdateIPBans` in
    /// `code/game/g_svcmds.c`).
    ///
    /// Each entry is formatted with `*` for wildcard octets and followed by a trailing space,
    /// stopping before the output would reach [`MAX_CVAR_VALUE_STRING`] bytes.
    #[must_use]
    pub fn format_ban_cvar(&self) -> String {
        let mut out = String::new();
        let mut entry = String::new();
        for filter in &self.filters {
            entry.clear();
            let _ = write!(entry, "{filter} ");
            if out.len().saturating_add(entry.len()) < MAX_CVAR_VALUE_STRING {
                out.push_str(&entry);
            } else {
                break;
            }
        }
        out
    }

    /// Evaluates whether a packet from `from` should be rejected (`G_FilterPacket` in
    /// `code/game/g_svcmds.c`).
    ///
    /// `"localhost"` always bypasses filtering and returns `false`. For remote addresses:
    /// - Under [`FilterBanMode::Enabled`] (`g_filterBan 1`), matching addresses are banned
    ///   (`true`) and non-matching addresses are allowed (`false`).
    /// - Under [`FilterBanMode::Disabled`] (`g_filterBan 0`), matching addresses bypass the
    ///   ban (`false`) and non-matching remote addresses are rejected (`true`).
    #[must_use]
    pub fn is_banned(&self, from: &str, filter_ban: FilterBanMode) -> bool {
        if is_localhost(from) {
            return false;
        }
        let addr = parse_packet_ip(from);
        let matched = self.filters.iter().any(|filter| filter.matches_addr(addr));
        match filter_ban {
            FilterBanMode::Enabled => matched,
            FilterBanMode::Disabled => !matched,
        }
    }

    /// Returns every active filter formatted as a human-readable IP pattern (`listip`).
    #[must_use]
    pub fn list_ips(&self) -> Vec<String> {
        self.filters
            .iter()
            .map(|filter| filter.format_pattern())
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Section 2: Server Console Command Parser & Dispatcher (`code/game/g_svcmds.c`)
// ---------------------------------------------------------------------------

/// Whether the server is running as a dedicated console (`g_dedicated`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DedicatedMode {
    /// Listen server (`g_dedicated == 0`): unknown console commands are not echoed as chat.
    #[default]
    Listen,
    /// Dedicated server (`g_dedicated != 0`): `say` and unknown lines broadcast as `server:`.
    Dedicated,
}

/// Parsed game-side server console command (`ConsoleCommand` in `code/game/g_svcmds.c`).
#[derive(Clone, Debug, PartialEq)]
pub enum GameSvCmd {
    /// `entitylist` — print all active entities (`Svcmd_EntityList_f`).
    EntityList,
    /// `forceteam <player> <team>` — force a player onto a team (`Svcmd_ForceTeam_f`).
    ForceTeam {
        /// Target client slot number or player name.
        player: String,
        /// Target team identifier (`red`, `blue`, `spectator`, `free`, etc.).
        team: String,
    },
    /// `game_memory` — print game pool memory usage (`Svcmd_GameMem_f`).
    GameMemory,
    /// `addbot <botname> [skill 1-5] [team] [msec delay] [altname]` (`Svcmd_AddBot_f`).
    AddBot {
        /// Bot character name (or `"random"`).
        name: String,
        /// Clamped bot skill in `1.0..=5.0` (defaults to `4.0`).
        skill: f32,
        /// Optional target team (`None` when omitted or empty).
        team: Option<String>,
        /// Spawn delay in milliseconds (defaults to `0`).
        delay_ms: i32,
        /// Optional alternate display name (`None` when omitted or empty).
        alt_name: Option<String>,
    },
    /// `botlist` — print available bots (`Svcmd_BotList_f`).
    BotList,
    /// `abort_podium` — stop the victory podium celebration (`Svcmd_AbortPodium_f`).
    AbortPodium,
    /// `addip <ip-mask>` — add an IP filter mask (`Svcmd_AddIP_f`).
    AddIp(String),
    /// `removeip <ip-mask>` — remove an IP filter mask (`Svcmd_RemoveIP_f`).
    RemoveIp(String),
    /// `listip` — display the active IP ban list.
    ListIp,
    /// `say <message>` — broadcast a server chat message (`ConcatArgs(1)`).
    Say(String),
    /// Unrecognized command (retains concatenated command text for dedicated-server echo).
    Unknown(String),
}

/// Tokenizes a Q3 console line into arguments, respecting double-quoted spans.
fn tokenize_console_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut token = String::new();
            for next in chars.by_ref() {
                if next == '"' {
                    break;
                }
                token.push(next);
            }
            tokens.push(token);
        } else {
            let mut token = String::new();
            while let Some(&next) = chars.peek() {
                if next.is_ascii_whitespace() {
                    break;
                }
                token.push(next);
                chars.next();
            }
            tokens.push(token);
        }
    }

    tokens
}

/// Parses a C `atoi`-style decimal integer prefix, returning `0` when no digits are present.
fn parse_c_atoi(text: &str) -> i32 {
    let bytes = text
        .trim_start_matches(|ch: char| ch.is_ascii_whitespace())
        .as_bytes();
    let mut idx = 0_usize;
    let mut negative = false;

    if let Some(&first) = bytes.first()
        && (first == b'-' || first == b'+')
    {
        negative = first == b'-';
        idx = 1;
    }

    let mut acc = 0_i32;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        let digit = i32::from(bytes[idx] - b'0');
        acc = acc.wrapping_mul(10).wrapping_add(digit);
        idx += 1;
    }

    if negative { acc.wrapping_neg() } else { acc }
}

/// Parses a C `atof`-style floating-point prefix, returning `0.0` on invalid input.
fn parse_c_atof(text: &str) -> f32 {
    let trimmed = text.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let bytes = trimmed.as_bytes();
    let mut idx = 0_usize;

    if let Some(&first) = bytes.first()
        && (first == b'-' || first == b'+')
    {
        idx = 1;
    }

    let mut has_digits = false;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        has_digits = true;
        idx += 1;
    }
    if idx < bytes.len() && bytes[idx] == b'.' {
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            has_digits = true;
            idx += 1;
        }
    }

    if !has_digits {
        return 0.0;
    }

    if idx < bytes.len() && (bytes[idx] == b'e' || bytes[idx] == b'E') {
        let exp_start = idx;
        idx += 1;
        if idx < bytes.len() && (bytes[idx] == b'+' || bytes[idx] == b'-') {
            idx += 1;
        }
        let mut exp_digits = false;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            exp_digits = true;
            idx += 1;
        }
        if !exp_digits {
            idx = exp_start;
        }
    }

    trimmed[..idx].parse::<f32>().unwrap_or(0.0)
}

/// Parses a server console command line into a typed [`GameSvCmd`], matching
/// `ConsoleCommand` in `code/game/g_svcmds.c` and argument defaults in `Svcmd_*`.
///
/// Command names are matched ASCII case-insensitively. Double-quoted arguments are
/// preserved as single tokens so names containing spaces work with `forceteam` and `addbot`.
///
/// # Examples
///
/// ```
/// use ioq3_game::g_svcmds::{GameSvCmd, parse_game_svcmd};
///
/// assert_eq!(
///     parse_game_svcmd("addbot sarge 4 red 500"),
///     GameSvCmd::AddBot {
///         name: "sarge".to_owned(),
///         skill: 4.0,
///         team: Some("red".to_owned()),
///         delay_ms: 500,
///         alt_name: None,
///     }
/// );
/// ```
#[must_use]
pub fn parse_game_svcmd(line: &str) -> GameSvCmd {
    let tokens = tokenize_console_line(line);
    let Some(cmd) = tokens.first() else {
        return GameSvCmd::Unknown(String::new());
    };

    if cmd.eq_ignore_ascii_case("entitylist") {
        GameSvCmd::EntityList
    } else if cmd.eq_ignore_ascii_case("forceteam") {
        GameSvCmd::ForceTeam {
            player: tokens.get(1).cloned().unwrap_or_default(),
            team: tokens.get(2).cloned().unwrap_or_default(),
        }
    } else if cmd.eq_ignore_ascii_case("game_memory") {
        GameSvCmd::GameMemory
    } else if cmd.eq_ignore_ascii_case("addbot") {
        let name = tokens.get(1).cloned().unwrap_or_default();
        let skill = match tokens.get(2).map(String::as_str) {
            None | Some("") => DEFAULT_BOT_SKILL,
            Some(raw) => com_clamp(MIN_BOT_SKILL, MAX_BOT_SKILL, parse_c_atof(raw)),
        };
        let team = tokens.get(3).filter(|val| !val.is_empty()).cloned();
        let delay_ms = match tokens.get(4).map(String::as_str) {
            None | Some("") => 0,
            Some(raw) => parse_c_atoi(raw),
        };
        let alt_name = tokens.get(5).filter(|val| !val.is_empty()).cloned();
        GameSvCmd::AddBot {
            name,
            skill,
            team,
            delay_ms,
            alt_name,
        }
    } else if cmd.eq_ignore_ascii_case("botlist") {
        GameSvCmd::BotList
    } else if cmd.eq_ignore_ascii_case("abort_podium") {
        GameSvCmd::AbortPodium
    } else if cmd.eq_ignore_ascii_case("addip") {
        GameSvCmd::AddIp(tokens.get(1).cloned().unwrap_or_default())
    } else if cmd.eq_ignore_ascii_case("removeip") {
        GameSvCmd::RemoveIp(tokens.get(1).cloned().unwrap_or_default())
    } else if cmd.eq_ignore_ascii_case("listip") {
        GameSvCmd::ListIp
    } else if cmd.eq_ignore_ascii_case("say") {
        let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
        GameSvCmd::Say(concat_args(&refs, 1))
    } else {
        let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
        GameSvCmd::Unknown(concat_args(&refs, 0))
    }
}

/// Formats the dedicated-server `print "server: ...\n"` broadcast command for `say`
/// and unrecognized commands (`ConsoleCommand` in `code/game/g_svcmds.c`).
///
/// Returns `None` in [`DedicatedMode::Listen`] or for non-chat commands.
#[must_use]
pub fn format_dedicated_say(cmd: &GameSvCmd, mode: DedicatedMode) -> Option<String> {
    if mode != DedicatedMode::Dedicated {
        return None;
    }
    match cmd {
        GameSvCmd::Say(msg) | GameSvCmd::Unknown(msg) => Some(format!("print \"server: {msg}\n\"")),
        _ => None,
    }
}

/// Formats a single entity line matching `Svcmd_EntityList_f` in `code/game/g_svcmds.c`.
///
/// Uses the exact C column layout: right-aligned 3-character entity number, colon,
/// 20-character `ET_*` type column (or `%3i` followed by 17 spaces for unknown types),
/// classname, and trailing newline (`"  0:ET_GENERAL          worldspawn\n"`).
///
/// # Examples
///
/// ```
/// use ioq3_game::bg_public::ET_GENERAL;
/// use ioq3_game::g_svcmds::format_entity_list_line;
///
/// assert_eq!(
///     format_entity_list_line(0, ET_GENERAL, "worldspawn"),
///     "  0:ET_GENERAL          worldspawn\n"
/// );
/// ```
#[must_use]
pub fn format_entity_list_line(entity_num: usize, entity_type: i32, classname: &str) -> String {
    let type_label = match entity_type {
        ET_GENERAL => Some("ET_GENERAL          "),
        ET_PLAYER => Some("ET_PLAYER           "),
        ET_ITEM => Some("ET_ITEM             "),
        ET_MISSILE => Some("ET_MISSILE          "),
        ET_MOVER => Some("ET_MOVER            "),
        ET_BEAM => Some("ET_BEAM             "),
        ET_PORTAL => Some("ET_PORTAL           "),
        ET_SPEAKER => Some("ET_SPEAKER          "),
        ET_PUSH_TRIGGER => Some("ET_PUSH_TRIGGER     "),
        ET_TELEPORT_TRIGGER => Some("ET_TELEPORT_TRIGGER "),
        ET_INVISIBLE => Some("ET_INVISIBLE        "),
        ET_GRAPPLE => Some("ET_GRAPPLE          "),
        _ => None,
    };

    if let Some(label) = type_label {
        format!("{entity_num:3}:{label}{classname}\n")
    } else {
        format!("{entity_num:3}:{entity_type:3}                 {classname}\n")
    }
}

/// Formats all active (`inuse`) entities in `entities` using [`format_entity_list_line`],
/// matching `Svcmd_EntityList_f` in `code/game/g_svcmds.c`.
#[must_use]
pub fn format_entity_list(entities: &[GEntity]) -> String {
    let mut out = String::new();
    for (idx, ent) in entities.iter().enumerate() {
        if !ent.inuse {
            continue;
        }
        out.push_str(&format_entity_list_line(idx, ent.s.e_type, &ent.classname));
    }
    out
}

/// Resolves a client slot index from a numeric slot string or case-insensitive netname
/// (`ClientForString` in `code/game/g_svcmds.c`).
///
/// Each element in `clients` is `Some(netname)` for a connected/connecting client slot
/// or `None` for a disconnected slot. When `query` begins with an ASCII digit, it is
/// treated exclusively as a slot index; otherwise it performs a case-insensitive name search.
#[must_use]
pub fn client_for_string(clients: &[Option<&str>], query: &str) -> Option<usize> {
    if query.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        let idnum = parse_c_atoi(query);
        let slot = usize::try_from(idnum).ok()?;
        return clients.get(slot)?.map(|_| slot);
    }

    clients
        .iter()
        .enumerate()
        .find_map(|(idx, slot)| (*slot)?.eq_ignore_ascii_case(query).then_some(idx))
}

// ---------------------------------------------------------------------------
// Section 3: Post-Match Arena Results & Podium Logic (`code/game/g_arenas.c`)
// ---------------------------------------------------------------------------

/// Victory podium finishing place (`SpawnModelsOnVictoryPads` in `code/game/g_arenas.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PodiumPlace {
    /// First place (center top pad, [`OFFSET_FIRST`]).
    First,
    /// Second place (right mid pad, [`OFFSET_SECOND`]).
    Second,
    /// Third place (left low pad, [`OFFSET_THIRD`]).
    Third,
}

impl PodiumPlace {
    /// Returns the local `[forward, right, up]` podium pad offset for this finishing place.
    #[must_use]
    pub const fn offset(self) -> [f32; 3] {
        match self {
            Self::First => OFFSET_FIRST,
            Self::Second => OFFSET_SECOND,
            Self::Third => OFFSET_THIRD,
        }
    }

    /// Returns the zero-based rank index (`0` for first, `1` for second, `2` for third).
    #[must_use]
    pub const fn rank_index(self) -> usize {
        match self {
            Self::First => 0,
            Self::Second => 1,
            Self::Third => 2,
        }
    }
}

/// Per-player match statistics used to build post-match tournament summaries
/// (`UpdateTournamentInfo` in `code/game/g_arenas.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArenaPlayerResult {
    /// Client slot index (`0..MAX_CLIENTS`).
    pub client_num: usize,
    /// Player display name (`netname`).
    pub name: String,
    /// Final match score (`PERS_SCORE`).
    pub score: i32,
    /// Hit accuracy percentage `0..=100` (`accuracy_hits * 100 / accuracy_shots`).
    pub accuracy: i32,
    /// Impressive awards earned (`PERS_IMPRESSIVE_COUNT`).
    pub impressive: i32,
    /// Excellent awards earned (`PERS_EXCELLENT_COUNT`).
    pub excellent: i32,
    /// Gauntlet humiliation kills (`PERS_GAUNTLET_FRAG_COUNT`).
    pub gauntlet: i32,
    /// Whether the player achieved a perfect victory (1st place with zero deaths).
    pub perfect: bool,
    /// Whether this client is a bot (`SVF_BOT`).
    pub is_bot: bool,
    /// Team identifier (`TEAM_FREE`, `TEAM_RED`, `TEAM_BLUE`, `TEAM_SPECTATOR`).
    pub team: i32,
}

/// World-space position and orientation for one player model on the victory podium
/// (`SpawnModelOnVictoryPad` in `code/game/g_arenas.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PodiumPlacement {
    /// Podium pad rank (first, second, or third).
    pub place: PodiumPlace,
    /// World-space model origin (`G_SetOrigin` target).
    pub origin: [f32; 3],
    /// Model orientation angles `[pitch, yaw, roll]` facing the intermission camera.
    pub angles: [f32; 3],
    /// Client slot number standing on this pad.
    pub client_num: usize,
}

/// Computes the victory podium base origin and facing yaw from the intermission viewpoint
/// (`SpawnPodium` in `code/game/g_arenas.c`).
#[must_use]
pub fn compute_podium_origin(
    intermission_origin: [f32; 3],
    intermission_angles: [f32; 3],
    podium_dist: f32,
    podium_drop: f32,
) -> ([f32; 3], f32) {
    let (cam_forward, _, _) = angle_vectors(&intermission_angles);
    let mut origin = vector_ma(&intermission_origin, podium_dist, &cam_forward);
    origin[2] -= podium_drop;

    let to_camera = vector_subtract(&intermission_origin, &origin);
    let yaw = vectoangles(&to_camera)[1];
    (origin, yaw)
}

/// Computes 3D podium placements for up to three winners with explicit `podium_dist` and
/// `podium_drop` cvar values (`SpawnPodium` + `SpawnModelOnVictoryPad` in `code/game/g_arenas.c`).
#[must_use]
pub fn compute_podium_placements_with_params(
    intermission_origin: [f32; 3],
    intermission_angles: [f32; 3],
    podium_dist: f32,
    podium_drop: f32,
    top_three: &[usize],
) -> Vec<PodiumPlacement> {
    if top_three.is_empty() {
        return Vec::new();
    }

    let (podium_origin, _) = compute_podium_origin(
        intermission_origin,
        intermission_angles,
        podium_dist,
        podium_drop,
    );

    let to_camera = vector_subtract(&intermission_origin, &podium_origin);
    let mut facing_angles = vectoangles(&to_camera);
    facing_angles[0] = 0.0;
    facing_angles[2] = 0.0;

    let (forward, right, up) = angle_vectors(&facing_angles);
    let places = [PodiumPlace::First, PodiumPlace::Second, PodiumPlace::Third];

    places
        .into_iter()
        .zip(top_three.iter().copied())
        .map(|(place, client_num)| {
            let offset = place.offset();
            let pos = vector_ma(&podium_origin, offset[0], &forward);
            let pos = vector_ma(&pos, offset[1], &right);
            let pos = vector_ma(&pos, offset[2], &up);
            PodiumPlacement {
                place,
                origin: pos,
                angles: facing_angles,
                client_num,
            }
        })
        .collect()
}

/// Computes 3D victory podium placements for up to three winners using the default
/// [`PODIUM_DIST`] and [`PODIUM_DROP`] constants (`SpawnPodium` / `SpawnModelOnVictoryPad`
/// in `code/game/g_arenas.c`).
///
/// Winners are placed in order onto [`PodiumPlace::First`], [`PodiumPlace::Second`], and
/// [`PodiumPlace::Third`], oriented horizontally (`pitch = 0`, `roll = 0`) with their yaw
/// pointing directly toward `intermission_origin`.
#[must_use]
pub fn compute_podium_placements(
    intermission_origin: [f32; 3],
    intermission_angles: [f32; 3],
    top_three: &[usize],
) -> Vec<PodiumPlacement> {
    compute_podium_placements_with_params(
        intermission_origin,
        intermission_angles,
        PODIUM_DIST,
        PODIUM_DROP,
        top_three,
    )
}

/// Formats the `postgame` console command string emitted by `UpdateTournamentInfo`
/// in `code/game/g_arenas.c`.
///
/// Locates the first non-bot player in `results`, sorts all non-spectator participants
/// by descending score (assigning [`RANK_TIED_FLAG`] on score ties as in `CalculateRanks`),
/// and emits:
/// `postgame <num_non_spec> <player_client_num> <accuracy> <impressive> <excellent> <gauntlet> <score> <perfect> [<client_num> <rank> <score>]...`
///
/// If the human player finished as a spectator (`TEAM_SPECTATOR`), all six award/score
/// fields in the header are zeroed. When `perfect_winner` is `Some(client_num)`, it
/// determines whether the `perfect` flag is `1`; when `None`, the human player's
/// [`ArenaPlayerResult::perfect`] field is used. `match_time_sec` is accepted for
/// single-player/tournament telemetry compatibility while keeping the base Q3A `postgame`
/// wire format exact (capped under [`MAX_STRING_CHARS`]).
///
/// Returns an empty string when `results` contains no human player.
#[must_use]
pub fn update_tournament_info_string(
    results: &[ArenaPlayerResult],
    match_time_sec: i32,
    perfect_winner: Option<usize>,
) -> String {
    let _ = match_time_sec;

    let Some(player) = results.iter().find(|entry| !entry.is_bot) else {
        return String::new();
    };

    let mut non_spectators: Vec<&ArenaPlayerResult> = results
        .iter()
        .filter(|entry| entry.team != TEAM_SPECTATOR)
        .collect();
    non_spectators.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.client_num.cmp(&b.client_num))
    });

    let mut ranks = vec![0_i32; non_spectators.len()];
    let mut current_rank = 0_i32;
    let mut prev_score = 0_i32;

    for (idx, entry) in non_spectators.iter().enumerate() {
        let idx_i32 = i32::try_from(idx).unwrap_or(i32::MAX);
        if idx == 0 || entry.score != prev_score {
            current_rank = idx_i32;
            ranks[idx] = current_rank;
        } else {
            ranks[idx - 1] = current_rank | RANK_TIED_FLAG;
            ranks[idx] = current_rank | RANK_TIED_FLAG;
        }
        prev_score = entry.score;
    }

    let num_non_spec = non_spectators.len();
    let mut msg = if player.team == TEAM_SPECTATOR {
        format!("postgame {num_non_spec} {} 0 0 0 0 0 0", player.client_num)
    } else {
        let is_perfect = match perfect_winner {
            Some(winner) => winner == player.client_num,
            None => player.perfect,
        };
        let perfect_flag = i32::from(is_perfect);
        format!(
            "postgame {num_non_spec} {} {} {} {} {} {} {perfect_flag}",
            player.client_num,
            player.accuracy,
            player.impressive,
            player.excellent,
            player.gauntlet,
            player.score,
        )
    };

    let mut buf = String::new();
    for (entry, rank) in non_spectators.iter().zip(ranks.iter().copied()) {
        buf.clear();
        let _ = write!(buf, " {} {rank} {}", entry.client_num, entry.score);
        if msg.len().saturating_add(buf.len()) >= MAX_STRING_CHARS {
            break;
        }
        msg.push_str(&buf);
    }

    msg
}

/// Returns the `g_spScores<skill>` cvar name for a valid single-player skill `1..=5`,
/// or `None` when `skill` is out of range (`UI_SetBestScore` in `code/q3_ui/ui_gameinfo.c`).
#[must_use]
pub fn sp_scores_cvar_name(skill: i32) -> Option<String> {
    if (MIN_SP_SKILL..=MAX_SP_SKILL).contains(&skill) {
        Some(format!("g_spScores{skill}"))
    } else {
        None
    }
}

/// Updates a `g_spScores*` info string with a new single-player arena finishing rank
/// (`UI_SetBestScore` in `code/q3_ui/ui_gameinfo.c`).
///
/// Ranks outside `1..=8` are ignored. Existing records are only overwritten when the new
/// `rank` is strictly better (numerically smaller) than the stored rank.
#[must_use]
pub fn update_single_player_progress(
    existing_scores: &str,
    arena_level: usize,
    rank: i32,
) -> String {
    if !(MIN_SP_RANK..=MAX_SP_RANK).contains(&rank) {
        return existing_scores.to_owned();
    }

    let key = format!("l{arena_level}");
    if let Ok(old_bytes) = info_value_for_key(existing_scores.as_bytes(), key.as_bytes())
        && let Ok(old_text) = std::str::from_utf8(&old_bytes)
    {
        let old_rank = parse_c_atoi(old_text);
        if old_rank > 0 && old_rank <= rank {
            return existing_scores.to_owned();
        }
    }

    let mut buf = existing_scores.as_bytes().to_vec();
    let value = rank.to_string();
    if info_set_value_for_key(&mut buf, key.as_bytes(), value.as_bytes()).is_err() {
        return existing_scores.to_owned();
    }

    String::from_utf8(buf).unwrap_or_else(|_| existing_scores.to_owned())
}

/// Reports whether every arena in zero-based single-player `tier` has a first-place (`1`)
/// finish in the `g_spScores*` info string (`UI_TierCompleted` in `code/q3_ui/ui_gameinfo.c`).
#[must_use]
pub fn is_tier_completed(scores: &str, tier: usize) -> bool {
    let arenas_per_tier = usize::try_from(ARENAS_PER_TIER).unwrap_or(4);
    let Some(base_level) = tier.checked_mul(arenas_per_tier) else {
        return false;
    };

    for offset in 0..arenas_per_tier {
        let level = base_level + offset;
        let key = format!("l{level}");
        let Ok(value_bytes) = info_value_for_key(scores.as_bytes(), key.as_bytes()) else {
            return false;
        };
        let Ok(value_text) = std::str::from_utf8(&value_bytes) else {
            return false;
        };
        if parse_c_atoi(value_text) != 1 {
            return false;
        }
    }

    true
}
