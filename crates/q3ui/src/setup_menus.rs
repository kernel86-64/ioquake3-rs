//! Native Q3UI player model, controls, video, sound, and preferences setup menus.
//!
//! Ports the logic and data tables of `code/q3_ui/ui_playermodel.c`,
//! `ui_controls2.c`, `ui_video.c`, `ui_display.c`, `ui_sound.c`, and
//! `ui_preferences.c` into pure, deterministic Rust state machines that emit
//! Quake III Arena console commands (`set`, `reset`, `bind`, `vid_restart`,
//! `snd_restart`).

use std::collections::{BTreeMap, BTreeSet};

use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_shared::Parser;

/// Number of columns in the player model portrait grid (`PLAYERGRID_COLS`).
pub const PLAYERGRID_COLS: usize = 4;

/// Number of rows in the player model portrait grid (`PLAYERGRID_ROWS`).
pub const PLAYERGRID_ROWS: usize = 4;

/// Maximum number of player model portraits displayed per page (`MAX_MODELSPERPAGE`).
pub const MAX_MODELSPERPAGE: usize = PLAYERGRID_ROWS * PLAYERGRID_COLS;

/// Maximum player models tracked in vanilla `ui_playermodel.c` (`MAX_PLAYERMODELS`).
pub const MAX_PLAYERMODELS: usize = 256;

/// Default SDL sound sample rate in Hz (`DEFAULT_SDL_SND_SPEED` in `ui_sound.c`).
pub const DEFAULT_SDL_SND_SPEED: u32 = 22_050;

/// Number of selectable crosshair icons (`NUM_CROSSHAIRS` in `ui_preferences.c`).
pub const NUM_CROSSHAIRS: usize = 10;

/// Default `cg_brassTime` duration in milliseconds (`cg_main.c`).
pub const DEFAULT_BRASS_TIME_MS: u32 = 2500;

/// Minimum brightness gamma value (`ui_display.c` slider `5 / 10.0`).
pub const MIN_GAMMA: f32 = 0.5;

/// Maximum brightness gamma value (`ui_display.c` slider `20 / 10.0`).
pub const MAX_GAMMA: f32 = 2.0;

/// Default brightness gamma value (`r_gamma`).
pub const DEFAULT_GAMMA: f32 = 1.0;

/// Maximum texture detail slider value (`tq` in `0..=3`, where `r_picmip = 3 - tq`).
pub const MAX_TEXTURE_DETAIL: u8 = 3;

/// Built-in video resolution modes from `builtinResolutions` in `ui_video.c`.
pub const BUILTIN_RESOLUTIONS: [&str; 12] = [
    "320x240",
    "400x300",
    "512x384",
    "640x480",
    "800x600",
    "960x720",
    "1024x768",
    "1152x864",
    "1280x1024",
    "1600x1200",
    "2048x1536",
    "856x480",
];

/// Sentinel key number indicating no key is assigned (`-1` in `ui_controls2.c`).
pub const K_UNBOUND: i32 = -1;
/// Tab key (`K_TAB` in `keycodes.h`).
pub const K_TAB: i32 = 9;
/// Enter key (`K_ENTER` in `keycodes.h`).
pub const K_ENTER: i32 = 13;
/// Escape key (`K_ESCAPE` in `keycodes.h`).
pub const K_ESCAPE: i32 = 27;
/// Space bar (`K_SPACE` in `keycodes.h`).
pub const K_SPACE: i32 = 32;
/// Backspace key (`K_BACKSPACE` in `keycodes.h`).
pub const K_BACKSPACE: i32 = 127;
/// Command key (`K_COMMAND` in `keycodes.h`).
pub const K_COMMAND: i32 = 128;
/// Caps Lock key (`K_CAPSLOCK` in `keycodes.h`).
pub const K_CAPSLOCK: i32 = 129;
/// Power key (`K_POWER` in `keycodes.h`).
pub const K_POWER: i32 = 130;
/// Pause key (`K_PAUSE` in `keycodes.h`).
pub const K_PAUSE: i32 = 131;
/// Up arrow key (`K_UPARROW` in `keycodes.h`).
pub const K_UPARROW: i32 = 132;
/// Down arrow key (`K_DOWNARROW` in `keycodes.h`).
pub const K_DOWNARROW: i32 = 133;
/// Left arrow key (`K_LEFTARROW` in `keycodes.h`).
pub const K_LEFTARROW: i32 = 134;
/// Right arrow key (`K_RIGHTARROW` in `keycodes.h`).
pub const K_RIGHTARROW: i32 = 135;
/// Alt key (`K_ALT` in `keycodes.h`).
pub const K_ALT: i32 = 136;
/// Control key (`K_CTRL` in `keycodes.h`).
pub const K_CTRL: i32 = 137;
/// Shift key (`K_SHIFT` in `keycodes.h`).
pub const K_SHIFT: i32 = 138;
/// Insert key (`K_INS` in `keycodes.h`).
pub const K_INS: i32 = 139;
/// Delete key (`K_DEL` in `keycodes.h`).
pub const K_DEL: i32 = 140;
/// Page Down key (`K_PGDN` in `keycodes.h`).
pub const K_PGDN: i32 = 141;
/// Page Up key (`K_PGUP` in `keycodes.h`).
pub const K_PGUP: i32 = 142;
/// Home key (`K_HOME` in `keycodes.h`).
pub const K_HOME: i32 = 143;
/// End key (`K_END` in `keycodes.h`).
pub const K_END: i32 = 144;
/// Function key F1 (`K_F1` in `keycodes.h`).
pub const K_F1: i32 = 145;
/// Function key F15 (`K_F15` in `keycodes.h`).
pub const K_F15: i32 = 159;
/// Keypad Home (`K_KP_HOME` in `keycodes.h`).
pub const K_KP_HOME: i32 = 160;
/// Keypad Up Arrow (`K_KP_UPARROW` in `keycodes.h`).
pub const K_KP_UPARROW: i32 = 161;
/// Keypad Page Up (`K_KP_PGUP` in `keycodes.h`).
pub const K_KP_PGUP: i32 = 162;
/// Keypad Left Arrow (`K_KP_LEFTARROW` in `keycodes.h`).
pub const K_KP_LEFTARROW: i32 = 163;
/// Keypad 5 (`K_KP_5` in `keycodes.h`).
pub const K_KP_5: i32 = 164;
/// Keypad Right Arrow (`K_KP_RIGHTARROW` in `keycodes.h`).
pub const K_KP_RIGHTARROW: i32 = 165;
/// Keypad End (`K_KP_END` in `keycodes.h`).
pub const K_KP_END: i32 = 166;
/// Keypad Down Arrow (`K_KP_DOWNARROW` in `keycodes.h`).
pub const K_KP_DOWNARROW: i32 = 167;
/// Keypad Page Down (`K_KP_PGDN` in `keycodes.h`).
pub const K_KP_PGDN: i32 = 168;
/// Keypad Enter (`K_KP_ENTER` in `keycodes.h`).
pub const K_KP_ENTER: i32 = 169;
/// Keypad Insert (`K_KP_INS` in `keycodes.h`).
pub const K_KP_INS: i32 = 170;
/// Keypad Delete (`K_KP_DEL` in `keycodes.h`).
pub const K_KP_DEL: i32 = 171;
/// Keypad Slash (`K_KP_SLASH` in `keycodes.h`).
pub const K_KP_SLASH: i32 = 172;
/// Keypad Minus (`K_KP_MINUS` in `keycodes.h`).
pub const K_KP_MINUS: i32 = 173;
/// Keypad Plus (`K_KP_PLUS` in `keycodes.h`).
pub const K_KP_PLUS: i32 = 174;
/// Keypad Num Lock (`K_KP_NUMLOCK` in `keycodes.h`).
pub const K_KP_NUMLOCK: i32 = 175;
/// Keypad Star (`K_KP_STAR` in `keycodes.h`).
pub const K_KP_STAR: i32 = 176;
/// Keypad Equals (`K_KP_EQUALS` in `keycodes.h`).
pub const K_KP_EQUALS: i32 = 177;
/// Primary mouse button (`K_MOUSE1` in `keycodes.h`).
pub const K_MOUSE1: i32 = 178;
/// Secondary mouse button (`K_MOUSE2` in `keycodes.h`).
pub const K_MOUSE2: i32 = 179;
/// Middle mouse button (`K_MOUSE3` in `keycodes.h`).
pub const K_MOUSE3: i32 = 180;
/// Mouse button 4 (`K_MOUSE4` in `keycodes.h`).
pub const K_MOUSE4: i32 = 181;
/// Mouse button 5 (`K_MOUSE5` in `keycodes.h`).
pub const K_MOUSE5: i32 = 182;
/// Mouse wheel down (`K_MWHEELDOWN` in `keycodes.h`).
pub const K_MWHEELDOWN: i32 = 183;
/// Mouse wheel up (`K_MWHEELUP` in `keycodes.h`).
pub const K_MWHEELUP: i32 = 184;
/// First joystick button (`K_JOY1` in `keycodes.h`).
pub const K_JOY1: i32 = 185;
/// Last joystick button (`K_JOY32` in `keycodes.h`).
pub const K_JOY32: i32 = 216;
/// First auxiliary button (`K_AUX1` in `keycodes.h`).
pub const K_AUX1: i32 = 217;
/// Last auxiliary button (`K_AUX16` in `keycodes.h`).
pub const K_AUX16: i32 = 232;
/// Exclusive upper bound on Quake III key codes (`MAX_KEYS` in `keycodes.h`).
pub const MAX_KEYS: i32 = 372;

/// Built-in Quake III Arena, point-release (`pak2.pk3`), and Team Arena player
/// model directory names probed alongside bot and shader metadata.
const KNOWN_Q3A_PLAYER_MODELS: &[&str] = &[
    "anarki",
    "biker",
    "bitterman",
    "bones",
    "brandon",
    "carmack",
    "cash",
    "crash",
    "doom",
    "fiona",
    "fritzkrieg",
    "grunt",
    "hunter",
    "james",
    "janet",
    "keel",
    "klesk",
    "lucy",
    "major",
    "mynx",
    "orbb",
    "paulj",
    "pi",
    "ranger",
    "razor",
    "sarge",
    "sergei",
    "slash",
    "sorlag",
    "tankjr",
    "tim",
    "uriel",
    "visor",
    "xaero",
    "xian",
];

/// Binary on/off toggle state used across setup menus in place of raw booleans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToggleState {
    /// Disabled (`0` in Quake III cvars).
    #[default]
    Off,
    /// Enabled (`1` in Quake III cvars).
    On,
}

impl ToggleState {
    /// Returns `1` for [`Self::On`] and `0` for [`Self::Off`].
    pub const fn as_cvar_int(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::On => 1,
        }
    }

    /// Converts an integer cvar value (`0` -> [`Self::Off`], non-zero -> [`Self::On`]).
    pub const fn from_cvar_int(value: i32) -> Self {
        if value == 0 { Self::Off } else { Self::On }
    }

    /// Returns `true` when this toggle is [`Self::On`].
    pub const fn is_on(self) -> bool {
        matches!(self, Self::On)
    }

    /// Flips [`Self::Off`] to [`Self::On`] and vice versa.
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Off => Self::On,
            Self::On => Self::Off,
        }
    }
}

// =============================================================================
// 1. Player Model & Skin Scanner (`ui_playermodel.c`)
// =============================================================================

/// Controls whether team skins (`red` and `blue`) are excluded during scanning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamSkinFilter {
    /// Omit skins named `red` or `blue` (case-insensitive).
    ExcludeTeamSkins,
    /// Include all valid skins, matching vanilla `PlayerModel_BuildList`.
    #[default]
    IncludeAll,
}

/// A discovered player model and skin portrait from `models/players/<model>/icon_<skin>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerModelEntry {
    /// Lowercase model directory name (e.g. `"sarge"`).
    pub model: String,
    /// Lowercase skin identifier stripped of `icon_` and extension (e.g. `"default"`).
    pub skin: String,
    /// Extensionless shader path matching `ui_playermodel.c` (e.g. `"models/players/sarge/icon_default"`).
    pub icon_path: String,
    /// Combined `<model>/<skin>` identifier (e.g. `"sarge/default"`, `"visor/red"`).
    pub display_id: String,
}

/// Parses a single archive or VFS path into a [`PlayerModelEntry`] if it matches
/// `models/players/<model>/icon_<skin>.tga` or `.jpg`.
fn parse_player_model_path(raw_path: &str, filter: TeamSkinFilter) -> Option<PlayerModelEntry> {
    let normalized: String = raw_path
        .trim()
        .chars()
        .map(|ch| if ch == '\\' { '/' } else { ch })
        .collect();
    let trimmed = normalized.trim_start_matches('/');
    let mut parts = trimmed.split('/');
    let root = parts.next()?;
    let players = parts.next()?;
    let model_raw = parts.next()?;
    let file_raw = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !root.eq_ignore_ascii_case("models") || !players.eq_ignore_ascii_case("players") {
        return None;
    }
    if model_raw.is_empty() || model_raw == "." || model_raw == ".." {
        return None;
    }

    let (stem, ext) = file_raw.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("tga") && !ext.eq_ignore_ascii_case("jpg") {
        return None;
    }
    if stem.len() <= 5 || !stem[..5].eq_ignore_ascii_case("icon_") {
        return None;
    }

    let model = model_raw.to_ascii_lowercase();
    let skin = stem[5..].to_ascii_lowercase();
    if skin.is_empty() {
        return None;
    }
    if filter == TeamSkinFilter::ExcludeTeamSkins && (skin == "red" || skin == "blue") {
        return None;
    }

    let icon_path = format!("models/players/{model}/icon_{skin}");
    let display_id = format!("{model}/{skin}");
    Some(PlayerModelEntry {
        model,
        skin,
        icon_path,
        display_id,
    })
}

/// Scans an arbitrary list of VFS paths for valid Quake III player skins.
///
/// Matches paths of the form `models/players/<model>/icon_<skin>.tga` or `.jpg`
/// (case- and backslash-insensitive), deduplicates by `(model, skin)`, applies
/// `filter`, and returns entries sorted deterministically by `(model, skin)`.
pub fn scan_player_models_from_paths(
    paths: &[&str],
    filter: TeamSkinFilter,
) -> Vec<PlayerModelEntry> {
    let mut entries: BTreeMap<(String, String), PlayerModelEntry> = BTreeMap::new();
    for path in paths {
        if let Some(entry) = parse_player_model_path(path, filter) {
            entries
                .entry((entry.model.clone(), entry.skin.clone()))
                .or_insert(entry);
        }
    }
    entries.into_values().collect()
}

/// Extracts model directory names referenced by `model` or `headmodel` keys in
/// `scripts/bots.txt` or `scripts/*.bot` definitions.
fn collect_model_dirs_from_bot_script(bytes: &[u8], out: &mut BTreeSet<String>) {
    let mut parser = Parser::new();
    let mut cursor = Some(bytes);
    loop {
        let token = parser.parse(&mut cursor);
        if token.is_empty() {
            break;
        }
        let key = String::from_utf8_lossy(&token);
        if key.eq_ignore_ascii_case("model") || key.eq_ignore_ascii_case("headmodel") {
            let value_bytes = parser.parse_ext(&mut cursor, false);
            if value_bytes.is_empty() {
                continue;
            }
            let value = String::from_utf8_lossy(&value_bytes);
            let dir = value
                .trim()
                .trim_matches('"')
                .split(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !dir.is_empty() && dir != "." && dir != ".." {
                out.insert(dir);
            }
        }
    }
}

/// Extracts candidate `<model>` directory names from `models/players/<model>/`
/// references inside shader scripts.
fn collect_model_dirs_from_shader(bytes: &[u8], out: &mut BTreeSet<String>) {
    const PREFIX: &str = "models/players/";
    let text = String::from_utf8_lossy(bytes);
    let lower: String = text
        .chars()
        .map(|ch| {
            if ch == '\\' {
                '/'
            } else {
                ch.to_ascii_lowercase()
            }
        })
        .collect();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find(PREFIX) {
        let after = &rest[pos + PREFIX.len()..];
        let end = after
            .find(|ch: char| ch == '/' || ch.is_whitespace() || matches!(ch, '"' | '{' | '}' | ';'))
            .unwrap_or(after.len());
        let candidate = &after[..end];
        if !candidate.is_empty() && candidate != "." && candidate != ".." {
            out.insert(candidate.to_string());
        }
        rest = &after[end..];
    }
}

/// Scans a loaded [`PakSet`] for valid Quake III player skins.
///
/// Discovers candidate model directories from built-in Quake III rosters plus
/// `scripts/bots.txt`, `scripts/*.bot`, and `scripts/*.shader` inside `paks`,
/// lists `.tga` and `.jpg` icons in each `models/players/<model>` directory,
/// and delegates normalization, filtering, and deterministic sorting to
/// [`scan_player_models_from_paths`].
pub fn scan_player_models_from_pak(paks: &PakSet, filter: TeamSkinFilter) -> Vec<PlayerModelEntry> {
    let mut candidate_dirs: BTreeSet<String> = KNOWN_Q3A_PLAYER_MODELS
        .iter()
        .map(|name| (*name).to_string())
        .collect();

    if let Ok(Some(bytes)) = paks.read_file("scripts/bots.txt") {
        collect_model_dirs_from_bot_script(&bytes, &mut candidate_dirs);
    }
    for bot_file in paks.file_list("scripts", ".bot") {
        let path = format!("scripts/{bot_file}");
        if let Ok(Some(bytes)) = paks.read_file(&path) {
            collect_model_dirs_from_bot_script(&bytes, &mut candidate_dirs);
        }
    }
    for shader_file in paks.file_list("scripts", ".shader") {
        let path = format!("scripts/{shader_file}");
        if let Ok(Some(bytes)) = paks.read_file(&path) {
            collect_model_dirs_from_shader(&bytes, &mut candidate_dirs);
        }
    }

    let mut discovered_paths: Vec<String> = Vec::new();
    for dir in &candidate_dirs {
        let folder = format!("models/players/{dir}");
        for ext in [".tga", ".jpg"] {
            for file in paks.file_list(&folder, ext) {
                discovered_paths.push(format!("{folder}/{file}"));
            }
        }
    }

    let path_refs: Vec<&str> = discovered_paths.iter().map(String::as_str).collect();
    scan_player_models_from_paths(&path_refs, filter)
}

/// Paginated 4x4 grid browser state for `ui_playermodel.c`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerModelMenuState {
    models: Vec<PlayerModelEntry>,
    page: usize,
    selected_index: Option<usize>,
}

impl PlayerModelMenuState {
    /// Creates a player model browser initialized at page 0 with the first model selected.
    pub fn new(models: Vec<PlayerModelEntry>) -> Self {
        let selected_index = if models.is_empty() { None } else { Some(0) };
        Self {
            models,
            page: 0,
            selected_index,
        }
    }

    /// Scans `paks` with `filter` and builds a browser state from the discovered models.
    pub fn from_pak(paks: &PakSet, filter: TeamSkinFilter) -> Self {
        Self::new(scan_player_models_from_pak(paks, filter))
    }

    /// Returns all available player model entries in deterministic display order.
    pub fn models(&self) -> &[PlayerModelEntry] {
        &self.models
    }

    /// Returns total number of 4x4 pages (`0` when no models exist).
    pub fn page_count(&self) -> usize {
        self.models.len().div_ceil(MAX_MODELSPERPAGE)
    }

    /// Returns the zero-based current page index.
    pub const fn current_page(&self) -> usize {
        self.page
    }

    /// Returns the slice of up to [`MAX_MODELSPERPAGE`] entries visible on the current page.
    pub fn current_page_entries(&self) -> &[PlayerModelEntry] {
        let start = self.page.saturating_mul(MAX_MODELSPERPAGE);
        if start >= self.models.len() {
            return &[];
        }
        let end = start
            .saturating_add(MAX_MODELSPERPAGE)
            .min(self.models.len());
        &self.models[start..end]
    }

    /// Returns `true` if a previous page exists.
    pub const fn has_prev_page(&self) -> bool {
        self.page > 0
    }

    /// Returns `true` if a subsequent page exists.
    pub fn has_next_page(&self) -> bool {
        self.page.saturating_add(1) < self.page_count()
    }

    /// Advances to the previous page if possible, returning `true` when changed.
    pub const fn prev_page(&mut self) -> bool {
        if self.page > 0 {
            self.page -= 1;
            true
        } else {
            false
        }
    }

    /// Advances to the next page if possible, returning `true` when changed.
    pub fn next_page(&mut self) -> bool {
        if self.has_next_page() {
            self.page += 1;
            true
        } else {
            false
        }
    }

    /// Jumps directly to `page` when within `0..self.page_count()`.
    pub fn set_page(&mut self, page: usize) -> bool {
        if page < self.page_count() {
            self.page = page;
            true
        } else {
            false
        }
    }

    /// Returns the global index of the currently selected entry, if any.
    pub const fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    /// Returns the currently selected [`PlayerModelEntry`], if any.
    pub fn selected(&self) -> Option<&PlayerModelEntry> {
        self.selected_index.and_then(|idx| self.models.get(idx))
    }

    /// Returns the `0..MAX_MODELSPERPAGE` slot on the current page if the selection
    /// resides on `self.current_page()`.
    pub const fn selected_slot_on_current_page(&self) -> Option<usize> {
        let Some(index) = self.selected_index else {
            return None;
        };
        if index / MAX_MODELSPERPAGE == self.page {
            Some(index % MAX_MODELSPERPAGE)
        } else {
            None
        }
    }

    /// Selects a global model index and synchronizes the active page to it.
    pub fn select_index(&mut self, index: usize) -> bool {
        if index < self.models.len() {
            self.selected_index = Some(index);
            self.page = index / MAX_MODELSPERPAGE;
            true
        } else {
            false
        }
    }

    /// Selects a 4x4 grid slot (`0..MAX_MODELSPERPAGE`) on the active page.
    pub fn select_grid_slot(&mut self, slot: usize) -> bool {
        if slot >= MAX_MODELSPERPAGE {
            return false;
        }
        let global = self
            .page
            .saturating_mul(MAX_MODELSPERPAGE)
            .saturating_add(slot);
        if global < self.models.len() {
            self.selected_index = Some(global);
            true
        } else {
            false
        }
    }

    /// Selects the entry matching a Quake III `model` cvar value (case-insensitive).
    ///
    /// Matches `PlayerModel_SetMenuItems`: when `cvar` contains no `'/'` (or ends
    /// with `'/'`), `"/default"` is assumed before lookup. When found, both the
    /// selected index and active page are updated.
    pub fn select_by_cvar_model(&mut self, cvar: &str) -> bool {
        let trimmed = cvar.trim().trim_matches('"');
        if trimmed.is_empty() {
            return false;
        }
        let normalized: String = trimmed
            .chars()
            .map(|ch| if ch == '\\' { '/' } else { ch })
            .collect();
        let target = if let Some((model, skin)) = normalized.split_once('/') {
            if skin.is_empty() {
                format!("{model}/default")
            } else {
                normalized
            }
        } else {
            format!("{normalized}/default")
        };

        if let Some(index) = self
            .models
            .iter()
            .position(|entry| entry.display_id.eq_ignore_ascii_case(&target))
        {
            self.selected_index = Some(index);
            self.page = index / MAX_MODELSPERPAGE;
            true
        } else {
            false
        }
    }

    /// Emits console commands applying the selected model (`PlayerModel_SaveChanges`).
    ///
    /// Emits `set model`, `set headmodel`, `set team_model`, and `set team_headmodel`
    /// with the selected `"<model>/<skin>"`, or an empty list if nothing is selected.
    pub fn apply_commands(&self) -> Vec<String> {
        let Some(entry) = self.selected() else {
            return Vec::new();
        };
        vec![
            format!("set model \"{}\"", entry.display_id),
            format!("set headmodel \"{}\"", entry.display_id),
            format!("set team_model \"{}\"", entry.display_id),
            format!("set team_headmodel \"{}\"", entry.display_id),
        ]
    }
}

// =============================================================================
// 2. Key Binding & Controls Config (`ui_controls2.c`)
// =============================================================================

/// Tabbed control category in `ui_controls2.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ControlSection {
    /// Looking, mouse, and view controls (`C_LOOKING` / `"LOOK"`).
    Look,
    /// Movement controls (`C_MOVEMENT` / `"MOVE"`).
    #[default]
    Move,
    /// Weapon selection and attack controls (`C_WEAPONS` / `"SHOOT"`).
    Shoot,
    /// Scoreboard, chat, gestures, and menu controls (`C_MISC` / `"MISC"`).
    Misc,
}

/// One bindable Quake III Arena action from `g_bindings[]` in `ui_controls2.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlBinding {
    /// Console command bound to the key (e.g. `"+forward"`, `"weapon 5"`).
    pub command: &'static str,
    /// Human-readable menu label (e.g. `"walk forward"`, `"rocket launcher"`).
    pub label: &'static str,
    /// Controls menu tab containing this action.
    pub section: ControlSection,
    /// Primary default key code from `g_bindings`, or [`K_UNBOUND`] (`-1`).
    pub default_key1: i32,
    /// Secondary default key code from `g_bindings`, or [`K_UNBOUND`] (`-1`).
    pub default_key2: i32,
    /// Currently bound primary key code, if assigned.
    pub bound_key1: Option<i32>,
    /// Currently bound secondary key code, if assigned.
    pub bound_key2: Option<i32>,
}

const fn default_key_opt(key: i32) -> Option<i32> {
    if key >= 0 { Some(key) } else { None }
}

const fn binding_def(
    command: &'static str,
    label: &'static str,
    section: ControlSection,
    default_key1: i32,
    default_key2: i32,
) -> ControlBinding {
    ControlBinding {
        command,
        label,
        section,
        default_key1,
        default_key2,
        bound_key1: default_key_opt(default_key1),
        bound_key2: default_key_opt(default_key2),
    }
}

const fn ascii_key(byte: u8) -> i32 {
    i32::from_be_bytes([0, 0, 0, byte])
}

/// Authentic Quake III Arena `g_bindings[]` table from `code/q3_ui/ui_controls2.c`.
const DEFAULT_BINDINGS: [ControlBinding; 35] = [
    binding_def(
        "+scores",
        "show scores",
        ControlSection::Misc,
        K_TAB,
        K_UNBOUND,
    ),
    binding_def(
        "+button2",
        "use item",
        ControlSection::Misc,
        K_ENTER,
        K_UNBOUND,
    ),
    binding_def(
        "+speed",
        "run / walk",
        ControlSection::Move,
        K_SHIFT,
        K_UNBOUND,
    ),
    binding_def(
        "+forward",
        "walk forward",
        ControlSection::Move,
        K_UPARROW,
        K_UNBOUND,
    ),
    binding_def(
        "+back",
        "backpedal",
        ControlSection::Move,
        K_DOWNARROW,
        K_UNBOUND,
    ),
    binding_def(
        "+moveleft",
        "step left",
        ControlSection::Move,
        ascii_key(b','),
        K_UNBOUND,
    ),
    binding_def(
        "+moveright",
        "step right",
        ControlSection::Move,
        ascii_key(b'.'),
        K_UNBOUND,
    ),
    binding_def(
        "+moveup",
        "up / jump",
        ControlSection::Move,
        K_SPACE,
        K_UNBOUND,
    ),
    binding_def(
        "+movedown",
        "down / crouch",
        ControlSection::Move,
        ascii_key(b'c'),
        K_UNBOUND,
    ),
    binding_def(
        "+left",
        "turn left",
        ControlSection::Move,
        K_LEFTARROW,
        K_UNBOUND,
    ),
    binding_def(
        "+right",
        "turn right",
        ControlSection::Move,
        K_RIGHTARROW,
        K_UNBOUND,
    ),
    binding_def(
        "+strafe",
        "sidestep / turn",
        ControlSection::Move,
        K_ALT,
        K_UNBOUND,
    ),
    binding_def(
        "+lookup",
        "look up",
        ControlSection::Look,
        K_PGDN,
        K_UNBOUND,
    ),
    binding_def(
        "+lookdown",
        "look down",
        ControlSection::Look,
        K_DEL,
        K_UNBOUND,
    ),
    binding_def(
        "+mlook",
        "mouse look",
        ControlSection::Look,
        ascii_key(b'/'),
        K_UNBOUND,
    ),
    binding_def(
        "centerview",
        "center view",
        ControlSection::Look,
        K_END,
        K_UNBOUND,
    ),
    binding_def(
        "+zoom",
        "zoom view",
        ControlSection::Look,
        K_UNBOUND,
        K_UNBOUND,
    ),
    binding_def(
        "weapon 1",
        "gauntlet",
        ControlSection::Shoot,
        ascii_key(b'1'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 2",
        "machinegun",
        ControlSection::Shoot,
        ascii_key(b'2'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 3",
        "shotgun",
        ControlSection::Shoot,
        ascii_key(b'3'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 4",
        "grenade launcher",
        ControlSection::Shoot,
        ascii_key(b'4'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 5",
        "rocket launcher",
        ControlSection::Shoot,
        ascii_key(b'5'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 6",
        "lightning",
        ControlSection::Shoot,
        ascii_key(b'6'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 7",
        "railgun",
        ControlSection::Shoot,
        ascii_key(b'7'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 8",
        "plasma gun",
        ControlSection::Shoot,
        ascii_key(b'8'),
        K_UNBOUND,
    ),
    binding_def(
        "weapon 9",
        "BFG",
        ControlSection::Shoot,
        ascii_key(b'9'),
        K_UNBOUND,
    ),
    binding_def(
        "+attack",
        "attack",
        ControlSection::Shoot,
        K_CTRL,
        K_UNBOUND,
    ),
    binding_def(
        "weapprev",
        "prev weapon",
        ControlSection::Shoot,
        ascii_key(b'['),
        K_UNBOUND,
    ),
    binding_def(
        "weapnext",
        "next weapon",
        ControlSection::Shoot,
        ascii_key(b']'),
        K_UNBOUND,
    ),
    binding_def(
        "+button3",
        "gesture",
        ControlSection::Misc,
        K_MOUSE3,
        K_UNBOUND,
    ),
    binding_def(
        "messagemode",
        "chat",
        ControlSection::Misc,
        ascii_key(b't'),
        K_UNBOUND,
    ),
    binding_def(
        "messagemode2",
        "chat - team",
        ControlSection::Misc,
        K_UNBOUND,
        K_UNBOUND,
    ),
    binding_def(
        "messagemode3",
        "chat - target",
        ControlSection::Misc,
        K_UNBOUND,
        K_UNBOUND,
    ),
    binding_def(
        "messagemode4",
        "chat - attacker",
        ControlSection::Misc,
        K_UNBOUND,
        K_UNBOUND,
    ),
    binding_def(
        "togglemenu",
        "toggle menu",
        ControlSection::Misc,
        K_ESCAPE,
        K_UNBOUND,
    ),
];

/// Formats a Quake III key number into its canonical `bind` token (`Key_KeynumToString`).
pub fn keynum_to_string(keynum: i32) -> String {
    if keynum == K_UNBOUND {
        return "<KEY NOT FOUND>".to_string();
    }
    if !(0..MAX_KEYS).contains(&keynum) {
        return "<OUT OF RANGE>".to_string();
    }
    if keynum == i32::from(b';') {
        return "SEMICOLON".to_string();
    }
    if (33..127).contains(&keynum)
        && keynum != i32::from(b'"')
        && let Ok(byte) = u8::try_from(keynum)
    {
        return char::from(byte).to_string();
    }

    match keynum {
        K_TAB => "TAB".to_string(),
        K_ENTER => "ENTER".to_string(),
        K_ESCAPE => "ESCAPE".to_string(),
        K_SPACE => "SPACE".to_string(),
        K_BACKSPACE => "BACKSPACE".to_string(),
        K_COMMAND => "COMMAND".to_string(),
        K_CAPSLOCK => "CAPSLOCK".to_string(),
        K_POWER => "POWER".to_string(),
        K_PAUSE => "PAUSE".to_string(),
        K_UPARROW => "UPARROW".to_string(),
        K_DOWNARROW => "DOWNARROW".to_string(),
        K_LEFTARROW => "LEFTARROW".to_string(),
        K_RIGHTARROW => "RIGHTARROW".to_string(),
        K_ALT => "ALT".to_string(),
        K_CTRL => "CTRL".to_string(),
        K_SHIFT => "SHIFT".to_string(),
        K_INS => "INS".to_string(),
        K_DEL => "DEL".to_string(),
        K_PGDN => "PGDN".to_string(),
        K_PGUP => "PGUP".to_string(),
        K_HOME => "HOME".to_string(),
        K_END => "END".to_string(),
        K_F1..=K_F15 => format!("F{}", keynum - K_F1 + 1),
        K_KP_HOME => "KP_HOME".to_string(),
        K_KP_UPARROW => "KP_UPARROW".to_string(),
        K_KP_PGUP => "KP_PGUP".to_string(),
        K_KP_LEFTARROW => "KP_LEFTARROW".to_string(),
        K_KP_5 => "KP_5".to_string(),
        K_KP_RIGHTARROW => "KP_RIGHTARROW".to_string(),
        K_KP_END => "KP_END".to_string(),
        K_KP_DOWNARROW => "KP_DOWNARROW".to_string(),
        K_KP_PGDN => "KP_PGDN".to_string(),
        K_KP_ENTER => "KP_ENTER".to_string(),
        K_KP_INS => "KP_INS".to_string(),
        K_KP_DEL => "KP_DEL".to_string(),
        K_KP_SLASH => "KP_SLASH".to_string(),
        K_KP_MINUS => "KP_MINUS".to_string(),
        K_KP_PLUS => "KP_PLUS".to_string(),
        K_KP_NUMLOCK => "KP_NUMLOCK".to_string(),
        K_KP_STAR => "KP_STAR".to_string(),
        K_KP_EQUALS => "KP_EQUALS".to_string(),
        K_MOUSE1 => "MOUSE1".to_string(),
        K_MOUSE2 => "MOUSE2".to_string(),
        K_MOUSE3 => "MOUSE3".to_string(),
        K_MOUSE4 => "MOUSE4".to_string(),
        K_MOUSE5 => "MOUSE5".to_string(),
        K_MWHEELDOWN => "MWHEELDOWN".to_string(),
        K_MWHEELUP => "MWHEELUP".to_string(),
        K_JOY1..=K_JOY32 => format!("JOY{}", keynum - K_JOY1 + 1),
        K_AUX1..=K_AUX16 => format!("AUX{}", keynum - K_AUX1 + 1),
        _ => format!("0x{keynum:02x}"),
    }
}

/// Interactive controls menu state ported from `code/q3_ui/ui_controls2.c`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlsMenuState {
    /// Currently selected section tab (`Look`, `Move`, `Shoot`, or `Misc`).
    pub active_section: ControlSection,
    /// Editable list of Quake III Arena action key bindings.
    pub bindings: Vec<ControlBinding>,
}

impl Default for ControlsMenuState {
    fn default() -> Self {
        Self::new()
    }
}

impl ControlsMenuState {
    /// Initializes controls state with the authentic Quake III `g_bindings` table.
    pub fn new() -> Self {
        Self {
            active_section: ControlSection::Move,
            bindings: DEFAULT_BINDINGS.to_vec(),
        }
    }

    /// Returns all control bindings in `g_bindings` order.
    pub fn bindings(&self) -> &[ControlBinding] {
        &self.bindings
    }

    /// Returns references to all bindings belonging to `section`.
    pub fn bindings_in_section(&self, section: ControlSection) -> Vec<&ControlBinding> {
        self.bindings
            .iter()
            .filter(|binding| binding.section == section)
            .collect()
    }

    /// Looks up a binding by its console command (case-insensitive).
    pub fn find_binding(&self, command: &str) -> Option<&ControlBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.command.eq_ignore_ascii_case(command))
    }

    /// Looks up the binding currently assigned to `key`, if any.
    pub fn find_binding_by_key(&self, key: i32) -> Option<&ControlBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.bound_key1 == Some(key) || binding.bound_key2 == Some(key))
    }

    /// Removes `key` from whichever action currently holds it, shifting any
    /// secondary binding into the primary slot (`Controls_MenuKey`).
    pub fn unbind_key(&mut self, key: i32) -> bool {
        let mut removed = false;
        for binding in &mut self.bindings {
            if binding.bound_key2 == Some(key) {
                binding.bound_key2 = None;
                removed = true;
            }
            if binding.bound_key1 == Some(key) {
                binding.bound_key1 = binding.bound_key2;
                binding.bound_key2 = None;
                removed = true;
            }
        }
        removed
    }

    /// Clears both key slots on `command`, returning `true` if `command` exists.
    pub fn clear_binding(&mut self, command: &str) -> bool {
        let Some(binding) = self
            .bindings
            .iter_mut()
            .find(|binding| binding.command.eq_ignore_ascii_case(command))
        else {
            return false;
        };
        binding.bound_key1 = None;
        binding.bound_key2 = None;
        true
    }

    /// Binds `key` to `command` following `Controls_MenuKey` conflict and dual-slot rules.
    ///
    /// First unbinds `key` from any other action (promoting that action's secondary
    /// key to primary when its primary key was taken). On `command`, fills
    /// `bound_key1`, then `bound_key2`, or replaces both slots with `Some(key)` once
    /// both slots are occupied. Returns `false` without mutating state when
    /// `command` is unknown or `key` is outside `0..MAX_KEYS`.
    pub fn bind_key(&mut self, command: &str, key: i32) -> bool {
        if !(0..MAX_KEYS).contains(&key) {
            return false;
        }
        let Some(target_idx) = self
            .bindings
            .iter()
            .position(|binding| binding.command.eq_ignore_ascii_case(command))
        else {
            return false;
        };

        self.unbind_key(key);

        if let Some(binding) = self.bindings.get_mut(target_idx) {
            if binding.bound_key1.is_none() {
                binding.bound_key1 = Some(key);
            } else if binding.bound_key1 != Some(key) && binding.bound_key2.is_none() {
                binding.bound_key2 = Some(key);
            } else {
                binding.bound_key1 = Some(key);
                binding.bound_key2 = None;
            }
            true
        } else {
            false
        }
    }

    /// Restores every binding to its authentic `g_bindings` default keys (`Controls_SetDefaults`).
    pub fn reset_defaults(&mut self) {
        for binding in &mut self.bindings {
            binding.bound_key1 = default_key_opt(binding.default_key1);
            binding.bound_key2 = default_key_opt(binding.default_key2);
        }
    }

    /// Exports all active bindings as `bind <key> "<cmd>"` console commands.
    pub fn export_bind_commands(&self) -> Vec<String> {
        let mut commands = Vec::new();
        for binding in &self.bindings {
            if let Some(key1) = binding.bound_key1 {
                commands.push(format!(
                    "bind {} \"{}\"",
                    keynum_to_string(key1),
                    binding.command
                ));
                if let Some(key2) = binding.bound_key2 {
                    commands.push(format!(
                        "bind {} \"{}\"",
                        keynum_to_string(key2),
                        binding.command
                    ));
                }
            }
        }
        commands
    }
}

// =============================================================================
// 3. Video / Graphics Settings (`ui_video.c`)
// =============================================================================

/// Graphics preset template from `s_ivo_templates` in `ui_video.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GraphicsTemplate {
    /// `"High Quality"` (`s_ivo_templates[1]`: 800x600, 32-bit, trilinear).
    HighQuality,
    /// `"Normal"` (`s_ivo_templates[2]`: 640x480, default depth, bilinear).
    #[default]
    Normal,
    /// `"Fast"` (`s_ivo_templates[3]`: 512x384, 16-bit, low geometry, lightmap).
    Fast,
    /// `"Fastest"` (`s_ivo_templates[4]`: 512x384, 16-bit, low geometry, vertex lighting).
    Fastest,
    /// `"Custom"` (`s_ivo_templates[5]` or any user-customized combination).
    Custom,
}

/// Color or texture bit-depth option (`Default`, `16 bit`, `32 bit`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureQuality {
    /// Use desktop/driver default bit depth (`0`).
    #[default]
    Default,
    /// Force 16-bit color or textures (`16`).
    Bits16,
    /// Force 32-bit color or textures (`32`).
    Bits32,
}

impl TextureQuality {
    /// Returns the cvar integer (`0`, `16`, or `32`) for `r_texturebits` / `r_colorbits`.
    pub const fn as_bits(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::Bits16 => 16,
            Self::Bits32 => 32,
        }
    }
}

/// Geometric detail preset mapping to `r_lodbias` and `r_subdivisions`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GeometryDetail {
    /// Low geometry (`r_lodbias 1`, `r_subdivisions 20`).
    Low,
    /// Medium geometry (`r_lodbias 1`, `r_subdivisions 12`).
    #[default]
    Medium,
    /// High geometry (`r_lodbias 0`, `r_subdivisions 4`).
    High,
}

/// World lighting mode mapping to `r_vertexLight`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LightingMode {
    /// Standard lightmap lighting (`r_vertexLight 0`).
    #[default]
    Lightmap,
    /// Vertex-only lighting (`r_vertexLight 1`).
    Vertex,
}

/// Texture mipmap filtering mode mapping to `r_textureMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureFilter {
    /// Bilinear filtering (`GL_LINEAR_MIPMAP_NEAREST`).
    #[default]
    Bilinear,
    /// Trilinear filtering (`GL_LINEAR_MIPMAP_LINEAR`).
    Trilinear,
}

/// Graphics and video configuration state from `ui_video.c` and `ui_display.c`.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoSettings {
    /// Active or detected preset template.
    pub template: GraphicsTemplate,
    /// Video mode index (`r_mode`, indexing [`BUILTIN_RESOLUTIONS`]).
    pub mode: i32,
    /// Framebuffer color bit depth (`r_colorbits`, `r_depthbits`, `r_stencilbits`).
    pub color_depth: TextureQuality,
    /// Fullscreen toggle (`r_fullscreen`).
    pub fullscreen: ToggleState,
    /// World lighting mode (`r_vertexLight`).
    pub lighting: LightingMode,
    /// Curve subdivision and mesh LOD preset (`r_lodbias`, `r_subdivisions`).
    pub geometry: GeometryDetail,
    /// Texture detail slider in `0..=3` (`r_picmip = 3 - texture_detail`).
    pub texture_detail: u8,
    /// Texture bit depth (`r_texturebits`).
    pub texture_bits: TextureQuality,
    /// Texture mipmap filter (`r_textureMode`).
    pub filter: TextureFilter,
    /// Display brightness gamma (`r_gamma`, clamped to `0.5..=2.0`).
    pub gamma: f32,
    /// OpenGL extensions toggle (`r_allowExtensions`).
    pub extensions: ToggleState,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self::from_template(GraphicsTemplate::Normal)
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_nan() {
        fallback
    } else {
        value.clamp(min, max)
    }
}

impl VideoSettings {
    /// Constructs video settings matching a `s_ivo_templates` preset in `ui_video.c`.
    pub const fn from_template(template: GraphicsTemplate) -> Self {
        match template {
            GraphicsTemplate::HighQuality => Self {
                template,
                mode: 4,
                color_depth: TextureQuality::Bits32,
                fullscreen: ToggleState::On,
                lighting: LightingMode::Lightmap,
                geometry: GeometryDetail::Medium,
                texture_detail: 2,
                texture_bits: TextureQuality::Bits32,
                filter: TextureFilter::Trilinear,
                gamma: DEFAULT_GAMMA,
                extensions: ToggleState::On,
            },
            GraphicsTemplate::Normal => Self {
                template,
                mode: 3,
                color_depth: TextureQuality::Default,
                fullscreen: ToggleState::On,
                lighting: LightingMode::Lightmap,
                geometry: GeometryDetail::Medium,
                texture_detail: 2,
                texture_bits: TextureQuality::Default,
                filter: TextureFilter::Bilinear,
                gamma: DEFAULT_GAMMA,
                extensions: ToggleState::On,
            },
            GraphicsTemplate::Fast => Self {
                template,
                mode: 2,
                color_depth: TextureQuality::Bits16,
                fullscreen: ToggleState::On,
                lighting: LightingMode::Lightmap,
                geometry: GeometryDetail::Low,
                texture_detail: 1,
                texture_bits: TextureQuality::Default,
                filter: TextureFilter::Bilinear,
                gamma: DEFAULT_GAMMA,
                extensions: ToggleState::On,
            },
            GraphicsTemplate::Fastest => Self {
                template,
                mode: 2,
                color_depth: TextureQuality::Bits16,
                fullscreen: ToggleState::On,
                lighting: LightingMode::Vertex,
                geometry: GeometryDetail::Low,
                texture_detail: 1,
                texture_bits: TextureQuality::Default,
                filter: TextureFilter::Bilinear,
                gamma: DEFAULT_GAMMA,
                extensions: ToggleState::On,
            },
            GraphicsTemplate::Custom => Self {
                template,
                mode: 3,
                color_depth: TextureQuality::Default,
                fullscreen: ToggleState::On,
                lighting: LightingMode::Lightmap,
                geometry: GeometryDetail::Medium,
                texture_detail: 1,
                texture_bits: TextureQuality::Default,
                filter: TextureFilter::Bilinear,
                gamma: DEFAULT_GAMMA,
                extensions: ToggleState::On,
            },
        }
    }

    /// Checks whether the current fields match a built-in preset (`GraphicsOptions_CheckConfig`).
    ///
    /// Returns [`GraphicsTemplate::Custom`] if any preset-governed setting differs
    /// from the four built-in templates.
    pub fn detect_template(&self) -> GraphicsTemplate {
        const PRESETS: [GraphicsTemplate; 4] = [
            GraphicsTemplate::HighQuality,
            GraphicsTemplate::Normal,
            GraphicsTemplate::Fast,
            GraphicsTemplate::Fastest,
        ];
        for preset in PRESETS {
            let expected = Self::from_template(preset);
            if self.mode == expected.mode
                && self.color_depth == expected.color_depth
                && self.fullscreen == expected.fullscreen
                && self.lighting == expected.lighting
                && self.geometry == expected.geometry
                && self.texture_detail == expected.texture_detail
                && self.texture_bits == expected.texture_bits
                && self.filter == expected.filter
                && self.extensions == expected.extensions
            {
                return preset;
            }
        }
        GraphicsTemplate::Custom
    }

    /// Recomputes and stores `self.template` from [`Self::detect_template`].
    pub fn refresh_template(&mut self) -> GraphicsTemplate {
        self.template = self.detect_template();
        self.template
    }

    /// Returns the built-in resolution string (e.g. `"800x600"`) for `self.mode`, if valid.
    pub fn resolution_label(&self) -> Option<&'static str> {
        let index = usize::try_from(self.mode).ok()?;
        BUILTIN_RESOLUTIONS.get(index).copied()
    }

    /// Emits console commands applying all video cvars followed by `vid_restart`
    /// (`GraphicsOptions_ApplyChanges` in `ui_video.c`).
    pub fn to_cvar_commands(&self) -> Vec<String> {
        let detail = self.texture_detail.min(MAX_TEXTURE_DETAIL);
        let picmip = MAX_TEXTURE_DETAIL - detail;
        let gamma = clamp_finite(self.gamma, MIN_GAMMA, MAX_GAMMA, DEFAULT_GAMMA);

        let mut cmds = vec![
            format!("set r_texturebits \"{}\"", self.texture_bits.as_bits()),
            format!("set r_picmip \"{picmip}\""),
            format!(
                "set r_allowExtensions \"{}\"",
                self.extensions.as_cvar_int()
            ),
            format!("set r_mode \"{}\"", self.mode),
            format!("set r_fullscreen \"{}\"", self.fullscreen.as_cvar_int()),
        ];

        match self.color_depth {
            TextureQuality::Default => {
                cmds.push("set r_colorbits \"0\"".to_string());
                cmds.push("set r_depthbits \"0\"".to_string());
                cmds.push("reset r_stencilbits".to_string());
            }
            TextureQuality::Bits16 => {
                cmds.push("set r_colorbits \"16\"".to_string());
                cmds.push("set r_depthbits \"16\"".to_string());
                cmds.push("set r_stencilbits \"0\"".to_string());
            }
            TextureQuality::Bits32 => {
                cmds.push("set r_colorbits \"32\"".to_string());
                cmds.push("set r_depthbits \"24\"".to_string());
                cmds.push("set r_stencilbits \"8\"".to_string());
            }
        }

        let vertex_light = match self.lighting {
            LightingMode::Lightmap => 0,
            LightingMode::Vertex => 1,
        };
        cmds.push(format!("set r_vertexLight \"{vertex_light}\""));

        let (lodbias, subdivisions) = match self.geometry {
            GeometryDetail::High => (0, 4),
            GeometryDetail::Medium => (1, 12),
            GeometryDetail::Low => (1, 20),
        };
        cmds.push(format!("set r_lodbias \"{lodbias}\""));
        cmds.push(format!("set r_subdivisions \"{subdivisions}\""));

        let texture_mode = match self.filter {
            TextureFilter::Bilinear => "GL_LINEAR_MIPMAP_NEAREST",
            TextureFilter::Trilinear => "GL_LINEAR_MIPMAP_LINEAR",
        };
        cmds.push(format!("set r_textureMode \"{texture_mode}\""));
        cmds.push(format!("set r_gamma \"{gamma:.2}\""));
        cmds.push("vid_restart".to_string());
        cmds
    }
}

// =============================================================================
// 4. Sound & Gameplay Preferences (`ui_sound.c`, `ui_preferences.c`)
// =============================================================================

/// Sound output sample rate preset from `ui_sound.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SoundQuality {
    /// Low quality (`11025` Hz).
    Low,
    /// Medium quality (`22050` Hz, Quake III default represented by `s_sdlSpeed 0`).
    #[default]
    Medium,
    /// High quality (`44100` Hz).
    High,
}

impl SoundQuality {
    /// Returns the audio mixing sample rate in Hz (`11025`, `22050`, or `44100`).
    pub const fn sample_rate_hz(self) -> u32 {
        match self {
            Self::Low => 11_025,
            Self::Medium => DEFAULT_SDL_SND_SPEED,
            Self::High => 44_100,
        }
    }

    /// Returns the `s_sdlSpeed` cvar integer (`0` for the default 22050 Hz rate).
    pub const fn sdl_speed_cvar(self) -> u32 {
        match self {
            Self::Low => 11_025,
            Self::Medium => 0,
            Self::High => 44_100,
        }
    }

    /// Maps an `s_sdlSpeed` cvar value back to a [`SoundQuality`] preset (`UI_SoundOptionsMenu_Init`).
    pub const fn from_sdl_speed(speed: i32) -> Self {
        let effective = if speed <= 0 { 22_050 } else { speed };
        if effective <= 11_025 {
            Self::Low
        } else if effective <= 22_050 {
            Self::Medium
        } else {
            Self::High
        }
    }
}

/// Sound options menu state ported from `code/q3_ui/ui_sound.c`.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundSettings {
    /// Sound effects volume (`s_volume`, clamped to `0.0..=1.0`).
    pub effects_volume: f32,
    /// Background music volume (`s_musicvolume`, clamped to `0.0..=1.0`).
    pub music_volume: f32,
    /// SDL audio sample rate quality preset (`s_sdlSpeed`).
    pub quality: SoundQuality,
    /// Doppler pitch-shift effect toggle (`s_doppler`).
    pub doppler: ToggleState,
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            effects_volume: 0.8,
            music_volume: 0.25,
            quality: SoundQuality::Medium,
            doppler: ToggleState::On,
        }
    }
}

impl SoundSettings {
    /// Returns a copy with `effects_volume` and `music_volume` clamped to `0.0..=1.0`.
    #[must_use]
    pub fn clamped(&self) -> Self {
        Self {
            effects_volume: clamp_finite(self.effects_volume, 0.0, 1.0, 0.0),
            music_volume: clamp_finite(self.music_volume, 0.0, 1.0, 0.0),
            quality: self.quality,
            doppler: self.doppler,
        }
    }

    /// Emits console commands applying sound cvars and `snd_restart` (`UI_SoundOptionsMenu_Event`).
    pub fn to_cvar_commands(&self) -> Vec<String> {
        let clamped = self.clamped();
        vec![
            format!("set s_volume \"{:.2}\"", clamped.effects_volume),
            format!("set s_musicvolume \"{:.2}\"", clamped.music_volume),
            format!("set s_sdlSpeed \"{}\"", clamped.quality.sdl_speed_cvar()),
            format!("set s_doppler \"{}\"", clamped.doppler.as_cvar_int()),
            "snd_restart".to_string(),
        ]
    }
}

/// Gameplay options state ported from `code/q3_ui/ui_preferences.c`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GamePreferences {
    /// Crosshair index (`cg_drawCrosshair`, clamped to `0..NUM_CROSSHAIRS`).
    pub crosshair: usize,
    /// Draw 2D sprites instead of 3D pickups (`cg_simpleItems`).
    pub simple_items: ToggleState,
    /// Render full-detail skyboxes (`r_fastsky` is inverted: `On` -> `0`, `Off` -> `1`).
    pub high_quality_sky: ToggleState,
    /// Dynamic point lighting toggle (`r_dynamiclight`).
    pub dynamic_lights: ToggleState,
    /// Weapon impact decals on walls (`cg_marks`).
    pub wall_marks: ToggleState,
    /// Ejecting shell casings toggle (`cg_brassTime`: `On` -> `2500`, `Off` -> `0`).
    pub brass_time: ToggleState,
    /// Call `glFinish` after every frame (`r_finish`).
    pub sync_every_frame: ToggleState,
    /// Force all players to use the local player's model (`cg_forcemodel`).
    pub force_player_models: ToggleState,
    /// Draw HUD team overlay (`cg_drawTeamOverlay`).
    pub draw_team_overlay: ToggleState,
    /// Allow automatic pk3 downloads (`cl_allowDownload` and `sv_allowDownload`).
    pub allow_download: ToggleState,
}

impl Default for GamePreferences {
    fn default() -> Self {
        Self {
            crosshair: 4,
            simple_items: ToggleState::Off,
            high_quality_sky: ToggleState::On,
            dynamic_lights: ToggleState::On,
            wall_marks: ToggleState::On,
            brass_time: ToggleState::On,
            sync_every_frame: ToggleState::Off,
            force_player_models: ToggleState::Off,
            draw_team_overlay: ToggleState::Off,
            allow_download: ToggleState::Off,
        }
    }
}

impl GamePreferences {
    /// Returns a copy with `crosshair` clamped into `0..NUM_CROSSHAIRS`.
    #[must_use]
    pub fn clamped(&self) -> Self {
        Self {
            crosshair: self.crosshair.min(NUM_CROSSHAIRS - 1),
            ..self.clone()
        }
    }

    /// Emits console commands applying all gameplay preference cvars (`Preferences_Event`).
    pub fn to_cvar_commands(&self) -> Vec<String> {
        let clamped = self.clamped();
        let fast_sky = match clamped.high_quality_sky {
            ToggleState::On => 0,
            ToggleState::Off => 1,
        };
        let brass_ms = match clamped.brass_time {
            ToggleState::On => DEFAULT_BRASS_TIME_MS,
            ToggleState::Off => 0,
        };
        let download = clamped.allow_download.as_cvar_int();

        vec![
            format!("set cg_drawCrosshair \"{}\"", clamped.crosshair),
            format!(
                "set cg_simpleItems \"{}\"",
                clamped.simple_items.as_cvar_int()
            ),
            format!("set r_fastsky \"{fast_sky}\""),
            format!(
                "set r_dynamiclight \"{}\"",
                clamped.dynamic_lights.as_cvar_int()
            ),
            format!("set cg_marks \"{}\"", clamped.wall_marks.as_cvar_int()),
            format!("set cg_brassTime \"{brass_ms}\""),
            format!(
                "set r_finish \"{}\"",
                clamped.sync_every_frame.as_cvar_int()
            ),
            format!(
                "set cg_forcemodel \"{}\"",
                clamped.force_player_models.as_cvar_int()
            ),
            format!(
                "set cg_drawTeamOverlay \"{}\"",
                clamped.draw_team_overlay.as_cvar_int()
            ),
            format!("set cl_allowDownload \"{download}\""),
            format!("set sv_allowDownload \"{download}\""),
        ]
    }
}
