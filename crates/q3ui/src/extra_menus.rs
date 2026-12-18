//! Native Q3UI player settings, network, specify server, server info, team orders,
//! cinematics, and config menus.
//!
//! Ports the menu state models, input sanitization, and console command emitters of:
//! - `code/q3_ui/ui_playersettings.c` ([`PlayerSettingsMenuState`])
//! - `code/q3_ui/ui_network.c` ([`NetworkMenuState`], [`NetworkRatePreset`])
//! - `code/q3_ui/ui_specifyserver.c` ([`SpecifyServerMenuState`])
//! - `code/q3_ui/ui_serverinfo.c` ([`ServerInfoMenuState`], [`ServerInfoRow`])
//! - `code/q3_ui/ui_teamorders.c` ([`TeamOrdersMenuState`], [`TeamOrderKind`])
//! - `code/q3_ui/ui_loadconfig.c` & `ui_saveconfig.c` ([`ConfigFileMenuState`], [`ConfigError`])
//! - `code/q3_ui/ui_cinematics.c` ([`CinematicsMenuState`], [`CinematicId`])

use std::collections::BTreeMap;
use std::fmt;

use ioq3_qcommon::q_shared::{info_next_pair, info_value_for_key, q_clean_str};

// =============================================================================
// Shared navigation & helper types
// =============================================================================

/// Direction for stepping a spin control or menu selection list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepDirection {
    /// Move to the previous item (wrapping to the end at index `0`).
    Previous,
    /// Move to the next item (wrapping to index `0` at the end).
    Next,
}

/// Strips control characters and double quotes so a value cannot break out of
/// a double-quoted Quake III console command argument.
fn sanitize_quoted(input: &str) -> String {
    input
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '"')
        .collect()
}

/// Removes Quake III `^N` color escape sequences and non-printable bytes via
/// [`q_clean_str`], matching `Q_CleanStr` in `code/qcommon/q_shared.c`.
fn clean_quake_str(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut buf = Vec::with_capacity(bytes.len().saturating_add(1));
    buf.extend_from_slice(bytes);
    buf.push(0);
    let len = q_clean_str(&mut buf);
    buf.truncate(len);
    String::from_utf8_lossy(&buf).into_owned()
}

// =============================================================================
// 1. Player Settings (`code/q3_ui/ui_playersettings.c`)
// =============================================================================

/// Maximum player name length in `ui_playersettings.c` (`MAX_NAMELENGTH`).
pub const MAX_NAMELENGTH: usize = 20;

/// Minimum allowed handicap value (`Com_Clamp(5, 100, ...)` in `ui_playersettings.c`).
pub const MIN_HANDICAP: u8 = 5;

/// Maximum allowed handicap value (`100`, displayed as `"None"`).
pub const MAX_HANDICAP: u8 = 100;

/// Step increment between adjacent handicap options in `handicap_items`.
pub const HANDICAP_STEP: u8 = 5;

/// Default player name cvar value (`cl_main.c`).
pub const DEFAULT_PLAYER_NAME: &str = "UnnamedPlayer";

/// Default handicap cvar value (`100` = no handicap).
pub const DEFAULT_HANDICAP: u8 = MAX_HANDICAP;

/// Default `color1` railgun/effects cvar value (`4` = red, UI slot `0`).
pub const DEFAULT_EFFECTS_COLOR: u8 = 4;

/// Number of selectable handicap steps (`100` down to `5` in steps of `5`).
pub const NUM_HANDICAP_STEPS: usize = 20;

/// Number of selectable effects colors in `ui_playersettings.c`.
pub const NUM_EFFECTS_COLORS: usize = 7;

/// Maps 0-based `color1 - 1` game code to UI color bar index (`gamecodetoui[]`).
pub const GAME_CODE_TO_UI: [usize; NUM_EFFECTS_COLORS] = [4, 2, 3, 0, 5, 1, 6];

/// Maps UI color bar index `0..7` to 1-based `color1` game code (`uitogamecode[]`).
pub const UI_TO_GAME_CODE: [u8; NUM_EFFECTS_COLORS] = [4, 6, 2, 3, 1, 5, 7];

/// Display labels for the 20 handicap spin control positions (`handicap_items[]`).
pub const HANDICAP_LABELS: [&str; NUM_HANDICAP_STEPS] = [
    "None", "95", "90", "85", "80", "75", "70", "65", "60", "55", "50", "45", "40", "35", "30",
    "25", "20", "15", "10", "5",
];

/// Normalizes a raw `handicap` cvar integer to `5..=100` snapped down to a multiple of `5`.
///
/// Mirrors `PlayerSettings_SetMenuItems` (`h = Com_Clamp(5, 100, raw); curvalue = 20 - h / 5`)
/// followed by `PlayerSettings_SaveChanges` (`100 - curvalue * 5`).
fn normalize_handicap(raw: i32) -> u8 {
    let clamped = raw.clamp(i32::from(MIN_HANDICAP), i32::from(MAX_HANDICAP));
    let snapped = (clamped / i32::from(HANDICAP_STEP)) * i32::from(HANDICAP_STEP);
    u8::try_from(snapped).unwrap_or(MAX_HANDICAP)
}

/// Normalizes a raw `color1` cvar integer to `1..=7` matching `PlayerSettings_SetMenuItems`.
///
/// Valid game codes `1..=7` round-trip through [`GAME_CODE_TO_UI`] and [`UI_TO_GAME_CODE`];
/// out-of-range values fall back to `7` (white, UI index `6`) just like `if (c < 0 || c > 6) c = 6`.
fn normalize_effects_color(raw: i32) -> u8 {
    let index = raw.saturating_sub(1);
    let game_idx = usize::try_from(index)
        .ok()
        .filter(|&i| i < NUM_EFFECTS_COLORS)
        .unwrap_or(NUM_EFFECTS_COLORS - 1);
    let ui_idx = GAME_CODE_TO_UI[game_idx];
    UI_TO_GAME_CODE[ui_idx]
}

/// Clamps a player name to at most [`MAX_NAMELENGTH`] non-control Unicode scalar values.
fn clamp_player_name(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_NAMELENGTH)
        .collect()
}

/// State model for the Quake III Arena Player Settings screen (`code/q3_ui/ui_playersettings.c`).
///
/// Enforces all vanilla invariants:
/// - `name` is clamped to at most [`MAX_NAMELENGTH`] (`20`) characters.
/// - `handicap` lies in `5..=100` in increments of `5`.
/// - `effects_color` lies in `1..=7`, mapping to UI slots via [`GAME_CODE_TO_UI`] and
///   [`UI_TO_GAME_CODE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerSettingsMenuState {
    name: String,
    handicap: u8,
    effects_color: u8,
}

impl Default for PlayerSettingsMenuState {
    fn default() -> Self {
        Self {
            name: DEFAULT_PLAYER_NAME.to_string(),
            handicap: DEFAULT_HANDICAP,
            effects_color: DEFAULT_EFFECTS_COLOR,
        }
    }
}

impl PlayerSettingsMenuState {
    /// Constructs a player settings state initialized from cvar values
    /// (`PlayerSettings_SetMenuItems`).
    #[must_use]
    pub fn from_cvars(name: &str, handicap: i32, color1: i32) -> Self {
        Self {
            name: clamp_player_name(name),
            handicap: normalize_handicap(handicap),
            effects_color: normalize_effects_color(color1),
        }
    }

    /// Returns the clamped player name (at most [`MAX_NAMELENGTH`] characters).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the player name stripped of Quake III `^N` color codes (`Q_CleanStr`).
    pub fn clean_name(&self) -> String {
        clean_quake_str(&self.name)
    }

    /// Updates the player name, stripping control characters and clamping to [`MAX_NAMELENGTH`].
    pub fn set_name(&mut self, name: &str) {
        self.name = clamp_player_name(name);
    }

    /// Returns the current handicap in `5..=100` (a multiple of `5`).
    pub const fn handicap(&self) -> u8 {
        self.handicap
    }

    /// Returns the `0..20` spin control index (`0` = `100` / `"None"`, `19` = `5`).
    pub fn handicap_index(&self) -> usize {
        usize::from(MAX_HANDICAP.saturating_sub(self.handicap) / HANDICAP_STEP)
    }

    /// Returns the menu display label for the current handicap (`"None"` or `"95"`..`"5"`).
    pub fn handicap_label(&self) -> &'static str {
        HANDICAP_LABELS
            .get(self.handicap_index())
            .copied()
            .unwrap_or("None")
    }

    /// Sets the handicap, clamping to `5..=100` and snapping down to a multiple of `5`.
    pub fn set_handicap(&mut self, value: i32) {
        self.handicap = normalize_handicap(value);
    }

    /// Steps the handicap spin control in `direction` with wrap-around.
    ///
    /// [`StepDirection::Next`] advances down `handicap_items` (`100 -> 95 -> ... -> 5 -> 100`);
    /// [`StepDirection::Previous`] moves in the opposite direction.
    pub fn step_handicap(&mut self, direction: StepDirection) {
        let idx = self.handicap_index();
        let next_idx = match direction {
            StepDirection::Next => (idx + 1) % NUM_HANDICAP_STEPS,
            StepDirection::Previous => (idx + NUM_HANDICAP_STEPS - 1) % NUM_HANDICAP_STEPS,
        };
        let offset = u8::try_from(next_idx)
            .unwrap_or(0)
            .saturating_mul(HANDICAP_STEP);
        self.handicap = MAX_HANDICAP.saturating_sub(offset);
    }

    /// Returns the `color1` cvar game code (`1..=7`).
    pub const fn effects_color(&self) -> u8 {
        self.effects_color
    }

    /// Returns the `0..7` UI color-bar position corresponding to [`Self::effects_color`].
    pub fn effects_ui_index(&self) -> usize {
        let game_idx = usize::from(self.effects_color.saturating_sub(1));
        GAME_CODE_TO_UI
            .get(game_idx)
            .copied()
            .unwrap_or(NUM_EFFECTS_COLORS - 1)
    }

    /// Sets the effects color from a raw `color1` game code (`1..=7`, out-of-range -> `7`).
    pub fn set_effects_color(&mut self, color1: i32) {
        self.effects_color = normalize_effects_color(color1);
    }

    /// Sets the effects color from a `0..7` UI color-bar index via [`UI_TO_GAME_CODE`].
    pub fn set_effects_ui_index(&mut self, ui_index: usize) {
        let clamped = ui_index.min(NUM_EFFECTS_COLORS - 1);
        self.effects_color = UI_TO_GAME_CODE[clamped];
    }

    /// Steps the effects color bar left or right with wrap-around across all 7 slots.
    pub fn step_effects(&mut self, direction: StepDirection) {
        let ui_idx = self.effects_ui_index();
        let next_idx = match direction {
            StepDirection::Next => (ui_idx + 1) % NUM_EFFECTS_COLORS,
            StepDirection::Previous => (ui_idx + NUM_EFFECTS_COLORS - 1) % NUM_EFFECTS_COLORS,
        };
        self.effects_color = UI_TO_GAME_CODE[next_idx];
    }

    /// Emits the Quake III console commands saving player settings (`PlayerSettings_SaveChanges`).
    ///
    /// Returns `[set name "...", set handicap N, set color1 N]`.
    pub fn apply_commands(&self) -> Vec<String> {
        vec![
            format!("set name \"{}\"", sanitize_quoted(&self.name)),
            format!("set handicap {}", self.handicap),
            format!("set color1 {}", self.effects_color),
        ]
    }
}

// =============================================================================
// 2. Network Setup (`code/q3_ui/ui_network.c`)
// =============================================================================

/// Connection bandwidth preset in `code/q3_ui/ui_network.c` (`rate_items[]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NetworkRatePreset {
    /// `<= 28.8K` modem (`rate 2500`).
    Modem28k,
    /// `33.6K` modem (`rate 3000`).
    Modem33k,
    /// `56K` modem (`rate 4000`).
    Modem56k,
    /// `ISDN` line (`rate 5000`).
    Isdn,
    /// `LAN/Cable/xDSL` broadband (`rate 25000`, ioq3 default).
    #[default]
    LanCable,
}

impl NetworkRatePreset {
    /// All presets in `ui_network.c` spin-control order (`0..=4`).
    pub const ALL: [Self; 5] = [
        Self::Modem28k,
        Self::Modem33k,
        Self::Modem56k,
        Self::Isdn,
        Self::LanCable,
    ];

    /// Maps a `rate` cvar integer to its [`NetworkRatePreset`] bucket
    /// (`UI_NetworkOptionsMenu_Init`).
    #[must_use]
    pub const fn from_rate_cvar(rate: i32) -> Self {
        if rate <= 2500 {
            Self::Modem28k
        } else if rate <= 3000 {
            Self::Modem33k
        } else if rate <= 4000 {
            Self::Modem56k
        } else if rate <= 5000 {
            Self::Isdn
        } else {
            Self::LanCable
        }
    }

    /// Returns the Quake III `rate` cvar byte-per-second value for this preset.
    pub const fn rate_bytes_per_sec(self) -> u32 {
        match self {
            Self::Modem28k => 2500,
            Self::Modem33k => 3000,
            Self::Modem56k => 4000,
            Self::Isdn => 5000,
            Self::LanCable => 25_000,
        }
    }

    /// Returns the display label from `rate_items[]` in `ui_network.c`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Modem28k => "<= 28.8K",
            Self::Modem33k => "33.6K",
            Self::Modem56k => "56K",
            Self::Isdn => "ISDN",
            Self::LanCable => "LAN/Cable/xDSL",
        }
    }

    /// Returns the zero-based `rate.curvalue` index in `ui_network.c`.
    pub const fn menu_index(self) -> usize {
        match self {
            Self::Modem28k => 0,
            Self::Modem33k => 1,
            Self::Modem56k => 2,
            Self::Isdn => 3,
            Self::LanCable => 4,
        }
    }

    /// Returns the adjacent preset in `direction` with wrap-around.
    #[must_use]
    pub const fn step(self, direction: StepDirection) -> Self {
        let len = Self::ALL.len();
        let idx = self.menu_index();
        let next = match direction {
            StepDirection::Next => (idx + 1) % len,
            StepDirection::Previous => (idx + len - 1) % len,
        };
        Self::ALL[next]
    }

    /// Emits `set rate N` for this preset.
    pub fn to_cvar_command(self) -> String {
        format!("set rate {}", self.rate_bytes_per_sec())
    }
}

/// State model for the Quake III Arena Network Options screen (`code/q3_ui/ui_network.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NetworkMenuState {
    preset: NetworkRatePreset,
}

impl NetworkMenuState {
    /// Creates a network menu state with the given [`NetworkRatePreset`].
    #[must_use]
    pub const fn new(preset: NetworkRatePreset) -> Self {
        Self { preset }
    }

    /// Initializes the menu from the current `rate` cvar (`UI_NetworkOptionsMenu_Init`).
    #[must_use]
    pub const fn from_rate_cvar(rate: i32) -> Self {
        Self {
            preset: NetworkRatePreset::from_rate_cvar(rate),
        }
    }

    /// Returns the currently selected bandwidth preset.
    pub const fn preset(&self) -> NetworkRatePreset {
        self.preset
    }

    /// Sets the active bandwidth preset.
    pub const fn set_preset(&mut self, preset: NetworkRatePreset) {
        self.preset = preset;
    }

    /// Steps the data rate spin control in `direction` with wrap-around.
    pub const fn step_rate(&mut self, direction: StepDirection) {
        self.preset = self.preset.step(direction);
    }

    /// Emits `set rate N` matching `UI_NetworkOptionsMenu_Event`.
    pub fn to_cvar_command(&self) -> String {
        self.preset.to_cvar_command()
    }
}

// =============================================================================
// 3. Specify Server (`code/q3_ui/ui_specifyserver.c`)
// =============================================================================

/// Default Quake III Arena server UDP port (`27960` in `SpecifyServer_MenuInit`).
pub const DEFAULT_SERVER_PORT: u16 = 27_960;

/// Maximum address field length (`domain.field.maxchars = 80` in `ui_specifyserver.c`).
pub const MAX_SPECIFY_ADDRESS_LEN: usize = 80;

/// State model for the Specify Server direct-connect screen (`code/q3_ui/ui_specifyserver.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecifyServerMenuState {
    /// Hostname or IP address entered by the player.
    pub address: String,
    /// Target UDP port (defaults to [`DEFAULT_SERVER_PORT`], `27960`).
    pub port: u16,
}

impl Default for SpecifyServerMenuState {
    fn default() -> Self {
        Self {
            address: String::new(),
            port: DEFAULT_SERVER_PORT,
        }
    }
}

impl SpecifyServerMenuState {
    /// Creates a specify-server state with `address` and `port`.
    #[must_use]
    pub fn new(address: impl Into<String>, port: u16) -> Self {
        Self {
            address: address.into(),
            port,
        }
    }

    /// Creates a specify-server state with `address` and [`DEFAULT_SERVER_PORT`].
    #[must_use]
    pub fn with_default_port(address: impl Into<String>) -> Self {
        Self::new(address, DEFAULT_SERVER_PORT)
    }

    /// Updates `address`, trimming outer whitespace and clamping to [`MAX_SPECIFY_ADDRESS_LEN`].
    pub fn set_address(&mut self, address: &str) {
        self.address = address
            .trim()
            .chars()
            .take(MAX_SPECIFY_ADDRESS_LEN)
            .collect();
    }

    /// Parses a port text field into `self.port`, reverting to [`DEFAULT_SERVER_PORT`] if empty.
    ///
    /// Returns `true` if `raw` was empty or parsed into a valid `u16` port, `false` otherwise.
    pub fn set_port_from_str(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.port = DEFAULT_SERVER_PORT;
            return true;
        }
        if let Ok(parsed) = trimmed.parse::<u16>() {
            self.port = parsed;
            true
        } else {
            false
        }
    }

    /// Builds `connect <addr>:<port>\n` (`SpecifyServer_Event`), or `None` if invalid.
    ///
    /// Trims leading and trailing whitespace from [`Self::address`] and rejects empty
    /// strings, internal whitespace, control characters, semicolons, and double quotes to
    /// prevent console command injection.
    pub fn connect_command(&self) -> Option<String> {
        let trimmed = self.address.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, ';' | '"'))
        {
            return None;
        }
        Some(format!("connect {trimmed}:{}\n", self.port))
    }
}

// =============================================================================
// 4. Server Info (`code/q3_ui/ui_serverinfo.c`)
// =============================================================================

/// Maximum favorite server cvar slots (`MAX_FAVORITESERVERS` in `ui_local.h`, `server1..server16`).
pub const MAX_FAVORITESERVERS: usize = 16;

/// Maximum rows drawn simultaneously in `ServerInfo_MenuDraw` (`ui_serverinfo.c`).
pub const MAX_SERVERINFO_VISIBLE_ROWS: usize = 16;

/// Whether the client is hosting locally (`sv_running`), which grays out `ADD TO FAVORITES`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerHostingMode {
    /// Connected to a remote server (`sv_running == 0`); adding favorites is allowed.
    #[default]
    Remote,
    /// Hosting a local listen server (`sv_running != 0`); `ADD TO FAVORITES` is grayed out.
    LocalServer,
}

/// A single `\key\value` entry parsed from `CS_SERVERINFO`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfoRow {
    /// Info string key (e.g. `"sv_hostname"`, `"mapname"`).
    pub key: String,
    /// Info string value (e.g. `"Quake III Arena"`, `"q3dm17"`).
    pub value: String,
}

impl ServerInfoRow {
    /// Returns the key formatted with a trailing colon as drawn by `ServerInfo_MenuDraw`.
    pub fn formatted_key(&self) -> String {
        format!("{}:", self.key)
    }
}

/// State model for the Server Info screen (`code/q3_ui/ui_serverinfo.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfoMenuState {
    rows: Vec<ServerInfoRow>,
    hosting: ServerHostingMode,
    favorites: Vec<String>,
}

impl ServerInfoMenuState {
    /// Parses a Quake III `\key\value` server info string via [`info_next_pair`].
    #[must_use]
    pub fn from_info_string(info: &str) -> Self {
        let mut rows = Vec::new();
        let mut cursor = info.as_bytes();
        while !cursor.is_empty() {
            let before = cursor.len();
            let (raw_key, raw_val) = info_next_pair(&mut cursor);
            if raw_key.is_empty() {
                break;
            }
            rows.push(ServerInfoRow {
                key: String::from_utf8_lossy(&raw_key).into_owned(),
                value: String::from_utf8_lossy(&raw_val).into_owned(),
            });
            if cursor.len() >= before {
                break;
            }
        }
        Self {
            rows,
            hosting: ServerHostingMode::Remote,
            favorites: Vec::new(),
        }
    }

    /// Configures whether the local client is hosting the match (`sv_running`).
    #[must_use]
    pub const fn with_hosting_mode(mut self, hosting: ServerHostingMode) -> Self {
        self.hosting = hosting;
        self
    }

    /// Populates existing `server1`..`server16` favorite slots for deduplication and slot lookup.
    #[must_use]
    pub fn with_favorites<I, S>(mut self, slots: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.favorites = slots
            .into_iter()
            .take(MAX_FAVORITESERVERS)
            .map(Into::into)
            .collect();
        self
    }

    /// Returns all parsed `\key\value` rows in original info-string order.
    pub fn rows(&self) -> &[ServerInfoRow] {
        &self.rows
    }

    /// Returns up to [`MAX_SERVERINFO_VISIBLE_ROWS`] (`16`) rows rendered on screen.
    pub fn visible_rows(&self) -> &[ServerInfoRow] {
        let limit = self.rows.len().min(MAX_SERVERINFO_VISIBLE_ROWS);
        &self.rows[..limit]
    }

    /// Looks up the first row value matching `key` case-insensitively (`Info_ValueForKey`).
    pub fn value_for_key(&self, key: &str) -> Option<&str> {
        self.rows
            .iter()
            .find(|row| row.key.eq_ignore_ascii_case(key))
            .map(|row| row.value.as_str())
    }

    /// Returns `true` when `ADD TO FAVORITES` is enabled (not hosting a local server).
    pub const fn can_add_favorite(&self) -> bool {
        matches!(self.hosting, ServerHostingMode::Remote)
    }

    /// Computes the `set server<N> "<addr>"` favorite command (`Favorites_Add`), if eligible.
    ///
    /// Returns `None` if `address` is empty/whitespace, already exists in the configured
    /// favorites (case-insensitive), or all [`MAX_FAVORITESERVERS`] slots are occupied.
    pub fn try_favorite_command(&self, address: &str) -> Option<String> {
        let sanitized = sanitize_quoted(address.trim());
        if sanitized.is_empty() {
            return None;
        }
        let mut first_empty: Option<usize> = None;
        for slot in 0..MAX_FAVORITESERVERS {
            let existing = self.favorites.get(slot).map_or("", |entry| entry.trim());
            if existing.eq_ignore_ascii_case(&sanitized) {
                return None;
            }
            if existing.is_empty() && first_empty.is_none() {
                first_empty = Some(slot + 1);
            }
        }
        let best_slot = first_empty?;
        Some(format!("set server{best_slot} \"{sanitized}\""))
    }

    /// Emits the favorite cvar command (`set server<N> "<addr>"`) for `address`.
    ///
    /// Uses the first empty favorite slot (`server1` when no favorites are registered) and
    /// returns an empty string when `address` is blank, already listed, or all 16 slots are full.
    pub fn favorite_command(&self, address: &str) -> String {
        self.try_favorite_command(address).unwrap_or_default()
    }
}

// =============================================================================
// 5. Team Orders (`code/q3_ui/ui_teamorders.c`)
// =============================================================================

/// Maximum individual bots tracked in `ui_teamorders.c` (`botNames[9]` minus `"Everyone"`).
pub const MAX_TEAM_ORDER_BOTS: usize = 8;

/// Maximum displayed bot name length (`Q_strncpyz(..., 16)` leaves 15 characters plus NUL).
pub const MAX_TEAM_BOT_NAME_LEN: usize = 15;

/// Implicit broadcast target name stored at `botNames[0]` in `ui_teamorders.c`.
pub const TEAM_ORDERS_EVERYONE: &str = "Everyone";

/// Team gametype selector determining which orders `ui_teamorders.c` displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamGameMode {
    /// Team Deathmatch (`GT_TEAM = 3`), exposing `teamOrders[]` (6 orders).
    TeamDeathmatch,
    /// Capture the Flag (`GT_CTF = 4`), exposing `ctfOrders[]` (7 orders).
    #[default]
    CaptureTheFlag,
}

/// All 8 Quake III Arena bot team orders across CTF and Team Deathmatch (`ui_teamorders.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamOrderKind {
    /// Claim team leadership (`"I Am the Leader"` -> `"i am the leader"`).
    #[default]
    Leader,
    /// Defend the team base (`"Defend the Base"` -> `"<target> defend the base"`).
    DefendBase,
    /// Follow the player (`"Follow Me"` -> `"<target> follow me"`).
    FollowMe,
    /// Capture the enemy flag (`"Get Enemy Flag"` -> `"<target> get enemy flag"`).
    GetFlag,
    /// Hold the current area (`"Camp Here"` -> `"<target> camp here"`).
    CampHere,
    /// Report current status (`"Report"` -> `"<target> report"`).
    Report,
    /// Step down as leader (`"I Relinquish Command"` -> `"i stop being the leader"`).
    RelinquishCommand,
    /// Roam/patrol in Team Deathmatch (`"Roam"` -> `"<target> roam"`).
    Patrol,
}

impl TeamOrderKind {
    /// All 8 distinct Quake III Arena team orders.
    pub const ALL: [Self; 8] = [
        Self::Leader,
        Self::DefendBase,
        Self::FollowMe,
        Self::GetFlag,
        Self::CampHere,
        Self::Report,
        Self::RelinquishCommand,
        Self::Patrol,
    ];

    /// The 7 orders presented in Capture the Flag (`ctfOrders[]` in `ui_teamorders.c`).
    pub const CTF_ORDERS: [Self; 7] = [
        Self::Leader,
        Self::DefendBase,
        Self::FollowMe,
        Self::GetFlag,
        Self::CampHere,
        Self::Report,
        Self::RelinquishCommand,
    ];

    /// The 6 orders presented in Team Deathmatch (`teamOrders[]` in `ui_teamorders.c`).
    pub const TEAM_ORDERS: [Self; 6] = [
        Self::Leader,
        Self::FollowMe,
        Self::Patrol,
        Self::CampHere,
        Self::Report,
        Self::RelinquishCommand,
    ];

    /// Returns the menu label shown in `ui_teamorders.c`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Leader => "I Am the Leader",
            Self::DefendBase => "Defend the Base",
            Self::FollowMe => "Follow Me",
            Self::GetFlag => "Get Enemy Flag",
            Self::CampHere => "Camp Here",
            Self::Report => "Report",
            Self::RelinquishCommand => "I Relinquish Command",
            Self::Patrol => "Roam",
        }
    }

    /// Formats the `say_team` chat body for `target` (ignored for leader/relinquish announcements).
    pub fn format_message(self, target: &str) -> String {
        let clean_target = sanitize_quoted(target);
        match self {
            Self::Leader => "i am the leader".to_string(),
            Self::DefendBase => format!("{clean_target} defend the base"),
            Self::FollowMe => format!("{clean_target} follow me"),
            Self::GetFlag => format!("{clean_target} get enemy flag"),
            Self::CampHere => format!("{clean_target} camp here"),
            Self::Report => format!("{clean_target} report"),
            Self::RelinquishCommand => "i stop being the leader".to_string(),
            Self::Patrol => format!("{clean_target} roam"),
        }
    }
}

/// State model for the in-game Team Orders menu (`code/q3_ui/ui_teamorders.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeamOrdersMenuState {
    /// Active team gametype controlling the displayed order list.
    pub game_mode: TeamGameMode,
    /// Same-team bot names (up to [`MAX_TEAM_ORDER_BOTS`]); `"Everyone"` is implicit at `None`.
    pub bot_roster: Vec<String>,
    /// Selected bot index into [`Self::bot_roster`], or `None` for `"Everyone"`.
    pub selected_bot: Option<usize>,
    /// Currently selected order emitted by [`Self::build_say_team_command`].
    pub selected_order: TeamOrderKind,
}

impl TeamOrdersMenuState {
    /// Creates a team orders state from a raw bot roster, cleaning color codes and clamping to
    /// [`MAX_TEAM_ORDER_BOTS`] names of at most [`MAX_TEAM_BOT_NAME_LEN`] characters.
    #[must_use]
    pub fn from_roster<I, S>(game_mode: TeamGameMode, bots: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let bot_roster = bots
            .into_iter()
            .filter_map(|raw| {
                let cleaned: String = clean_quake_str(raw.as_ref())
                    .trim()
                    .chars()
                    .take(MAX_TEAM_BOT_NAME_LEN)
                    .collect();
                if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned)
                }
            })
            .take(MAX_TEAM_ORDER_BOTS)
            .collect();
        Self {
            game_mode,
            bot_roster,
            selected_bot: None,
            selected_order: TeamOrderKind::Leader,
        }
    }

    /// Builds the menu state from `CS_PLAYERS` info strings (`UI_TeamOrdersMenu_BuildBotList`).
    ///
    /// Returns `None` when `gametype < 3` (non-team match) or `local_team` is spectator (`"3"`),
    /// matching `UI_TeamOrdersMenu_f`.
    #[must_use]
    pub fn from_player_infos(
        gametype: i32,
        local_client_num: usize,
        local_team: &str,
        player_infos: &[(usize, &str)],
    ) -> Option<Self> {
        if gametype < 3 || local_team == "3" || local_team.is_empty() {
            return None;
        }
        let game_mode = if gametype == 4 {
            TeamGameMode::CaptureTheFlag
        } else {
            TeamGameMode::TeamDeathmatch
        };
        let mut bots = Vec::new();
        for &(client_num, info) in player_infos {
            if client_num == local_client_num {
                continue;
            }
            let bytes = info.as_bytes();
            let skill_ok = info_value_for_key(bytes, b"skill")
                .ok()
                .and_then(|v| String::from_utf8(v).ok())
                .and_then(|s| s.trim().parse::<i32>().ok())
                .is_some_and(|skill| skill != 0);
            if !skill_ok {
                continue;
            }
            let team_matches =
                info_value_for_key(bytes, b"t").is_ok_and(|v| v == local_team.as_bytes());
            if !team_matches {
                continue;
            }
            if let Ok(raw_name) = info_value_for_key(bytes, b"n") {
                let name = String::from_utf8_lossy(&raw_name);
                bots.push(name.into_owned());
            }
        }
        Some(Self::from_roster(game_mode, bots))
    }

    /// Returns the order list appropriate for [`Self::game_mode`].
    pub const fn available_orders(&self) -> &'static [TeamOrderKind] {
        match self.game_mode {
            TeamGameMode::CaptureTheFlag => &TeamOrderKind::CTF_ORDERS,
            TeamGameMode::TeamDeathmatch => &TeamOrderKind::TEAM_ORDERS,
        }
    }

    /// Returns the active recipient name (`"Everyone"` when [`Self::selected_bot`] is `None` or
    /// out of bounds).
    pub fn selected_target_name(&self) -> &str {
        self.selected_bot
            .and_then(|idx| self.bot_roster.get(idx))
            .map(String::as_str)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(TEAM_ORDERS_EVERYONE)
    }

    /// Selects a bot by roster index (`Some(idx)`) or `"Everyone"` (`None`).
    ///
    /// Out-of-bounds indices revert to `None` (`"Everyone"`).
    pub fn select_bot(&mut self, index: Option<usize>) {
        self.selected_bot = index.filter(|&i| i < self.bot_roster.len());
    }

    /// Emits `say_team "<message>"\n` for [`Self::selected_order`] and [`Self::selected_bot`],
    /// matching `UI_TeamOrdersMenu_ListEvent`.
    pub fn build_say_team_command(&self) -> String {
        self.build_say_team_command_for(self.selected_order)
    }

    /// Emits `say_team "<message>"\n` for an explicit `order` and the currently selected bot.
    pub fn build_say_team_command_for(&self, order: TeamOrderKind) -> String {
        let message = order.format_message(self.selected_target_name());
        format!("say_team \"{message}\"\n")
    }
}

// =============================================================================
// 6. Load & Save Config (`code/q3_ui/ui_loadconfig.c`, `ui_saveconfig.c`)
// =============================================================================

/// Maximum config files listed by `ui_loadconfig.c` (`MAX_CONFIGS`).
pub const MAX_CONFIGS: usize = 128;

/// Maximum save-config filename input length (`savename.field.maxchars = 20` in `ui_saveconfig.c`).
pub const MAX_SAVE_CONFIG_LEN: usize = 20;

/// Placeholder label shown by `ui_loadconfig.c` when no `.cfg` files exist.
pub const NO_CONFIGS_LABEL: &str = "No Files Found.";

/// Validation error returned when a config filename is unsafe or malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfigError {
    /// The filename was empty, whitespace-only, or contained only `.cfg`.
    EmptyName,
    /// The filename contained path traversal (`..`, `.`) or directory separators (`/`, `\`).
    PathTraversal,
    /// The filename contained disallowed characters (whitespace, quotes, semicolons, etc.).
    InvalidChars,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("config filename must not be empty"),
            Self::PathTraversal => f.write_str(
                "config filename must not contain path traversal or directory separators",
            ),
            Self::InvalidChars => f.write_str("config filename contains invalid characters"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Strips a case-insensitive trailing `.cfg` suffix if present.
fn strip_cfg_extension(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".cfg") {
        Some(&name[..name.len() - 4])
    } else {
        None
    }
}

/// Validates and normalizes a Quake III config filename, auto-appending `.cfg`.
///
/// Rejects empty names, path traversal (`..`, `.`, `/`, `\`), and characters outside
/// ASCII alphanumerics, `_`, `-`, and internal single `.`.
///
/// # Errors
///
/// - [`ConfigError::EmptyName`] if `name` is empty, whitespace-only, or only `".cfg"`.
/// - [`ConfigError::PathTraversal`] if `name` contains `".."`, `'/'`, `'\\'`, or equals `"."`.
/// - [`ConfigError::InvalidChars`] if the stem starts/ends with `'.'` or contains characters
///   other than ASCII alphanumerics, `'_'`, `'-'`, and `'.'`.
pub fn validate_config_name(name: &str) -> Result<String, ConfigError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::EmptyName);
    }
    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') || trimmed == "." {
        return Err(ConfigError::PathTraversal);
    }
    let stem = strip_cfg_extension(trimmed).unwrap_or(trimmed);
    if stem.is_empty() {
        return Err(ConfigError::EmptyName);
    }
    if stem.starts_with('.') || stem.ends_with('.') {
        return Err(ConfigError::InvalidChars);
    }
    if !stem
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(ConfigError::InvalidChars);
    }
    Ok(format!("{stem}.cfg"))
}

/// State model for the Load Config and Save Config menus (`ui_loadconfig.c`, `ui_saveconfig.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigFileMenuState {
    configs: Vec<String>,
    selected_index: Option<usize>,
    save_name: String,
}

impl ConfigFileMenuState {
    /// Builds a config menu state populated by scanning `files` via [`Self::scan_configs`].
    #[must_use]
    pub fn from_files(files: &[&str]) -> Self {
        let configs = Self::scan_configs(files);
        let selected_index = if configs.is_empty() { None } else { Some(0) };
        Self {
            configs,
            selected_index,
            save_name: String::new(),
        }
    }

    /// Validates a config filename and normalizes it with a `.cfg` extension.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] when the name is empty, attempts path traversal, or contains
    /// disallowed characters.
    pub fn validate_config_name(name: &str) -> Result<String, ConfigError> {
        validate_config_name(name)
    }

    /// Builds `exec <name>\n` for `name` after validation (`LoadConfig_MenuEvent`).
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if [`Self::validate_config_name`] rejects `name`.
    pub fn load_command(name: &str) -> Result<String, ConfigError> {
        let validated = Self::validate_config_name(name)?;
        Ok(format!("exec {validated}\n"))
    }

    /// Builds `writeconfig <name>\n` for `name` after validation (`UI_SaveConfigMenu_SaveEvent`).
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if [`Self::validate_config_name`] rejects `name`.
    pub fn save_command(name: &str) -> Result<String, ConfigError> {
        let validated = Self::validate_config_name(name)?;
        Ok(format!("writeconfig {validated}\n"))
    }

    /// Scans raw directory filenames for valid `.cfg` entries (`LoadConfig_MenuInit`).
    ///
    /// Filters to `.cfg` files (case-insensitive), rejects traversal or invalid names, strips
    /// the `.cfg` suffix, deduplicates case-insensitively, sorts deterministically, and caps
    /// the result at [`MAX_CONFIGS`] (`128`).
    pub fn scan_configs(files: &[&str]) -> Vec<String> {
        let mut unique: BTreeMap<String, String> = BTreeMap::new();
        for &file in files {
            let trimmed = file.trim();
            let Some(stem) = strip_cfg_extension(trimmed) else {
                continue;
            };
            if Self::validate_config_name(trimmed).is_err() {
                continue;
            }
            unique
                .entry(stem.to_ascii_lowercase())
                .or_insert_with(|| stem.to_string());
        }
        unique.into_values().take(MAX_CONFIGS).collect()
    }

    /// Returns the discovered config stems (without `.cfg`).
    pub fn configs(&self) -> &[String] {
        &self.configs
    }

    /// Returns `true` when at least one loadable config file is present.
    pub const fn has_configs(&self) -> bool {
        !self.configs.is_empty()
    }

    /// Returns uppercase display labels for the list widget, or `[NO_CONFIGS_LABEL]` when empty.
    pub fn display_entries(&self) -> Vec<String> {
        if self.configs.is_empty() {
            vec![NO_CONFIGS_LABEL.to_string()]
        } else {
            self.configs
                .iter()
                .map(|stem| stem.to_ascii_uppercase())
                .collect()
        }
    }

    /// Returns the zero-based selected index into [`Self::configs`], if any.
    pub const fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    /// Returns the currently selected config stem, if any.
    pub fn selected_config(&self) -> Option<&str> {
        self.selected_index
            .and_then(|idx| self.configs.get(idx))
            .map(String::as_str)
    }

    /// Selects a config by index, returning `true` if `index` is within bounds.
    pub fn select(&mut self, index: usize) -> bool {
        if index < self.configs.len() {
            self.selected_index = Some(index);
            true
        } else {
            false
        }
    }

    /// Steps the load-config selection in `direction` with wrap-around.
    pub fn step_selection(&mut self, direction: StepDirection) {
        let len = self.configs.len();
        if len == 0 {
            self.selected_index = None;
            return;
        }
        let current = self.selected_index.unwrap_or(0).min(len - 1);
        let next = match direction {
            StepDirection::Next => (current + 1) % len,
            StepDirection::Previous => (current + len - 1) % len,
        };
        self.selected_index = Some(next);
    }

    /// Emits `exec <selected>.cfg\n` for the currently selected config, or `None` if empty.
    pub fn load_selected_command(&self) -> Option<String> {
        let selected = self.selected_config()?;
        Self::load_command(selected).ok()
    }

    /// Returns the current save-config text field buffer.
    pub fn save_name(&self) -> &str {
        &self.save_name
    }

    /// Sets the save-config filename input, clamped to [`MAX_SAVE_CONFIG_LEN`] (`20`) chars.
    pub fn set_save_name(&mut self, name: &str) {
        self.save_name = name.chars().take(MAX_SAVE_CONFIG_LEN).collect();
    }

    /// Emits `writeconfig <save_name>.cfg\n` after validating [`Self::save_name`].
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if [`Self::save_name`] is invalid.
    pub fn save_current_command(&self) -> Result<String, ConfigError> {
        Self::save_command(&self.save_name)
    }
}

// =============================================================================
// 7. Cinematics (`code/q3_ui/ui_cinematics.c`)
// =============================================================================

/// Total number of standard Quake III Arena cinematics (`idlogo`, `intro`, `tier1..7`, `end`).
pub const NUM_CINEMATICS: usize = 10;

/// Highest unlock tier index (`8` unlocks `end`, matching `UI_CanShowTierVideo(8)`).
pub const END_CINEMATIC_TIER: u8 = 8;

/// Retail versus demo mode for cinematic unlock filtering (`uis.demoversion`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CinematicsMode {
    /// Full retail Quake III Arena build (`intro` unlocked, `tier1..=7` and `end` tier-gated).
    #[default]
    Retail,
    /// Demo build (`intro` and `tier1..=7` locked; `idlogo` always unlocked; `end` tier-8 gated).
    Demo,
}

/// Whether a cinematic entry is unlocked or grayed out (`QMF_GRAYED`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CinematicAccess {
    /// Playable and selectable in the cinematics menu.
    Unlocked,
    /// Grayed out and skipped until its required tier is unlocked.
    Locked,
}

/// Identifiers for all 10 standard Quake III Arena cinematics (`cinematics[]` in `ui_cinematics.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CinematicId {
    /// `idlogo.RoQ` (`"ID LOGO"`), always unlocked.
    #[default]
    IdLogo,
    /// `intro.RoQ` (`"INTRO"`), unlocked in retail mode.
    Intro,
    /// `tier1.RoQ` (`"Tier 1"`), unlocked at tier 1.
    Tier1,
    /// `tier2.RoQ` (`"Tier 2"`), unlocked at tier 2.
    Tier2,
    /// `tier3.RoQ` (`"Tier 3"`), unlocked at tier 3.
    Tier3,
    /// `tier4.RoQ` (`"Tier 4"`), unlocked at tier 4.
    Tier4,
    /// `tier5.RoQ` (`"Tier 5"`), unlocked at tier 5.
    Tier5,
    /// `tier6.RoQ` (`"Tier 6"`), unlocked at tier 6.
    Tier6,
    /// `tier7.RoQ` (`"Tier 7"`), unlocked at tier 7.
    Tier7,
    /// `end.RoQ` (`"END"`), unlocked at tier 8.
    End,
}

impl CinematicId {
    /// All 10 standard Q3A cinematics in `ui_cinematics.c` menu order.
    pub const ALL: [Self; NUM_CINEMATICS] = [
        Self::IdLogo,
        Self::Intro,
        Self::Tier1,
        Self::Tier2,
        Self::Tier3,
        Self::Tier4,
        Self::Tier5,
        Self::Tier6,
        Self::Tier7,
        Self::End,
    ];

    /// Returns the base cinematic name from `cinematics[]` (e.g. `"idlogo"`, `"tier1"`, `"end"`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::IdLogo => "idlogo",
            Self::Intro => "intro",
            Self::Tier1 => "tier1",
            Self::Tier2 => "tier2",
            Self::Tier3 => "tier3",
            Self::Tier4 => "tier4",
            Self::Tier5 => "tier5",
            Self::Tier6 => "tier6",
            Self::Tier7 => "tier7",
            Self::End => "end",
        }
    }

    /// Returns the menu button label from `UI_CinematicsMenu_Init`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::IdLogo => "ID LOGO",
            Self::Intro => "INTRO",
            Self::Tier1 => "Tier 1",
            Self::Tier2 => "Tier 2",
            Self::Tier3 => "Tier 3",
            Self::Tier4 => "Tier 4",
            Self::Tier5 => "Tier 5",
            Self::Tier6 => "Tier 6",
            Self::Tier7 => "Tier 7",
            Self::End => "END",
        }
    }

    /// Returns the `.RoQ` filename played by the cinematic engine.
    pub const fn roq_filename(self) -> &'static str {
        match self {
            Self::IdLogo => "idlogo.RoQ",
            Self::Intro => "intro.RoQ",
            Self::Tier1 => "tier1.RoQ",
            Self::Tier2 => "tier2.RoQ",
            Self::Tier3 => "tier3.RoQ",
            Self::Tier4 => "tier4.RoQ",
            Self::Tier5 => "tier5.RoQ",
            Self::Tier6 => "tier6.RoQ",
            Self::Tier7 => "tier7.RoQ",
            Self::End => "end.RoQ",
        }
    }

    /// Returns the single-player unlock tier required by `UI_CanShowTierVideo`, or `None` for
    /// non-tier cinematics (`IdLogo` and `Intro`).
    pub const fn required_tier(self) -> Option<u8> {
        match self {
            Self::IdLogo | Self::Intro => None,
            Self::Tier1 => Some(1),
            Self::Tier2 => Some(2),
            Self::Tier3 => Some(3),
            Self::Tier4 => Some(4),
            Self::Tier5 => Some(5),
            Self::Tier6 => Some(6),
            Self::Tier7 => Some(7),
            Self::End => Some(END_CINEMATIC_TIER),
        }
    }

    /// Returns the zero-based menu index (`0..=9`).
    pub const fn menu_index(self) -> usize {
        match self {
            Self::IdLogo => 0,
            Self::Intro => 1,
            Self::Tier1 => 2,
            Self::Tier2 => 3,
            Self::Tier3 => 4,
            Self::Tier4 => 5,
            Self::Tier5 => 6,
            Self::Tier6 => 7,
            Self::Tier7 => 8,
            Self::End => 9,
        }
    }
}

/// Metadata and unlock status for one entry in [`CinematicsMenuState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CinematicEntry {
    /// Cinematic identifier.
    pub id: CinematicId,
    /// Base filename stem without `.RoQ` (e.g. `"tier1"`).
    pub name: &'static str,
    /// Menu label (e.g. `"Tier 1"`).
    pub label: &'static str,
    /// Required single-player unlock tier (`1..=8`), or `None` if not tier-gated.
    pub required_tier: Option<u8>,
    /// Whether this entry is currently unlocked or grayed out.
    pub access: CinematicAccess,
}

impl CinematicEntry {
    const fn new(id: CinematicId, access: CinematicAccess) -> Self {
        Self {
            id,
            name: id.name(),
            label: id.label(),
            required_tier: id.required_tier(),
            access,
        }
    }

    /// Returns `true` when this cinematic can be selected and played.
    pub const fn is_unlocked(self) -> bool {
        matches!(self.access, CinematicAccess::Unlocked)
    }
}

/// Computes unlock status for `id` under `mode` given a tier predicate `tier_unlocked`.
fn resolve_cinematic_access(
    id: CinematicId,
    mode: CinematicsMode,
    tier_unlocked: impl Fn(u8) -> bool,
) -> CinematicAccess {
    let unlocked = match id {
        CinematicId::IdLogo => true,
        CinematicId::Intro => matches!(mode, CinematicsMode::Retail),
        CinematicId::End => tier_unlocked(END_CINEMATIC_TIER),
        _ => match mode {
            CinematicsMode::Demo => false,
            CinematicsMode::Retail => id.required_tier().is_some_and(tier_unlocked),
        },
    };
    if unlocked {
        CinematicAccess::Unlocked
    } else {
        CinematicAccess::Locked
    }
}

/// Checks whether `tier` is marked unlocked in a `g_spVideos` info string (`UI_CanShowTierVideo`).
fn sp_videos_has_tier(sp_videos: &str, tier: u8) -> bool {
    if tier == 0 {
        return false;
    }
    let key = format!("tier{tier}");
    info_value_for_key(sp_videos.as_bytes(), key.as_bytes())
        .ok()
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<i32>().ok())
        .is_some_and(|flag| flag != 0)
}

/// State model for the Quake III Arena Cinematics viewer (`code/q3_ui/ui_cinematics.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinematicsMenuState {
    entries: [CinematicEntry; NUM_CINEMATICS],
    selected: CinematicId,
    mode: CinematicsMode,
}

impl Default for CinematicsMenuState {
    fn default() -> Self {
        Self::new(0)
    }
}

impl CinematicsMenuState {
    /// Creates a retail cinematics menu unlocking `idlogo`, `intro`, and all tiers up to
    /// `max_unlocked_tier` (`0` = none, `1..=7` = `tier1..tierN`, `>= 8` = all including `end`).
    #[must_use]
    pub fn new(max_unlocked_tier: u8) -> Self {
        Self::with_mode(max_unlocked_tier, CinematicsMode::Retail)
    }

    /// Creates a cinematics menu with an explicit `max_unlocked_tier` and [`CinematicsMode`].
    #[must_use]
    pub fn with_mode(max_unlocked_tier: u8, mode: CinematicsMode) -> Self {
        let entries = CinematicId::ALL.map(|id| {
            let access = resolve_cinematic_access(id, mode, |tier| tier <= max_unlocked_tier);
            CinematicEntry::new(id, access)
        });
        Self {
            entries,
            selected: CinematicId::IdLogo,
            mode,
        }
    }

    /// Creates a cinematics menu by reading unlocked tiers from a `g_spVideos` info string
    /// (e.g. `r"\tier1\1\tier2\1\tier8\1"`), matching `UI_CanShowTierVideo`.
    #[must_use]
    pub fn from_sp_videos_cvar(sp_videos: &str, mode: CinematicsMode) -> Self {
        let entries = CinematicId::ALL.map(|id| {
            let access =
                resolve_cinematic_access(id, mode, |tier| sp_videos_has_tier(sp_videos, tier));
            CinematicEntry::new(id, access)
        });
        Self {
            entries,
            selected: CinematicId::IdLogo,
            mode,
        }
    }

    /// Returns the active [`CinematicsMode`] (`Retail` or `Demo`).
    pub const fn mode(&self) -> CinematicsMode {
        self.mode
    }

    /// Returns all 10 standard Q3A cinematic entries in menu order.
    pub const fn entries(&self) -> &[CinematicEntry; NUM_CINEMATICS] {
        &self.entries
    }

    /// Returns only the currently unlocked cinematics in menu order.
    pub fn unlocked_entries(&self) -> Vec<CinematicEntry> {
        self.entries
            .iter()
            .copied()
            .filter(|entry| entry.is_unlocked())
            .collect()
    }

    /// Returns `true` if `id` is currently unlocked.
    pub const fn is_unlocked(&self, id: CinematicId) -> bool {
        self.entries[id.menu_index()].is_unlocked()
    }

    /// Returns the currently selected (always unlocked) cinematic.
    pub const fn selected(&self) -> CinematicId {
        self.selected
    }

    /// Selects `id` if it is unlocked, returning `true` when accepted and `false` when locked.
    pub const fn select(&mut self, id: CinematicId) -> bool {
        if self.is_unlocked(id) {
            self.selected = id;
            true
        } else {
            false
        }
    }

    /// Advances selection in `direction` across unlocked cinematics with wrap-around.
    pub fn step_selection(&mut self, direction: StepDirection) {
        let unlocked = self.unlocked_entries();
        if unlocked.is_empty() {
            return;
        }
        let pos = unlocked
            .iter()
            .position(|entry| entry.id == self.selected)
            .unwrap_or(0);
        let next = match direction {
            StepDirection::Next => (pos + 1) % unlocked.len(),
            StepDirection::Previous => (pos + unlocked.len() - 1) % unlocked.len(),
        };
        self.selected = unlocked[next].id;
    }

    /// Emits `nextmap ""; cinematic <name>.RoQ\n` for the currently selected cinematic.
    pub fn play_command(&self) -> String {
        format!("nextmap \"\"; cinematic {}\n", self.selected.roq_filename())
    }

    /// Emits `nextmap ""; cinematic <name>.RoQ\n` for `id` if unlocked, or `None` if locked.
    pub fn play_command_for(&self, id: CinematicId) -> Option<String> {
        if self.is_unlocked(id) {
            Some(format!("nextmap \"\"; cinematic {}\n", id.roq_filename()))
        } else {
            None
        }
    }
}
