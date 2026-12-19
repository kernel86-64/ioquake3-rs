//! Live client key-binding, held-action synthesis, SDL2 keycode translation,
//! and `q3config.cfg` persistence controller backed by `ioq3-cgame` and
//! `ioq3-qcommon`.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired into platform.rs after parallel client modules complete"
    )
)]

use std::fmt::Write as _;
use std::path::Path;

use ioq3_cgame::cl_keys::{
    ConnActiveState, K_ALT, K_BACKSPACE, K_CAPSLOCK, K_COMMAND, K_CTRL, K_DEL, K_DOWNARROW, K_END,
    K_ENTER, K_ESCAPE, K_F1, K_F13, K_HELP, K_HOME, K_INS, K_KP_5, K_KP_DEL, K_KP_DOWNARROW,
    K_KP_END, K_KP_ENTER, K_KP_EQUALS, K_KP_HOME, K_KP_INS, K_KP_LEFTARROW, K_KP_MINUS,
    K_KP_NUMLOCK, K_KP_PGDN, K_KP_PGUP, K_KP_PLUS, K_KP_RIGHTARROW, K_KP_SLASH, K_KP_STAR,
    K_KP_UPARROW, K_LEFTARROW, K_MENU, K_MODE, K_MOUSE1, K_MOUSE2, K_MOUSE3, K_MOUSE4, K_MOUSE5,
    K_MWHEELDOWN, K_MWHEELUP, K_PAUSE, K_PGDN, K_PGUP, K_POWER, K_PRINT, K_RIGHTARROW, K_SCROLLOCK,
    K_SHIFT, K_SPACE, K_SUPER, K_SYSREQ, K_TAB, K_UNDO, K_UPARROW, KeyPress, KeyRouteAction,
    KeySystem, key_keynum_to_string, key_string_to_keynum,
};
use ioq3_game::bg_pmove::{BUTTON_ATTACK, BUTTON_USE_HOLDABLE, BUTTON_WALKING};
use ioq3_qcommon::config_io::{ConfigIoError, ConfigSnapshot, KeyBindEntry};
use ioq3_qcommon::cvar::CvarSystem;

/// Authentic Quake III Arena movement axis magnitude when running (`in_speed.active ^ cl_run`).
const RUN_MOVE_SPEED: i8 = 127;
/// Authentic Quake III Arena movement axis magnitude when walking (`!(in_speed.active ^ cl_run)`).
const WALK_MOVE_SPEED: i8 = 64;
/// Maximum simultaneous keys tracked per held `+action` (mirrors `kbutton_t::down[2]`).
const MAX_KEYS_PER_ACTION: usize = 2;

/// State of the `cl_run` always-run cvar (`code/client/cl_input.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum RunMode {
    /// `cl_run 0` — walk by default; holding `+speed` (Shift) runs.
    WalkDefault,
    /// `cl_run 1` — run by default (authentic Q3A default); holding `+speed` (Shift) walks.
    AlwaysRun,
}

impl RunMode {
    /// Derive [`RunMode`] from the `cl_run` cvar integer value (`0` = walk, non-zero = run).
    #[must_use]
    pub(crate) const fn from_cvar_int(value: i32) -> Self {
        if value == 0 {
            Self::WalkDefault
        } else {
            Self::AlwaysRun
        }
    }
}

/// State of the `+speed` modifier key (`in_speed.active` in `code/client/cl_input.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum SpeedModifier {
    /// `+speed` key is not held.
    Released,
    /// `+speed` key (default `SHIFT`) is held.
    Held,
}

/// Resolved Quake III Arena movement gait produced by `in_speed.active ^ cl_run`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MovementGait {
    /// Running (`127` axis speed, `BUTTON_WALKING` cleared).
    Run,
    /// Walking (`64` axis speed, `BUTTON_WALKING` set).
    Walk,
}

impl MovementGait {
    /// Resolve authentic Q3A movement gait (`if (in_speed.active ^ cl_run->integer)`).
    #[must_use]
    pub(crate) const fn resolve(speed: SpeedModifier, run_mode: RunMode) -> Self {
        let running = matches!(speed, SpeedModifier::Held) ^ matches!(run_mode, RunMode::AlwaysRun);
        if running { Self::Run } else { Self::Walk }
    }

    /// Return the signed `UserCmd` axis magnitude (`127` for run, `64` for walk).
    #[must_use]
    pub(crate) const fn axis_speed(self) -> i8 {
        match self {
            Self::Run => RUN_MOVE_SPEED,
            Self::Walk => WALK_MOVE_SPEED,
        }
    }

    /// Return `BUTTON_WALKING` when walking, or `0` when running.
    #[must_use]
    pub(crate) const fn button_bits(self) -> i32 {
        match self {
            Self::Run => 0,
            Self::Walk => BUTTON_WALKING,
        }
    }
}

/// SDL2 scancode mask bit (`SDLK_SCANCODE_MASK = 1 << 30`).
const SDLK_SCANCODE_MASK: i32 = 0x4000_0000;

/// Default Quake III Arena key bindings installed by [`ClientKeyBinds::with_q3_defaults`].
const Q3_DEFAULT_BINDINGS: &[(&str, &str)] = &[
    ("w", "+forward"),
    ("s", "+back"),
    ("a", "+moveleft"),
    ("d", "+moveright"),
    ("SPACE", "+moveup"),
    ("c", "+movedown"),
    ("CTRL", "+movedown"),
    ("SHIFT", "+speed"),
    ("MOUSE1", "+attack"),
    ("MOUSE2", "+zoom"),
    ("TAB", "+scores"),
    ("1", "weapon 1"),
    ("2", "weapon 2"),
    ("3", "weapon 3"),
    ("4", "weapon 4"),
    ("5", "weapon 5"),
    ("6", "weapon 6"),
    ("7", "weapon 7"),
    ("8", "weapon 8"),
    ("9", "weapon 9"),
    ("MWHEELUP", "weapnext"),
    ("MWHEELDOWN", "weapprev"),
    ("`", "toggleconsole"),
    ("~", "toggleconsole"),
    ("t", "messagemode"),
    ("y", "messagemode2"),
    ("F1", "vote yes"),
    ("F2", "vote no"),
    ("F11", "screenshot"),
];

/// Physical key or mouse button transition edge.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum KeyEdge {
    /// Key or mouse button was pressed down.
    Pressed,
    /// Key or mouse button was released.
    Released,
}

impl KeyEdge {
    /// Convert into `ioq3_cgame::cl_keys::KeyPress`.
    const fn to_key_press(self) -> KeyPress {
        match self {
            Self::Pressed => KeyPress::Down,
            Self::Released => KeyPress::Up,
        }
    }
}

/// Relative weapon-cycle direction triggered by `weapnext` / `weapprev`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WeaponCycle {
    /// Cycle to the next owned weapon (`weapnext`).
    Next,
    /// Cycle to the previous owned weapon (`weapprev`).
    Prev,
}

/// Continuous `+action` / `-action` input actions tracked by [`HeldActions`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum HeldAction {
    /// `+forward` — move forward.
    Forward = 0,
    /// `+back` — move backward.
    Back = 1,
    /// `+moveleft` — strafe left.
    MoveLeft = 2,
    /// `+moveright` — strafe right.
    MoveRight = 3,
    /// `+moveup` — jump / swim up.
    MoveUp = 4,
    /// `+movedown` — crouch / swim down.
    MoveDown = 5,
    /// `+attack` (`+button0`) — primary fire.
    Attack = 6,
    /// `+speed` — walk/run toggle modifier.
    Speed = 7,
    /// `+zoom` — sniper/railgun FOV zoom.
    Zoom = 8,
    /// `+button2` — use holdable item (medkit/teleporter).
    UseHoldable = 9,
    /// `+scores` — display scoreboard while held.
    Scores = 10,
    /// `+left` — turn view yaw left.
    TurnLeft = 11,
    /// `+right` — turn view yaw right.
    TurnRight = 12,
    /// `+lookup` — pitch view up.
    LookUp = 13,
    /// `+lookdown` — pitch view down.
    LookDown = 14,
}

impl HeldAction {
    /// Total number of tracked held actions.
    const COUNT: usize = 15;

    /// Map an action verb (without leading `+` or `-`, case-insensitive) to a [`HeldAction`].
    fn from_verb(verb: &str) -> Option<Self> {
        if verb.eq_ignore_ascii_case("forward") {
            Some(Self::Forward)
        } else if verb.eq_ignore_ascii_case("back") {
            Some(Self::Back)
        } else if verb.eq_ignore_ascii_case("moveleft") {
            Some(Self::MoveLeft)
        } else if verb.eq_ignore_ascii_case("moveright") {
            Some(Self::MoveRight)
        } else if verb.eq_ignore_ascii_case("moveup") {
            Some(Self::MoveUp)
        } else if verb.eq_ignore_ascii_case("movedown") {
            Some(Self::MoveDown)
        } else if verb.eq_ignore_ascii_case("attack") || verb.eq_ignore_ascii_case("button0") {
            Some(Self::Attack)
        } else if verb.eq_ignore_ascii_case("speed") {
            Some(Self::Speed)
        } else if verb.eq_ignore_ascii_case("zoom") {
            Some(Self::Zoom)
        } else if verb.eq_ignore_ascii_case("button2") {
            Some(Self::UseHoldable)
        } else if verb.eq_ignore_ascii_case("scores") {
            Some(Self::Scores)
        } else if verb.eq_ignore_ascii_case("left") {
            Some(Self::TurnLeft)
        } else if verb.eq_ignore_ascii_case("right") {
            Some(Self::TurnRight)
        } else if verb.eq_ignore_ascii_case("lookup") {
            Some(Self::LookUp)
        } else if verb.eq_ignore_ascii_case("lookdown") {
            Some(Self::LookDown)
        } else {
            None
        }
    }

    /// Return the array slot index for this action.
    const fn index(self) -> usize {
        match self {
            Self::Forward => 0,
            Self::Back => 1,
            Self::MoveLeft => 2,
            Self::MoveRight => 3,
            Self::MoveUp => 4,
            Self::MoveDown => 5,
            Self::Attack => 6,
            Self::Speed => 7,
            Self::Zoom => 8,
            Self::UseHoldable => 9,
            Self::Scores => 10,
            Self::TurnLeft => 11,
            Self::TurnRight => 12,
            Self::LookUp => 13,
            Self::LookDown => 14,
        }
    }
}

/// Per-action key-press tracker mirroring Quake III's `kbutton_t`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ActionSlots {
    keys: [Option<i32>; MAX_KEYS_PER_ACTION],
    console_held: bool,
}

impl ActionSlots {
    /// Record a key press (idempotent for OS key repeat) or console-latched hold.
    fn press(&mut self, key: Option<i32>) {
        let Some(k) = key else {
            self.console_held = true;
            return;
        };
        if self.keys.contains(&Some(k)) {
            return;
        }
        for slot in &mut self.keys {
            if slot.is_none() {
                *slot = Some(k);
                return;
            }
        }
    }

    /// Record a key release; `None` unsticks all holds (matching console `-action`).
    fn release(&mut self, key: Option<i32>) {
        let Some(k) = key else {
            self.clear();
            return;
        };
        for slot in &mut self.keys {
            if *slot == Some(k) {
                *slot = None;
            }
        }
    }

    /// Return whether any bound key or console latch currently holds this action.
    fn is_active(&self) -> bool {
        self.console_held || self.keys.iter().any(Option::is_some)
    }

    /// Clear all held keys and latches for this action.
    const fn clear(&mut self) {
        self.keys = [None; MAX_KEYS_PER_ACTION];
        self.console_held = false;
    }
}

/// Live pressed state of all continuous Quake III Arena `+action` controls.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct HeldActions {
    slots: [ActionSlots; HeldAction::COUNT],
}

impl HeldActions {
    /// Create a fresh [`HeldActions`] tracker with all actions released.
    pub(crate) const fn new() -> Self {
        Self {
            slots: [ActionSlots {
                keys: [None; MAX_KEYS_PER_ACTION],
                console_held: false,
            }; HeldAction::COUNT],
        }
    }

    /// Update the pressed state of `action` for a key (`Some(q3_key)`) or console command (`None`).
    pub(crate) fn set_action(&mut self, action: HeldAction, key: Option<i32>, edge: KeyEdge) {
        let slot = &mut self.slots[action.index()];
        match edge {
            KeyEdge::Pressed => slot.press(key),
            KeyEdge::Released => slot.release(key),
        }
    }

    /// Return whether `action` is currently held active.
    pub(crate) fn is_active(&self, action: HeldAction) -> bool {
        self.slots[action.index()].is_active()
    }

    /// Release every held action (e.g., on console open, menu open, or window focus loss).
    pub(crate) fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.clear();
        }
    }

    /// Synthesize Quake III Arena `UserCmd` movement axes and button bitmask
    /// `(forward_move, right_move, up_move, buttons)` from the active held actions
    /// and `cl_run` cvar mode.
    ///
    /// Matches `CL_KeyMove` + `CL_CmdButtons` in `code/client/cl_input.c`:
    /// `running = in_speed.active ^ cl_run`. When running, movement magnitude is
    /// `127` and `BUTTON_WALKING` is cleared; when walking, movement magnitude is
    /// `64` and `BUTTON_WALKING` is set. `+attack` sets `BUTTON_ATTACK`;
    /// `+button2` sets `BUTTON_USE_HOLDABLE`.
    pub(crate) fn to_usercmd_axes(&self, run_mode: RunMode) -> (i8, i8, i8, i32) {
        let speed_mod = if self.is_active(HeldAction::Speed) {
            SpeedModifier::Held
        } else {
            SpeedModifier::Released
        };
        let gait = MovementGait::resolve(speed_mod, run_mode);
        let speed = gait.axis_speed();

        let forward = self.axis_pair(HeldAction::Forward, HeldAction::Back, speed);
        let right = self.axis_pair(HeldAction::MoveRight, HeldAction::MoveLeft, speed);
        let up = self.axis_pair(HeldAction::MoveUp, HeldAction::MoveDown, speed);

        let mut buttons = gait.button_bits();
        if self.is_active(HeldAction::Attack) {
            buttons |= BUTTON_ATTACK;
        }
        if self.is_active(HeldAction::UseHoldable) {
            buttons |= BUTTON_USE_HOLDABLE;
        }

        (forward, right, up, buttons)
    }

    /// Keyboard yaw turn direction (`+1` for `+left`, `-1` for `+right`, `0` otherwise).
    pub(crate) fn turn_axis(&self) -> i8 {
        self.axis_pair(HeldAction::TurnLeft, HeldAction::TurnRight, 1)
    }

    /// Keyboard pitch look direction (`-1` for `+lookup`, `+1` for `+lookdown`, `0` otherwise).
    pub(crate) fn look_axis(&self) -> i8 {
        self.axis_pair(HeldAction::LookDown, HeldAction::LookUp, 1)
    }

    /// Compute a signed axis value from opposing held actions.
    fn axis_pair(&self, positive: HeldAction, negative: HeldAction, magnitude: i8) -> i8 {
        match (self.is_active(positive), self.is_active(negative)) {
            (true, false) => magnitude,
            (false, true) => -magnitude,
            (true, true) | (false, false) => 0,
        }
    }
}

/// Side effects produced when dispatching a bound key press or release edge.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct BindDispatchOutcome {
    /// Remaining console commands to forward to the client command buffer.
    pub(crate) console_commands: Vec<String>,
    /// Zero-based weapon slot selected by `weapon 1..9` (`0..=8`).
    pub(crate) weapon_select: Option<usize>,
    /// Relative weapon cycle request from `weapnext` / `weapprev`.
    pub(crate) weapon_cycle: Option<WeaponCycle>,
    /// Whether `toggleconsole` (or `K_CONSOLE`) was triggered.
    pub(crate) toggle_console: bool,
    /// Whether `+scores` was activated on this edge.
    pub(crate) toggle_scores: bool,
}

/// Live client key-binding table, held-action controller, and `q3config.cfg` bridge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClientKeyBinds {
    keys: KeySystem,
    held: HeldActions,
}

impl Default for ClientKeyBinds {
    fn default() -> Self {
        Self::with_q3_defaults()
    }
}

impl ClientKeyBinds {
    /// Create an empty [`ClientKeyBinds`] with no bindings and all actions released.
    pub(crate) fn new() -> Self {
        Self {
            keys: KeySystem::new(),
            held: HeldActions::new(),
        }
    }

    /// Create a [`ClientKeyBinds`] pre-populated with authentic Quake III Arena defaults.
    pub(crate) fn with_q3_defaults() -> Self {
        let mut controller = Self::new();
        for &(key_name, command) in Q3_DEFAULT_BINDINGS {
            let _ = controller.keys.bind_name(key_name, command);
        }
        controller
    }

    /// Borrow the underlying [`KeySystem`].
    pub(crate) const fn keys(&self) -> &KeySystem {
        &self.keys
    }

    /// Mutably borrow the underlying [`KeySystem`].
    pub(crate) const fn keys_mut(&mut self) -> &mut KeySystem {
        &mut self.keys
    }

    /// Borrow the live [`HeldActions`] state.
    pub(crate) const fn held_actions(&self) -> &HeldActions {
        &self.held
    }

    /// Mutably borrow the live [`HeldActions`] state.
    pub(crate) const fn held_actions_mut(&mut self) -> &mut HeldActions {
        &mut self.held
    }

    /// Translate an SDL2 `SDL_Keycode` (`keysym.sym`) into a Quake III key number.
    ///
    /// Covers printable ASCII (normalized to lowercase), Tab/Enter/Escape/Space/Backspace/Delete,
    /// arrows, navigation keys, `F1..=F15`, left/right modifiers, and the full numeric keypad.
    pub(crate) fn sdl_sym_to_q3_key(sym: i32) -> Option<i32> {
        match sym {
            8 => Some(K_BACKSPACE),
            9 => Some(K_TAB),
            13 => Some(K_ENTER),
            27 => Some(K_ESCAPE),
            32 => Some(K_SPACE),
            33..=126 => u8::try_from(sym)
                .ok()
                .map(|byte| i32::from(byte.to_ascii_lowercase())),
            127 => Some(K_DEL),
            _ if (sym & SDLK_SCANCODE_MASK) != 0 => {
                sdl_scancode_to_q3_key(sym & !SDLK_SCANCODE_MASK)
            }
            _ => None,
        }
    }

    /// Translate an SDL2 mouse button index (`SDL_BUTTON_*`) into a Quake III key number.
    ///
    /// Note SDL2 maps `1 = left (MOUSE1)`, `2 = middle (MOUSE3)`, `3 = right (MOUSE2)`,
    /// `4 = X1 (MOUSE4)`, and `5 = X2 (MOUSE5)`.
    pub(crate) const fn sdl_mouse_button_to_q3_key(button: u8) -> Option<i32> {
        match button {
            1 => Some(K_MOUSE1),
            2 => Some(K_MOUSE3),
            3 => Some(K_MOUSE2),
            4 => Some(K_MOUSE4),
            5 => Some(K_MOUSE5),
            _ => None,
        }
    }

    /// Translate an SDL2 `SDL_MOUSEWHEEL` vertical scroll delta into `K_MWHEELUP` / `K_MWHEELDOWN`.
    pub(crate) const fn sdl_mouse_wheel_to_q3_key(scroll_y: i32) -> Option<i32> {
        if scroll_y > 0 {
            Some(K_MWHEELUP)
        } else if scroll_y < 0 {
            Some(K_MWHEELDOWN)
        } else {
            None
        }
    }

    /// Execute a console key-binding command: `bind`, `unbind`, `unbindall`, or `bindlist`.
    ///
    /// Matches Quake III Arena's `Key_Bind_f`, `Key_Unbind_f`, `Key_Unbindall_f`, and
    /// `Key_Bindlist_f` formatting and error reporting.
    ///
    /// # Errors
    ///
    /// Returns an error string when the command is empty, unknown, missing required
    /// arguments, or names an invalid key.
    pub(crate) fn exec_bind_command(&mut self, line: &str) -> Result<String, String> {
        let tokens = tokenize_bind_line(line);
        let Some(cmd) = tokens.first() else {
            return Err("empty bind command".to_owned());
        };

        if cmd.eq_ignore_ascii_case("bind") {
            self.exec_bind(&tokens)
        } else if cmd.eq_ignore_ascii_case("unbind") {
            self.exec_unbind(&tokens)
        } else if cmd.eq_ignore_ascii_case("unbindall") {
            self.keys.unbind_all();
            Ok("All keys unbound".to_owned())
        } else if cmd.eq_ignore_ascii_case("bindlist") {
            Ok(self.format_bindlist())
        } else {
            Err(format!("unknown bind command \"{cmd}\""))
        }
    }

    /// Dispatch a physical key press or release edge through [`KeySystem`], updating
    /// [`HeldActions`] and extracting weapon, console, scoreboard, and remaining commands.
    pub(crate) fn handle_key_edge(&mut self, q3_key: i32, edge: KeyEdge) -> BindDispatchOutcome {
        let mut outcome = BindDispatchOutcome::default();
        let route = self
            .keys
            .key_event(q3_key, edge.to_key_press(), 0, ConnActiveState::Active);

        match route {
            KeyRouteAction::ToggleConsole => {
                self.held.clear();
                outcome.toggle_console = true;
            }
            KeyRouteAction::ExecCommands(commands) => {
                let synthetic_suffix = format!(" {q3_key} 0");
                for raw_cmd in commands {
                    let clean = raw_cmd
                        .strip_suffix(&synthetic_suffix)
                        .unwrap_or(&raw_cmd)
                        .trim();
                    if clean.is_empty() {
                        continue;
                    }
                    self.dispatch_bound_command(clean, q3_key, &mut outcome);
                }
            }
            KeyRouteAction::ToggleFullscreen
            | KeyRouteAction::SendToConsole(_)
            | KeyRouteAction::SendToMessage(_)
            | KeyRouteAction::SendToUi(_, _)
            | KeyRouteAction::SendToCgame(_, _)
            | KeyRouteAction::OpenInGameMenu
            | KeyRouteAction::ForceMainMenu
            | KeyRouteAction::ClearMessage
            | KeyRouteAction::ClearCgame
            | KeyRouteAction::None => {}
        }

        outcome
    }

    /// Release all held actions and clear pressed key states (preserving bindings).
    ///
    /// Intended for console open, menu open, or window focus loss.
    pub(crate) fn release_all_actions(&mut self) {
        self.held.clear();
        self.keys.clear_states();
    }

    /// Export all active bindings as [`KeyBindEntry`] records in ascending keynum order.
    pub(crate) fn export_bindings(&self) -> Vec<KeyBindEntry> {
        self.keys
            .bind_list()
            .into_iter()
            .map(|(key_name, command)| KeyBindEntry::new(key_name, command))
            .collect()
    }

    /// Replace all current key bindings with the bindings from `snap`.
    pub(crate) fn load_from_snapshot(&mut self, snap: &ConfigSnapshot) {
        self.keys.unbind_all();
        self.held.clear();
        for entry in &snap.bindings {
            let _ = self.keys.bind_name(&entry.key_name, &entry.command);
        }
    }

    /// Persist active bindings and archived cvars to `path` in `q3config.cfg` format.
    ///
    /// Returns the total number of persisted entries (bindings plus archived cvars).
    ///
    /// # Errors
    ///
    /// Propagates any [`ConfigIoError`] encountered while writing `path`.
    pub(crate) fn save_q3config(
        &self,
        cvars: &CvarSystem,
        path: &Path,
    ) -> Result<usize, ConfigIoError> {
        let bindings = self.export_bindings();
        let snapshot = ConfigSnapshot::from_state(cvars, &bindings);
        snapshot.write_to_file(path)?;
        Ok(snapshot.bindings.len() + snapshot.archived_cvars.len())
    }

    /// Read and parse `q3config.cfg` from `path`, replacing this controller's bindings
    /// and returning the parsed [`ConfigSnapshot`] so the caller can apply archived cvars.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigIoError::FileNotFound`] if `path` does not exist or
    /// [`ConfigIoError::IoError`] on other filesystem read failures.
    pub(crate) fn load_q3config(&mut self, path: &Path) -> Result<ConfigSnapshot, ConfigIoError> {
        let snapshot = ConfigSnapshot::read_from_file(path)?;
        self.load_from_snapshot(&snapshot);
        Ok(snapshot)
    }

    fn exec_bind(&mut self, tokens: &[String]) -> Result<String, String> {
        if tokens.len() < 2 {
            return Err("bind <key> [command] : attach a command to a key".to_owned());
        }
        let raw_key = &tokens[1];
        let Some(keynum) = key_string_to_keynum(raw_key) else {
            return Err(format!("\"{raw_key}\" isn't a valid key"));
        };
        let canonical = key_keynum_to_string(keynum);

        if tokens.len() == 2 {
            return match self.keys.get_binding(keynum) {
                Some(binding) if !binding.is_empty() => {
                    Ok(format!("\"{canonical}\" = \"{binding}\""))
                }
                _ => Ok(format!("\"{canonical}\" is not bound")),
            };
        }

        let binding = tokens[2..].join(" ");
        self.keys.set_binding(keynum, &binding);
        if binding.is_empty() {
            Ok(format!("\"{canonical}\" is not bound"))
        } else {
            Ok(format!("\"{canonical}\" = \"{binding}\""))
        }
    }

    fn exec_unbind(&mut self, tokens: &[String]) -> Result<String, String> {
        if tokens.len() != 2 {
            return Err("unbind <key> : remove commands from a key".to_owned());
        }
        let raw_key = &tokens[1];
        let Some(keynum) = key_string_to_keynum(raw_key) else {
            return Err(format!("\"{raw_key}\" isn't a valid key"));
        };
        let canonical = key_keynum_to_string(keynum);
        self.keys.unbind(keynum);
        Ok(format!("\"{canonical}\" unbound"))
    }

    fn format_bindlist(&self) -> String {
        let mut out = String::new();
        for (key_name, command) in self.keys.bind_list() {
            let _ = writeln!(out, "{key_name} \"{command}\"");
        }
        out
    }

    fn dispatch_bound_command(
        &mut self,
        command: &str,
        q3_key: i32,
        outcome: &mut BindDispatchOutcome,
    ) {
        let (head, rest) = command
            .split_once(char::is_whitespace)
            .map_or((command, ""), |(first, tail)| (first, tail.trim()));

        if let Some(verb) = head.strip_prefix('+') {
            if let Some(action) = HeldAction::from_verb(verb) {
                self.held.set_action(action, Some(q3_key), KeyEdge::Pressed);
                if action == HeldAction::Scores {
                    outcome.toggle_scores = true;
                }
                return;
            }
            outcome.console_commands.push(command.to_owned());
            return;
        }

        if let Some(verb) = head.strip_prefix('-') {
            if let Some(action) = HeldAction::from_verb(verb) {
                self.held
                    .set_action(action, Some(q3_key), KeyEdge::Released);
                return;
            }
            outcome.console_commands.push(command.to_owned());
            return;
        }

        if head.eq_ignore_ascii_case("toggleconsole") {
            outcome.toggle_console = true;
            return;
        }

        if head.eq_ignore_ascii_case("weapnext") {
            outcome.weapon_cycle = Some(WeaponCycle::Next);
            return;
        }

        if head.eq_ignore_ascii_case("weapprev") {
            outcome.weapon_cycle = Some(WeaponCycle::Prev);
            return;
        }

        if head.eq_ignore_ascii_case("weapon")
            && let Some(slot) = parse_weapon_slot(rest)
        {
            outcome.weapon_select = Some(slot);
            return;
        }

        outcome.console_commands.push(command.to_owned());
    }
}

/// Parse a Quake III `weapon <1..=9>` argument into a zero-based slot `0..=8`.
fn parse_weapon_slot(arg: &str) -> Option<usize> {
    let token = arg.split_whitespace().next()?;
    let number = token.parse::<usize>().ok()?;
    (1..=9).contains(&number).then_some(number - 1)
}

/// Map an unmasked SDL2 scancode (from `SDLK_SCANCODE_MASK | scancode`) to a Q3 key number.
const fn sdl_scancode_to_q3_key(scancode: i32) -> Option<i32> {
    match scancode {
        57 => Some(K_CAPSLOCK),
        58..=69 => Some(K_F1 + (scancode - 58)),
        70 => Some(K_PRINT),
        71 => Some(K_SCROLLOCK),
        72 => Some(K_PAUSE),
        73 => Some(K_INS),
        74 => Some(K_HOME),
        75 => Some(K_PGUP),
        76 => Some(K_DEL),
        77 => Some(K_END),
        78 => Some(K_PGDN),
        79 => Some(K_RIGHTARROW),
        80 => Some(K_LEFTARROW),
        81 => Some(K_DOWNARROW),
        82 => Some(K_UPARROW),
        83 => Some(K_KP_NUMLOCK),
        84 => Some(K_KP_SLASH),
        85 => Some(K_KP_STAR),
        86 => Some(K_KP_MINUS),
        87 => Some(K_KP_PLUS),
        88 => Some(K_KP_ENTER),
        89 => Some(K_KP_END),
        90 => Some(K_KP_DOWNARROW),
        91 => Some(K_KP_PGDN),
        92 => Some(K_KP_LEFTARROW),
        93 => Some(K_KP_5),
        94 => Some(K_KP_RIGHTARROW),
        95 => Some(K_KP_HOME),
        96 => Some(K_KP_UPARROW),
        97 => Some(K_KP_PGUP),
        98 => Some(K_KP_INS),
        99 => Some(K_KP_DEL),
        101 | 118 => Some(K_MENU),
        102 => Some(K_POWER),
        103 => Some(K_KP_EQUALS),
        104..=106 => Some(K_F13 + (scancode - 104)),
        117 => Some(K_HELP),
        122 => Some(K_UNDO),
        154 => Some(K_SYSREQ),
        224 | 228 => Some(K_CTRL),
        225 | 229 => Some(K_SHIFT),
        226 | 230 => Some(K_ALT),
        227 | 231 => {
            if cfg!(target_os = "macos") {
                Some(K_COMMAND)
            } else {
                Some(K_SUPER)
            }
        }
        257 => Some(K_MODE),
        _ => None,
    }
}

/// Tokenize a single Quake III console bind command line, honoring double-quoted arguments
/// and `\"` / `\\` escapes inside quotes.
fn tokenize_bind_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();

    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_whitespace() {
            let _ = chars.next();
            continue;
        }
        if ch == '/' {
            let mut lookahead = chars.clone();
            let _ = lookahead.next();
            if lookahead.peek() == Some(&'/') {
                break;
            }
        }
        if ch == '"' {
            let _ = chars.next();
            let mut quoted = String::new();
            while let Some(inner) = chars.next() {
                if inner == '"' {
                    break;
                }
                if inner == '\\'
                    && let Some(&escaped) = chars.peek()
                    && (escaped == '"' || escaped == '\\')
                {
                    let _ = chars.next();
                    quoted.push(escaped);
                    continue;
                }
                quoted.push(inner);
            }
            tokens.push(quoted);
        } else {
            let mut word = String::new();
            while let Some(&inner) = chars.peek() {
                if inner.is_ascii_whitespace() {
                    break;
                }
                if inner == '/' {
                    let mut lookahead = chars.clone();
                    let _ = lookahead.next();
                    if lookahead.peek() == Some(&'/') {
                        break;
                    }
                }
                word.push(inner);
                let _ = chars.next();
            }
            tokens.push(word);
        }
    }

    tokens
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use ioq3_cgame::cl_keys::{K_CONSOLE, K_F2, K_F11, K_F12, K_F14, K_F15, K_SUPER};
    use ioq3_qcommon::cvar::CVAR_ARCHIVE;

    use super::*;

    fn unique_temp_config_path(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u128, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "ioq3_keybinds_{tag}_{}_{nanos}.cfg",
            std::process::id()
        ))
    }

    #[test]
    fn q3_defaults_install_authentic_bindings() {
        let binds = ClientKeyBinds::with_q3_defaults();
        let keys = binds.keys();

        assert_eq!(keys.get_binding(i32::from(b'w')), Some("+forward"));
        assert_eq!(keys.get_binding(i32::from(b's')), Some("+back"));
        assert_eq!(keys.get_binding(i32::from(b'a')), Some("+moveleft"));
        assert_eq!(keys.get_binding(i32::from(b'd')), Some("+moveright"));
        assert_eq!(keys.get_binding(K_SPACE), Some("+moveup"));
        assert_eq!(keys.get_binding(i32::from(b'c')), Some("+movedown"));
        assert_eq!(keys.get_binding(K_CTRL), Some("+movedown"));
        assert_eq!(keys.get_binding(K_SHIFT), Some("+speed"));
        assert_eq!(keys.get_binding(K_MOUSE1), Some("+attack"));
        assert_eq!(keys.get_binding(K_MOUSE2), Some("+zoom"));
        assert_eq!(keys.get_binding(K_TAB), Some("+scores"));
        for digit in 1_u8..=9 {
            let key = i32::from(b'0' + digit);
            assert_eq!(
                keys.get_binding(key),
                Some(format!("weapon {digit}").as_str())
            );
        }
        assert_eq!(keys.get_binding(K_MWHEELUP), Some("weapnext"));
        assert_eq!(keys.get_binding(K_MWHEELDOWN), Some("weapprev"));
        assert_eq!(keys.get_binding(i32::from(b'`')), Some("toggleconsole"));
        assert_eq!(keys.get_binding(i32::from(b'~')), Some("toggleconsole"));
        assert_eq!(keys.get_binding(i32::from(b't')), Some("messagemode"));
        assert_eq!(keys.get_binding(i32::from(b'y')), Some("messagemode2"));
        assert_eq!(keys.get_binding(K_F1), Some("vote yes"));
        assert_eq!(keys.get_binding(K_F2), Some("vote no"));
        assert_eq!(keys.get_binding(K_F11), Some("screenshot"));
    }

    #[test]
    fn wasd_attack_jump_and_speed_synthesize_usercmd_axes() {
        let mut binds = ClientKeyBinds::with_q3_defaults();
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 0, 0, 0)
        );

        let _ = binds.handle_key_edge(i32::from(b'w'), KeyEdge::Pressed);
        let _ = binds.handle_key_edge(i32::from(b'd'), KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_SPACE, KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_MOUSE1, KeyEdge::Pressed);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (127, 127, 127, BUTTON_ATTACK)
        );

        // Holding SHIFT (+speed) with cl_run = 1 switches to walk speed (64) and sets BUTTON_WALKING.
        let _ = binds.handle_key_edge(K_SHIFT, KeyEdge::Pressed);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (64, 64, 64, BUTTON_ATTACK | BUTTON_WALKING)
        );

        // Opposing W + S cancels forward axis to 0 while right/up stay active.
        let _ = binds.handle_key_edge(i32::from(b's'), KeyEdge::Pressed);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 64, 64, BUTTON_ATTACK | BUTTON_WALKING)
        );

        // Releasing W leaves S active at -64; releasing SHIFT restores -127.
        let _ = binds.handle_key_edge(i32::from(b'w'), KeyEdge::Released);
        let _ = binds.handle_key_edge(K_SHIFT, KeyEdge::Released);
        let _ = binds.handle_key_edge(K_MOUSE1, KeyEdge::Released);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (-127, 127, 127, 0)
        );
    }

    #[test]
    fn cl_run_and_shift_speed_xor_matrix_matches_cl_keymove() {
        let mut binds = ClientKeyBinds::with_q3_defaults();
        let _ = binds.handle_key_edge(i32::from(b'w'), KeyEdge::Pressed);
        let _ = binds.handle_key_edge(i32::from(b'a'), KeyEdge::Pressed);

        assert_eq!(RunMode::from_cvar_int(1), RunMode::AlwaysRun);
        assert_eq!(RunMode::from_cvar_int(0), RunMode::WalkDefault);

        // 1. cl_run = 1, Shift NOT held -> running (127, !BUTTON_WALKING)
        let gait_run_default = MovementGait::resolve(SpeedModifier::Released, RunMode::AlwaysRun);
        assert_eq!(gait_run_default, MovementGait::Run);
        assert_eq!(gait_run_default.axis_speed(), 127);
        assert_eq!(gait_run_default.button_bits(), 0);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (127, -127, 0, 0)
        );

        // 2. cl_run = 0, Shift NOT held -> walking (64, BUTTON_WALKING)
        let gait_walk_default =
            MovementGait::resolve(SpeedModifier::Released, RunMode::WalkDefault);
        assert_eq!(gait_walk_default, MovementGait::Walk);
        assert_eq!(gait_walk_default.axis_speed(), 64);
        assert_eq!(gait_walk_default.button_bits(), BUTTON_WALKING);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::WalkDefault),
            (64, -64, 0, BUTTON_WALKING)
        );

        // Press Shift (+speed)
        let _ = binds.handle_key_edge(K_SHIFT, KeyEdge::Pressed);

        // 3. cl_run = 1, Shift HELD -> walking (64, BUTTON_WALKING)
        let gait_walk_shift = MovementGait::resolve(SpeedModifier::Held, RunMode::AlwaysRun);
        assert_eq!(gait_walk_shift, MovementGait::Walk);
        assert_eq!(gait_walk_shift.axis_speed(), 64);
        assert_eq!(gait_walk_shift.button_bits(), BUTTON_WALKING);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (64, -64, 0, BUTTON_WALKING)
        );

        // 4. cl_run = 0, Shift HELD -> running (127, !BUTTON_WALKING)
        let gait_run_shift = MovementGait::resolve(SpeedModifier::Held, RunMode::WalkDefault);
        assert_eq!(gait_run_shift, MovementGait::Run);
        assert_eq!(gait_run_shift.axis_speed(), 127);
        assert_eq!(gait_run_shift.button_bits(), 0);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::WalkDefault),
            (127, -127, 0, 0)
        );

        // Release Shift -> back to unshifted states
        let _ = binds.handle_key_edge(K_SHIFT, KeyEdge::Released);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (127, -127, 0, 0)
        );
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::WalkDefault),
            (64, -64, 0, BUTTON_WALKING)
        );
    }

    #[test]
    fn dual_bound_crouch_keys_and_key_repeat_do_not_stick() {
        let mut binds = ClientKeyBinds::with_q3_defaults();

        // Press 'c' twice (OS key repeat) + CTRL once; both are bound to +movedown.
        let _ = binds.handle_key_edge(i32::from(b'c'), KeyEdge::Pressed);
        let _ = binds.handle_key_edge(i32::from(b'c'), KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_CTRL, KeyEdge::Pressed);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 0, -127, 0)
        );

        // Releasing 'c' keeps +movedown active because CTRL is still held.
        let _ = binds.handle_key_edge(i32::from(b'c'), KeyEdge::Released);
        assert!(
            binds.held_actions().is_active(HeldAction::MoveDown),
            "CTRL should keep +movedown active after releasing c"
        );
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 0, -127, 0)
        );

        // Releasing CTRL clears +movedown cleanly.
        let _ = binds.handle_key_edge(K_CTRL, KeyEdge::Released);
        assert!(
            !binds.held_actions().is_active(HeldAction::MoveDown),
            "+movedown should release once both c and CTRL are released"
        );
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn multi_command_semicolon_binding_selects_weapon_fires_and_releases_attack() {
        let mut binds = ClientKeyBinds::with_q3_defaults();
        let res = binds.exec_bind_command(r#"bind f "weapon 7; +attack""#);
        assert_eq!(res, Ok(r#""f" = "weapon 7; +attack""#.to_owned()));

        let press_outcome = binds.handle_key_edge(i32::from(b'f'), KeyEdge::Pressed);
        assert_eq!(press_outcome.weapon_select, Some(6));
        assert!(
            press_outcome.console_commands.is_empty(),
            "handled weapon and +attack should not leak into console_commands"
        );
        assert!(
            binds.held_actions().is_active(HeldAction::Attack),
            "+attack should be active while f is held"
        );
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun).3,
            BUTTON_ATTACK
        );

        let release_outcome = binds.handle_key_edge(i32::from(b'f'), KeyEdge::Released);
        assert_eq!(release_outcome.weapon_select, None);
        assert!(
            !binds.held_actions().is_active(HeldAction::Attack),
            "-attack on release should clear held Attack state"
        );
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun).3,
            0
        );
    }

    #[test]
    fn custom_plus_action_translates_to_minus_on_release() {
        let mut binds = ClientKeyBinds::new();
        let res = binds.exec_bind_command(r#"bind g "echo ready; +vstr zoom_in zoom_out""#);
        assert!(res.is_ok(), "binding custom +action should succeed");

        let press = binds.handle_key_edge(i32::from(b'g'), KeyEdge::Pressed);
        assert_eq!(
            press.console_commands,
            vec!["echo ready".to_owned(), "+vstr zoom_in zoom_out".to_owned()]
        );

        let release = binds.handle_key_edge(i32::from(b'g'), KeyEdge::Released);
        assert_eq!(
            release.console_commands,
            vec!["-vstr zoom_in zoom_out".to_owned()]
        );
    }

    #[test]
    fn dispatch_detects_weapons_console_scores_and_console_commands() {
        let mut binds = ClientKeyBinds::with_q3_defaults();

        let w1 = binds.handle_key_edge(i32::from(b'1'), KeyEdge::Pressed);
        assert_eq!(w1.weapon_select, Some(0));

        let next = binds.handle_key_edge(K_MWHEELUP, KeyEdge::Pressed);
        assert_eq!(next.weapon_cycle, Some(WeaponCycle::Next));

        let prev = binds.handle_key_edge(K_MWHEELDOWN, KeyEdge::Pressed);
        assert_eq!(prev.weapon_cycle, Some(WeaponCycle::Prev));

        let con_grave = binds.handle_key_edge(i32::from(b'`'), KeyEdge::Pressed);
        assert!(con_grave.toggle_console, "backtick must toggle console");

        let con_pseudo = binds.handle_key_edge(K_CONSOLE, KeyEdge::Pressed);
        assert!(con_pseudo.toggle_console, "K_CONSOLE must toggle console");

        let scores_down = binds.handle_key_edge(K_TAB, KeyEdge::Pressed);
        assert!(scores_down.toggle_scores, "TAB press must activate scores");
        assert!(
            binds.held_actions().is_active(HeldAction::Scores),
            "HeldAction::Scores must be active while TAB is held"
        );
        let scores_up = binds.handle_key_edge(K_TAB, KeyEdge::Released);
        assert!(!scores_up.toggle_scores, "TAB release clears toggle_scores");
        assert!(
            !binds.held_actions().is_active(HeldAction::Scores),
            "HeldAction::Scores must clear when TAB is released"
        );

        let vote_yes = binds.handle_key_edge(K_F1, KeyEdge::Pressed);
        assert_eq!(vote_yes.console_commands, vec!["vote yes".to_owned()]);
        let vote_no = binds.handle_key_edge(K_F2, KeyEdge::Pressed);
        assert_eq!(vote_no.console_commands, vec!["vote no".to_owned()]);
        let shot = binds.handle_key_edge(K_F11, KeyEdge::Pressed);
        assert_eq!(shot.console_commands, vec!["screenshot".to_owned()]);
        let chat = binds.handle_key_edge(i32::from(b't'), KeyEdge::Pressed);
        assert_eq!(chat.console_commands, vec!["messagemode".to_owned()]);
        let team_chat = binds.handle_key_edge(i32::from(b'y'), KeyEdge::Pressed);
        assert_eq!(team_chat.console_commands, vec!["messagemode2".to_owned()]);
    }

    #[test]
    fn exec_bind_unbind_unbindall_and_bindlist_match_q3a_format() {
        let mut binds = ClientKeyBinds::new();

        assert_eq!(
            binds.exec_bind_command("bind w +forward"),
            Ok(r#""w" = "+forward""#.to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("bind F1 vote yes"),
            Ok(r#""F1" = "vote yes""#.to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("bind w"),
            Ok(r#""w" = "+forward""#.to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("bind z"),
            Ok(r#""z" is not bound"#.to_owned())
        );

        assert_eq!(
            binds.exec_bind_command("bindlist"),
            Ok("w \"+forward\"\nF1 \"vote yes\"\n".to_owned())
        );

        assert_eq!(
            binds.exec_bind_command("unbind w"),
            Ok(r#""w" unbound"#.to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("bind w"),
            Ok(r#""w" is not bound"#.to_owned())
        );

        assert_eq!(
            binds.exec_bind_command("unbindall"),
            Ok("All keys unbound".to_owned())
        );
        assert_eq!(binds.exec_bind_command("bindlist"), Ok(String::new()));
    }

    #[test]
    fn exec_bind_command_rejects_invalid_keys_and_bad_usage() {
        let mut binds = ClientKeyBinds::new();

        assert_eq!(
            binds.exec_bind_command("bind NOTAKEY +forward"),
            Err(r#""NOTAKEY" isn't a valid key"#.to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("unbind BOGUS"),
            Err(r#""BOGUS" isn't a valid key"#.to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("bind"),
            Err("bind <key> [command] : attach a command to a key".to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("unbind"),
            Err("unbind <key> : remove commands from a key".to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("unbind w extra"),
            Err("unbind <key> : remove commands from a key".to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("   "),
            Err("empty bind command".to_owned())
        );
        assert_eq!(
            binds.exec_bind_command("rebind w +forward"),
            Err(r#"unknown bind command "rebind""#.to_owned())
        );
    }

    #[test]
    fn release_all_actions_clears_held_state_without_losing_bindings() {
        let mut binds = ClientKeyBinds::with_q3_defaults();
        let _ = binds.handle_key_edge(i32::from(b'w'), KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_MOUSE1, KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_MOUSE2, KeyEdge::Pressed);
        assert!(
            binds.held_actions().is_active(HeldAction::Forward),
            "+forward should be active before release_all_actions"
        );
        assert!(
            binds.held_actions().is_active(HeldAction::Zoom),
            "+zoom should be active before release_all_actions"
        );

        binds.release_all_actions();
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 0, 0, 0)
        );
        assert!(
            !binds.held_actions().is_active(HeldAction::Zoom),
            "+zoom must be cleared on release_all_actions"
        );
        assert_eq!(binds.keys().any_key_down(), 0);
        assert_eq!(binds.keys().get_binding(i32::from(b'w')), Some("+forward"));
    }

    const fn sdlk_from_scancode(scancode: i32) -> i32 {
        SDLK_SCANCODE_MASK | scancode
    }

    #[test]
    fn sdl_sym_maps_ascii_function_and_navigation_keys() {
        let cases = [
            (i32::from(b'A'), Some(i32::from(b'a'))),
            (i32::from(b'z'), Some(i32::from(b'z'))),
            (i32::from(b'0'), Some(i32::from(b'0'))),
            (i32::from(b'`'), Some(i32::from(b'`'))),
            (i32::from(b'~'), Some(i32::from(b'~'))),
            (8, Some(K_BACKSPACE)),
            (9, Some(K_TAB)),
            (13, Some(K_ENTER)),
            (27, Some(K_ESCAPE)),
            (32, Some(K_SPACE)),
            (127, Some(K_DEL)),
            (sdlk_from_scancode(76), Some(K_DEL)),
            (sdlk_from_scancode(69), Some(K_F12)),
            (sdlk_from_scancode(104), Some(K_F13)),
            (sdlk_from_scancode(105), Some(K_F14)),
            (sdlk_from_scancode(106), Some(K_F15)),
            (sdlk_from_scancode(82), Some(K_UPARROW)),
            (sdlk_from_scancode(81), Some(K_DOWNARROW)),
            (sdlk_from_scancode(80), Some(K_LEFTARROW)),
            (sdlk_from_scancode(79), Some(K_RIGHTARROW)),
            (sdlk_from_scancode(73), Some(K_INS)),
            (sdlk_from_scancode(74), Some(K_HOME)),
            (sdlk_from_scancode(75), Some(K_PGUP)),
            (sdlk_from_scancode(77), Some(K_END)),
            (sdlk_from_scancode(78), Some(K_PGDN)),
            (0x7fff_ffff, None),
        ];
        for (sym, expected) in cases {
            assert_eq!(ClientKeyBinds::sdl_sym_to_q3_key(sym), expected);
        }

        for offset in 0..12 {
            assert_eq!(
                ClientKeyBinds::sdl_sym_to_q3_key(sdlk_from_scancode(58 + offset)),
                Some(K_F1 + offset)
            );
        }
    }

    #[test]
    fn sdl_sym_maps_modifiers_and_keypad_keys() {
        let expected_gui = if cfg!(target_os = "macos") {
            K_COMMAND
        } else {
            K_SUPER
        };
        let cases = [
            (sdlk_from_scancode(224), Some(K_CTRL)),
            (sdlk_from_scancode(228), Some(K_CTRL)),
            (sdlk_from_scancode(225), Some(K_SHIFT)),
            (sdlk_from_scancode(229), Some(K_SHIFT)),
            (sdlk_from_scancode(226), Some(K_ALT)),
            (sdlk_from_scancode(230), Some(K_ALT)),
            (sdlk_from_scancode(227), Some(expected_gui)),
            (sdlk_from_scancode(231), Some(expected_gui)),
            (sdlk_from_scancode(83), Some(K_KP_NUMLOCK)),
            (sdlk_from_scancode(84), Some(K_KP_SLASH)),
            (sdlk_from_scancode(85), Some(K_KP_STAR)),
            (sdlk_from_scancode(86), Some(K_KP_MINUS)),
            (sdlk_from_scancode(87), Some(K_KP_PLUS)),
            (sdlk_from_scancode(88), Some(K_KP_ENTER)),
            (sdlk_from_scancode(89), Some(K_KP_END)),
            (sdlk_from_scancode(93), Some(K_KP_5)),
            (sdlk_from_scancode(98), Some(K_KP_INS)),
            (sdlk_from_scancode(99), Some(K_KP_DEL)),
            (sdlk_from_scancode(103), Some(K_KP_EQUALS)),
        ];
        for (sym, expected) in cases {
            assert_eq!(ClientKeyBinds::sdl_sym_to_q3_key(sym), expected);
        }
    }

    #[test]
    fn sdl_mouse_buttons_and_wheel_map_to_q3_keys() {
        assert_eq!(
            ClientKeyBinds::sdl_mouse_button_to_q3_key(1),
            Some(K_MOUSE1)
        );
        assert_eq!(
            ClientKeyBinds::sdl_mouse_button_to_q3_key(2),
            Some(K_MOUSE3)
        );
        assert_eq!(
            ClientKeyBinds::sdl_mouse_button_to_q3_key(3),
            Some(K_MOUSE2)
        );
        assert_eq!(
            ClientKeyBinds::sdl_mouse_button_to_q3_key(4),
            Some(K_MOUSE4)
        );
        assert_eq!(
            ClientKeyBinds::sdl_mouse_button_to_q3_key(5),
            Some(K_MOUSE5)
        );
        assert_eq!(ClientKeyBinds::sdl_mouse_button_to_q3_key(0), None);
        assert_eq!(ClientKeyBinds::sdl_mouse_button_to_q3_key(6), None);

        assert_eq!(
            ClientKeyBinds::sdl_mouse_wheel_to_q3_key(1),
            Some(K_MWHEELUP)
        );
        assert_eq!(
            ClientKeyBinds::sdl_mouse_wheel_to_q3_key(-1),
            Some(K_MWHEELDOWN)
        );
        assert_eq!(ClientKeyBinds::sdl_mouse_wheel_to_q3_key(0), None);
    }

    #[test]
    fn held_actions_track_holdable_turn_and_look_axes() {
        let mut binds = ClientKeyBinds::new();
        let _ = binds.exec_bind_command("bind ENTER +button2");
        let _ = binds.exec_bind_command("bind LEFTARROW +left");
        let _ = binds.exec_bind_command("bind RIGHTARROW +right");
        let _ = binds.exec_bind_command("bind PGUP +lookup");
        let _ = binds.exec_bind_command("bind PGDN +lookdown");

        let _ = binds.handle_key_edge(K_ENTER, KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_LEFTARROW, KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_PGUP, KeyEdge::Pressed);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun).3,
            BUTTON_USE_HOLDABLE
        );
        assert_eq!(binds.held_actions().turn_axis(), 1);
        assert_eq!(binds.held_actions().look_axis(), -1);

        // Opposing turn/look keys cancel to 0.
        let _ = binds.handle_key_edge(K_RIGHTARROW, KeyEdge::Pressed);
        let _ = binds.handle_key_edge(K_PGDN, KeyEdge::Pressed);
        assert_eq!(binds.held_actions().turn_axis(), 0);
        assert_eq!(binds.held_actions().look_axis(), 0);

        let _ = binds.handle_key_edge(K_LEFTARROW, KeyEdge::Released);
        let _ = binds.handle_key_edge(K_PGUP, KeyEdge::Released);
        assert_eq!(binds.held_actions().turn_axis(), -1);
        assert_eq!(binds.held_actions().look_axis(), 1);
    }

    #[test]
    fn q3config_save_and_reload_round_trips_bindings_and_archived_cvars() {
        let path = unique_temp_config_path("roundtrip");

        let mut source_binds = ClientKeyBinds::with_q3_defaults();
        assert!(
            source_binds
                .exec_bind_command(r#"bind f "weapon 7; +attack""#)
                .is_ok(),
            "custom bind f should succeed"
        );
        assert!(
            source_binds.exec_bind_command("unbind F2").is_ok(),
            "unbind F2 should succeed"
        );

        let mut cvars = CvarSystem::new();
        let _ = cvars.get(Some(b"cg_fov"), Some(b"105"), CVAR_ARCHIVE);
        let _ = cvars.get(Some(b"sensitivity"), Some(b"3.5"), CVAR_ARCHIVE);
        let _ = cvars.get(Some(b"cl_cdkey"), Some(b"SECRET-KEY"), CVAR_ARCHIVE);
        let _ = cvars.get(Some(b"temp_non_archived"), Some(b"999"), 0);

        let saved_count = source_binds.save_q3config(&cvars, &path);
        assert!(saved_count.is_ok(), "save_q3config should write temp file");
        let expected_entries = source_binds.export_bindings().len() + 2;
        assert_eq!(saved_count, Ok(expected_entries));

        let mut reloaded = ClientKeyBinds::with_q3_defaults();
        let loaded_snap = reloaded.load_q3config(&path);
        let _ = fs::remove_file(&path);

        let Ok(snap) = loaded_snap else {
            panic!("load_q3config failed: {loaded_snap:?}");
        };

        assert_eq!(
            reloaded.keys().get_binding(i32::from(b'f')),
            Some("weapon 7; +attack")
        );
        assert_eq!(
            reloaded.keys().get_binding(i32::from(b'w')),
            Some("+forward")
        );
        assert_eq!(reloaded.keys().get_binding(K_F2), None);
        assert_eq!(reloaded.export_bindings(), source_binds.export_bindings());

        assert!(
            snap.archived_cvars
                .contains(&("cg_fov".to_owned(), "105".to_owned())),
            "archived cvar cg_fov must round-trip"
        );
        assert!(
            snap.archived_cvars
                .contains(&("sensitivity".to_owned(), "3.5".to_owned())),
            "archived cvar sensitivity must round-trip"
        );
        assert!(
            !snap
                .archived_cvars
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("cl_cdkey")),
            "cl_cdkey must never be written to q3config.cfg"
        );
        assert!(
            !snap
                .archived_cvars
                .iter()
                .any(|(name, _)| name == "temp_non_archived"),
            "non-archived cvar must not be persisted"
        );
    }

    #[test]
    fn load_q3config_missing_file_returns_file_not_found_and_preserves_state() {
        let missing = unique_temp_config_path("does_not_exist");
        let mut binds = ClientKeyBinds::with_q3_defaults();

        let result = binds.load_q3config(&missing);
        assert!(
            matches!(result, Err(ConfigIoError::FileNotFound(_))),
            "missing q3config.cfg should yield ConfigIoError::FileNotFound, got {result:?}"
        );
        assert_eq!(binds.keys().get_binding(i32::from(b'w')), Some("+forward"));
    }

    #[test]
    fn console_latched_held_action_and_keys_mut_accessors_work() {
        let mut binds = ClientKeyBinds::default();
        binds.keys_mut().set_binding(i32::from(b'x'), "echo direct");
        assert_eq!(
            binds.keys().get_binding(i32::from(b'x')),
            Some("echo direct")
        );

        binds
            .held_actions_mut()
            .set_action(HeldAction::Forward, None, KeyEdge::Pressed);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (127, 0, 0, 0)
        );

        // Console release (`key: None`) unsticks both key-held and console-latched holds.
        let _ = binds.handle_key_edge(i32::from(b'w'), KeyEdge::Pressed);
        binds
            .held_actions_mut()
            .set_action(HeldAction::Forward, None, KeyEdge::Released);
        assert_eq!(
            binds.held_actions().to_usercmd_axes(RunMode::AlwaysRun),
            (0, 0, 0, 0)
        );
    }
}
