//! Native Rust port of Quake III Arena's Q3UI menu screens.
//!
//! Ports the menu navigation stack and screen state machines from:
//! - `code/q3_ui/ui_menu.c` ([`MainMenuState`])
//! - `code/q3_ui/ui_ingame.c` ([`InGameMenuState`])
//! - `code/q3_ui/ui_confirm.c` ([`ConfirmMenuState`])
//! - `code/q3_ui/ui_startserver.c` ([`StartServerMenuState`])
//! - `code/q3_ui/ui_servers2.c` ([`ServerBrowserState`])

use std::cmp::Ordering;
use std::fmt;

use ioq3_qcommon::q_shared::{info_value_for_key, q_clean_str};

use crate::gameinfo::{MAX_ARENAS, UiMemoryPool};
pub use crate::qmenu::MAX_MENUDEPTH;
use crate::qmenu::{
    COLOR_RED, K_DOWNARROW, K_ENTER, K_ESCAPE, K_KP_DOWNARROW, K_KP_ENTER, K_KP_LEFTARROW,
    K_KP_RIGHTARROW, K_KP_UPARROW, K_LEFTARROW, K_MOUSE1, K_MOUSE2, K_RIGHTARROW, K_TAB, K_UPARROW,
    MENU_BUZZ_SOUND, MENU_IN_SOUND, MENU_MOVE_SOUND, MENU_OUT_SOUND, MenuCommon, MenuFramework,
    MenuItem, MenuKind, QMF_CENTER_JUSTIFY, QMF_GRAYED, QMF_LEFT_JUSTIFY, QMF_PULSEIFFOCUS,
    TextKind,
};
use crate::text::ui_proportional_string_width;
use crate::types::{PROP_GAP_WIDTH, UI_CENTER, UI_DROPSHADOW, UI_LEFT, UI_SMALLFONT};

// ---------------------------------------------------------------------------
// Constants mirrored from code/q3_ui/ui_*.c
// ---------------------------------------------------------------------------

/// Vertical spacing between main menu entries (`MAIN_MENU_VERTICAL_SPACING` in `ui_menu.c`).
pub const MAIN_MENU_VERTICAL_SPACING: i32 = 34;
/// Initial Y coordinate for the first main menu item (`ui_menu.c`).
pub const MAIN_MENU_START_Y: i32 = 134;
/// 3D banner model registered by `MainMenu_Cache` (`ui_menu.c`).
pub const MAIN_BANNER_MODEL: &str = "models/mapobjects/banner/banner5.md3";

/// Main menu item ID: Single Player (`ID_SINGLEPLAYER`).
pub const ID_SINGLEPLAYER: i32 = 10;
/// Main menu item ID: Multiplayer (`ID_MULTIPLAYER`).
pub const ID_MULTIPLAYER: i32 = 11;
/// Main menu item ID: Setup (`ID_SETUP`).
pub const ID_SETUP: i32 = 12;
/// Main menu item ID: Demos (`ID_DEMOS`).
pub const ID_DEMOS: i32 = 13;
/// Main menu item ID: Cinematics (`ID_CINEMATICS`).
pub const ID_CINEMATICS: i32 = 14;
/// Main menu item ID: Team Arena (`ID_TEAMARENA`).
pub const ID_TEAMARENA: i32 = 15;
/// Main menu item ID: Mods (`ID_MODS`).
pub const ID_MODS: i32 = 16;
/// Main menu item ID: Exit (`ID_EXIT`).
pub const ID_EXIT: i32 = 17;

/// Vertical spacing between in-game menu entries (`INGAME_MENU_VERTICAL_SPACING` in `ui_ingame.c`).
pub const INGAME_MENU_VERTICAL_SPACING: i32 = 28;
/// Initial Y coordinate for the first in-game menu item (`ui_ingame.c`).
pub const INGAME_MENU_START_Y: i32 = 88;
/// In-game overlay frame shader (`INGAME_FRAME` in `ui_ingame.c`).
pub const INGAME_FRAME: &str = "menu/art/addbotframe";

/// In-game menu item ID: Join / Team (`ID_TEAM`).
pub const ID_INGAME_TEAM: i32 = 10;
/// In-game menu item ID: Add Bots (`ID_ADDBOTS`).
pub const ID_INGAME_ADDBOTS: i32 = 11;
/// In-game menu item ID: Setup (`ID_SETUP`).
pub const ID_INGAME_SETUP: i32 = 13;
/// In-game menu item ID: Leave Arena (`ID_LEAVEARENA`).
pub const ID_INGAME_LEAVEARENA: i32 = 15;
/// In-game menu item ID: Restart Arena (`ID_RESTART`).
pub const ID_INGAME_RESTART: i32 = 16;
/// In-game menu item ID: Exit Game (`ID_QUIT`).
pub const ID_INGAME_QUIT: i32 = 17;
/// In-game menu item ID: Resume Game (`ID_RESUME`).
pub const ID_INGAME_RESUME: i32 = 18;

/// Confirmation modal background shader (`ART_CONFIRM_FRAME` in `ui_confirm.c`).
pub const ART_CONFIRM_FRAME: &str = "menu/art/cut_frame";
/// Confirmation menu item ID: NO (`ID_CONFIRM_NO`).
pub const ID_CONFIRM_NO: i32 = 10;
/// Confirmation menu item ID: YES (`ID_CONFIRM_YES`).
pub const ID_CONFIRM_YES: i32 = 11;

/// Start-server map grid rows (`MAX_MAPROWS` in `ui_startserver.c`).
pub const MAX_MAPROWS: usize = 2;
/// Start-server map grid columns (`MAX_MAPCOLS` in `ui_startserver.c`).
pub const MAX_MAPCOLS: usize = 2;
/// Start-server maps shown per page (`MAX_MAPSPERPAGE` in `ui_startserver.c`).
pub const MAX_MAPSPERPAGE: usize = MAX_MAPROWS * MAX_MAPCOLS;

/// Bitmask for Free For All (`1 << GT_FFA`).
pub const GAMETYPE_BIT_FFA: u32 = 1 << 0;
/// Bitmask for Tournament (`1 << GT_TOURNAMENT`).
pub const GAMETYPE_BIT_TOURNAMENT: u32 = 1 << 1;
/// Bitmask for Single Player (`1 << GT_SINGLE_PLAYER`).
pub const GAMETYPE_BIT_SINGLE_PLAYER: u32 = 1 << 2;
/// Bitmask for Team Deathmatch (`1 << GT_TEAM`).
pub const GAMETYPE_BIT_TEAM: u32 = 1 << 3;
/// Bitmask for Capture the Flag (`1 << GT_CTF`).
pub const GAMETYPE_BIT_CTF: u32 = 1 << 4;

/// Maximum fraglimit or timelimit allowed in `ui_startserver.c`.
pub const MAX_SERVER_LIMIT: u32 = 999;
/// Maximum CTF capturelimit allowed in `ui_startserver.c`.
pub const MAX_CAPTURE_LIMIT: u32 = 100;

// ---------------------------------------------------------------------------
// 1. Unified menu command / navigation protocol
// ---------------------------------------------------------------------------

/// Identifiers for native Q3UI menu screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuId {
    /// Top-level title screen (`ui_menu.c`).
    Main,
    /// Single-player tier / arena select screen (`ui_splevel.c`).
    SinglePlayer,
    /// Create-server map and match setup screen (`ui_startserver.c`).
    StartServer,
    /// Multiplayer server browser (`ui_servers2.c`).
    ServerBrowser,
    /// In-game pause overlay (`ui_ingame.c`).
    InGame,
    /// Exit-game confirmation modal (`ui_confirm.c`).
    ConfirmQuit,
    /// Disconnect confirmation modal (`ui_confirm.c`).
    ConfirmDisconnect,
    /// Setup screen (`ui_setup.c`).
    Setup,
    /// Demo playback browser (`ui_demos.c`).
    Demos,
    /// Cinematics viewer (`ui_cinematics.c`).
    Cinematics,
    /// Mods browser (`ui_mods.c`).
    Mods,
    /// In-game team/join selector (`ui_team.c`).
    TeamSelect,
    /// In-game add-bots selector (`ui_addbots.c`).
    AddBots,
}

impl MenuId {
    /// Returns whether this menu renders fullscreen under the given client connection state.
    ///
    /// Mirrors Q3A's `menu.fullscreen` flags: `InGame` and its child overlays render
    /// transparently over the 3D scene, while confirmation modals are fullscreen only when
    /// disconnected (`cstate.connState < CA_CONNECTED` in `ui_confirm.c`).
    #[must_use]
    pub const fn is_fullscreen(self, connection: ConnectionState) -> bool {
        match self {
            Self::InGame | Self::TeamSelect | Self::AddBots => false,
            Self::ConfirmQuit | Self::ConfirmDisconnect => {
                matches!(connection, ConnectionState::Disconnected)
            }
            Self::Main
            | Self::SinglePlayer
            | Self::StartServer
            | Self::ServerBrowser
            | Self::Setup
            | Self::Demos
            | Self::Cinematics
            | Self::Mods => true,
        }
    }
}

/// UI feedback sounds corresponding to `menu_*_sound` in `ui_qmenu.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuSound {
    /// Cursor movement or spin-control step (`menu_move_sound`).
    Move,
    /// Menu activation or enter (`menu_in_sound`).
    Select,
    /// Boundary hit or invalid action (`menu_buzz_sound`).
    Buzz,
    /// Menu exit or pop (`menu_out_sound`).
    Exit,
}

impl MenuSound {
    /// Converts this cue to the corresponding `crate::qmenu` sound handle constant.
    #[must_use]
    pub const fn to_qmenu_sound(self) -> i32 {
        match self {
            Self::Move => MENU_MOVE_SOUND,
            Self::Select => MENU_IN_SOUND,
            Self::Buzz => MENU_BUZZ_SOUND,
            Self::Exit => MENU_OUT_SOUND,
        }
    }
}

/// Action produced by handling a key event or activating a menu widget.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MenuAction {
    /// No navigation transition or command occurred.
    #[default]
    None,
    /// Push a screen onto the menu stack (`UI_PushMenu`).
    Push(MenuId),
    /// Pop the active screen (`UI_PopMenu`).
    Pop,
    /// Clear the menu stack and release UI key capture (`UI_ForceMenuOff`).
    ForceOff,
    /// Execute a console command (`trap_Cmd_ExecuteText(EXEC_APPEND, ...)`).
    ExecCommand(String),
    /// Play a local UI sound effect without changing the menu stack.
    PlaySound(MenuSound),
}

/// High-level input keys routed into native Q3UI menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuInputKey {
    /// Up arrow / keypad up.
    Up,
    /// Down arrow / keypad down / tab.
    Down,
    /// Left arrow / keypad left.
    Left,
    /// Right arrow / keypad right.
    Right,
    /// Enter / keypad enter.
    Enter,
    /// Escape / right mouse button back.
    Escape,
    /// Left mouse button click.
    Mouse1,
    /// Printable character hotkey (such as `'y'` / `'n'`).
    Char(char),
}

impl MenuInputKey {
    /// Maps a Quake III key code from `crate::qmenu` into a [`MenuInputKey`].
    #[must_use]
    pub fn from_qmenu_key(key: i32) -> Option<Self> {
        match key {
            K_UPARROW | K_KP_UPARROW => Some(Self::Up),
            K_DOWNARROW | K_KP_DOWNARROW | K_TAB => Some(Self::Down),
            K_LEFTARROW | K_KP_LEFTARROW => Some(Self::Left),
            K_RIGHTARROW | K_KP_RIGHTARROW => Some(Self::Right),
            K_ENTER | K_KP_ENTER => Some(Self::Enter),
            K_ESCAPE | K_MOUSE2 => Some(Self::Escape),
            K_MOUSE1 => Some(Self::Mouse1),
            0x20..=0x7e => u8::try_from(key).ok().map(|b| Self::Char(char::from(b))),
            _ => None,
        }
    }
}

/// Client connection state relevant to menu fullscreen and Escape behavior.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    /// Disconnected at the title screen (`CA_DISCONNECTED`).
    #[default]
    Disconnected,
    /// Connected to a local or remote server (`>= CA_CONNECTED`).
    Connected,
}

/// Behavior when `Escape` is pressed on [`MenuId::Main`] while disconnected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MainEscapePolicy {
    /// Remain on [`MenuId::Main`] without dismissing the UI (mirrors `SCR_DrawScreenField`).
    #[default]
    StayOnMain,
    /// Push [`MenuId::ConfirmQuit`] to ask whether to exit the game.
    PromptQuit,
}

/// Errors produced by [`MenuStack`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuStackError {
    /// Attempting to push beyond [`MAX_MENUDEPTH`] (`UI_PushMenu: menu stack overflow`).
    Overflow,
}

impl fmt::Display for MenuStackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("UI_PushMenu: menu stack overflow"),
        }
    }
}

impl std::error::Error for MenuStackError {}

/// Navigation stack mirroring `uis.stack[MAX_MENUDEPTH]` and `uis.menusp`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuStack {
    stack: Vec<MenuId>,
    connection: ConnectionState,
    main_escape_policy: MainEscapePolicy,
}

impl MenuStack {
    /// Creates an empty menu stack in the disconnected state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an empty menu stack with the specified client connection state.
    #[must_use]
    pub fn with_connection(connection: ConnectionState) -> Self {
        Self {
            stack: Vec::new(),
            connection,
            main_escape_policy: MainEscapePolicy::default(),
        }
    }

    /// Returns a stack configured with the given disconnected-Main Escape policy.
    #[must_use]
    pub const fn with_main_escape_policy(mut self, policy: MainEscapePolicy) -> Self {
        self.main_escape_policy = policy;
        self
    }

    /// Returns the current client connection state.
    #[must_use]
    pub const fn connection(&self) -> ConnectionState {
        self.connection
    }

    /// Updates the client connection state.
    pub const fn set_connection(&mut self, connection: ConnectionState) {
        self.connection = connection;
    }

    /// Returns the Escape policy applied on [`MenuId::Main`] when disconnected.
    #[must_use]
    pub const fn main_escape_policy(&self) -> MainEscapePolicy {
        self.main_escape_policy
    }

    /// Sets the Escape policy applied on [`MenuId::Main`] when disconnected.
    pub const fn set_main_escape_policy(&mut self, policy: MainEscapePolicy) {
        self.main_escape_policy = policy;
    }

    /// Number of menus currently pushed onto the stack (`uis.menusp`).
    #[must_use]
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Slice of stacked menus from bottom to active top.
    #[must_use]
    pub fn entries(&self) -> &[MenuId] {
        &self.stack
    }

    /// Returns the currently active menu (`uis.activemenu`).
    #[must_use]
    pub fn active_menu(&self) -> Option<MenuId> {
        self.stack.last().copied()
    }

    /// Returns `true` when the active menu renders fullscreen (`UI_IsFullscreen`).
    #[must_use]
    pub fn is_fullscreen(&self) -> bool {
        self.active_menu()
            .is_some_and(|menu| menu.is_fullscreen(self.connection))
    }

    /// Pushes `menu` onto the stack (`UI_PushMenu`).
    ///
    /// If `menu` is already present on the stack, unwinds back to that entry without
    /// duplicating it, matching `UI_PushMenu`'s hotkey re-entry rule.
    ///
    /// # Errors
    ///
    /// Returns [`MenuStackError::Overflow`] if the stack already holds [`MAX_MENUDEPTH`]
    /// distinct menus.
    pub fn push(&mut self, menu: MenuId) -> Result<(), MenuStackError> {
        if let Some(pos) = self.stack.iter().position(|&existing| existing == menu) {
            self.stack.truncate(pos + 1);
            return Ok(());
        }
        if self.stack.len() >= MAX_MENUDEPTH {
            return Err(MenuStackError::Overflow);
        }
        self.stack.push(menu);
        Ok(())
    }

    /// Pops and returns the active menu (`UI_PopMenu`), or `None` when empty.
    pub fn pop(&mut self) -> Option<MenuId> {
        self.stack.pop()
    }

    /// Clears the entire stack (`UI_ForceMenuOff`).
    pub fn force_off(&mut self) {
        self.stack.clear();
    }

    /// Applies a [`MenuAction`] to the stack, returning the resulting action.
    ///
    /// `Push` pushes onto the stack (returning `PlaySound(Buzz)` on overflow), `Pop` pops
    /// respecting the disconnected-Main guard, and `ForceOff` clears the stack.
    pub fn apply_action(&mut self, action: MenuAction) -> MenuAction {
        match action {
            MenuAction::Push(menu) => match self.push(menu) {
                Ok(()) => MenuAction::Push(menu),
                Err(MenuStackError::Overflow) => MenuAction::PlaySound(MenuSound::Buzz),
            },
            MenuAction::Pop => self.pop_with_guard(),
            MenuAction::ForceOff => {
                self.force_off();
                MenuAction::ForceOff
            }
            other => other,
        }
    }

    /// Handles stack-level key input (notably `Escape`).
    ///
    /// Enforces the Q3A rule that pressing `Escape` on [`MenuId::Main`] while disconnected
    /// never closes the main menu: under [`MainEscapePolicy::StayOnMain`] it remains on
    /// `Main`, and under [`MainEscapePolicy::PromptQuit`] it pushes [`MenuId::ConfirmQuit`].
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        if key != MenuInputKey::Escape {
            return MenuAction::None;
        }

        match self.active_menu() {
            None => {
                let target = match self.connection {
                    ConnectionState::Disconnected => MenuId::Main,
                    ConnectionState::Connected => MenuId::InGame,
                };
                match self.push(target) {
                    Ok(()) => MenuAction::Push(target),
                    Err(MenuStackError::Overflow) => MenuAction::PlaySound(MenuSound::Buzz),
                }
            }
            Some(MenuId::Main)
                if self.connection == ConnectionState::Disconnected && self.stack.len() == 1 =>
            {
                match self.main_escape_policy {
                    MainEscapePolicy::StayOnMain => MenuAction::None,
                    MainEscapePolicy::PromptQuit => match self.push(MenuId::ConfirmQuit) {
                        Ok(()) => MenuAction::Push(MenuId::ConfirmQuit),
                        Err(MenuStackError::Overflow) => MenuAction::PlaySound(MenuSound::Buzz),
                    },
                }
            }
            Some(_) => self.pop_with_guard(),
        }
    }

    fn pop_with_guard(&mut self) -> MenuAction {
        if self.active_menu() == Some(MenuId::Main)
            && self.connection == ConnectionState::Disconnected
            && self.stack.len() == 1
        {
            return MenuAction::None;
        }
        let _ = self.stack.pop();
        if self.stack.is_empty() {
            MenuAction::ForceOff
        } else {
            MenuAction::Pop
        }
    }
}

// ---------------------------------------------------------------------------
// 2. MainMenuState (code/q3_ui/ui_menu.c)
// ---------------------------------------------------------------------------

/// Full retail versus demo mode (`uis.demoversion` in `ui_menu.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DemoMode {
    /// Full retail Quake III Arena menu (includes `Mods`).
    #[default]
    Full,
    /// Demo build (omits `Mods` and `Team Arena`).
    Demo,
}

/// Whether the `missionpack` (Team Arena) expansion is installed (`UI_TeamArenaExists`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamArenaPresence {
    /// Base Quake III Arena without Team Arena.
    #[default]
    Absent,
    /// Team Arena expansion detected.
    Present,
}

/// Logical entries in the Quake III Arena main menu (`ui_menu.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MainMenuItemId {
    /// `SINGLE PLAYER` (`ID_SINGLEPLAYER`).
    SinglePlayer,
    /// `MULTIPLAYER` (`ID_MULTIPLAYER`).
    Multiplayer,
    /// `SETUP` (`ID_SETUP`).
    Setup,
    /// `DEMOS` (`ID_DEMOS`).
    Demos,
    /// `CINEMATICS` (`ID_CINEMATICS`).
    Cinematics,
    /// `TEAM ARENA` (`ID_TEAMARENA`, optional).
    TeamArena,
    /// `MODS` (`ID_MODS`).
    Mods,
    /// `EXIT` (`ID_EXIT`).
    Exit,
}

impl MainMenuItemId {
    /// Returns the C `ID_*` integer identifier from `ui_menu.c`.
    #[must_use]
    pub const fn id(self) -> i32 {
        match self {
            Self::SinglePlayer => ID_SINGLEPLAYER,
            Self::Multiplayer => ID_MULTIPLAYER,
            Self::Setup => ID_SETUP,
            Self::Demos => ID_DEMOS,
            Self::Cinematics => ID_CINEMATICS,
            Self::TeamArena => ID_TEAMARENA,
            Self::Mods => ID_MODS,
            Self::Exit => ID_EXIT,
        }
    }

    /// Returns the display label from `ui_menu.c`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SinglePlayer => "SINGLE PLAYER",
            Self::Multiplayer => "MULTIPLAYER",
            Self::Setup => "SETUP",
            Self::Demos => "DEMOS",
            Self::Cinematics => "CINEMATICS",
            Self::TeamArena => "TEAM ARENA",
            Self::Mods => "MODS",
            Self::Exit => "EXIT",
        }
    }

    /// Returns the [`MenuAction`] dispatched by `Main_MenuEvent` on activation.
    #[must_use]
    pub fn action(self) -> MenuAction {
        match self {
            Self::SinglePlayer => MenuAction::Push(MenuId::SinglePlayer),
            Self::Multiplayer => MenuAction::Push(MenuId::ServerBrowser),
            Self::Setup => MenuAction::Push(MenuId::Setup),
            Self::Demos => MenuAction::Push(MenuId::Demos),
            Self::Cinematics => MenuAction::Push(MenuId::Cinematics),
            Self::TeamArena => {
                MenuAction::ExecCommand("set fs_game missionpack; vid_restart;\n".to_string())
            }
            Self::Mods => MenuAction::Push(MenuId::Mods),
            Self::Exit => MenuAction::Push(MenuId::ConfirmQuit),
        }
    }
}

/// Positioned entry in [`MainMenuState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MainMenuEntry {
    /// Logical item identifier.
    pub item: MainMenuItemId,
    /// Virtual 640x480 X coordinate (`320`).
    pub x: i32,
    /// Virtual 640x480 Y coordinate (starting at `134`, stepping by `34`).
    pub y: i32,
    /// Display string.
    pub label: &'static str,
}

/// State of the Quake III Arena main title menu (`code/q3_ui/ui_menu.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainMenuState {
    items: Vec<MainMenuEntry>,
    cursor: usize,
}

impl Default for MainMenuState {
    fn default() -> Self {
        Self::new()
    }
}

impl MainMenuState {
    /// Creates the standard 7-item Q3A main menu (`Single Player` through `Exit`).
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(DemoMode::Full, TeamArenaPresence::Absent)
    }

    /// Creates a main menu configured for retail/demo mode and optional Team Arena entry.
    #[must_use]
    pub fn with_options(demo_mode: DemoMode, team_arena: TeamArenaPresence) -> Self {
        let mut ids = vec![
            MainMenuItemId::SinglePlayer,
            MainMenuItemId::Multiplayer,
            MainMenuItemId::Setup,
            MainMenuItemId::Demos,
            MainMenuItemId::Cinematics,
        ];
        if demo_mode == DemoMode::Full && team_arena == TeamArenaPresence::Present {
            ids.push(MainMenuItemId::TeamArena);
        }
        if demo_mode == DemoMode::Full {
            ids.push(MainMenuItemId::Mods);
        }
        ids.push(MainMenuItemId::Exit);

        let mut y = MAIN_MENU_START_Y;
        let mut items = Vec::with_capacity(ids.len());
        for (idx, item) in ids.into_iter().enumerate() {
            if idx > 0 {
                y += MAIN_MENU_VERTICAL_SPACING;
            }
            items.push(MainMenuEntry {
                item,
                x: 320,
                y,
                label: item.label(),
            });
        }

        Self { items, cursor: 0 }
    }

    /// Returns all entries in top-to-bottom layout order.
    #[must_use]
    pub fn items(&self) -> &[MainMenuEntry] {
        &self.items
    }

    /// Returns the currently highlighted item index.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the currently highlighted menu entry.
    #[must_use]
    pub fn selected_item(&self) -> Option<&MainMenuEntry> {
        self.items.get(self.cursor)
    }

    /// Moves the cursor directly to `index`, returning `Some(MenuSound::Move)` if changed.
    pub fn select_index(&mut self, index: usize) -> Option<MenuSound> {
        if index >= self.items.len() {
            return None;
        }
        if self.cursor == index {
            return None;
        }
        self.cursor = index;
        Some(MenuSound::Move)
    }

    /// Moves the cursor to the entry matching `item`, returning `Some(MenuSound::Move)` if changed.
    pub fn select_by_id(&mut self, item: MainMenuItemId) -> Option<MenuSound> {
        let index = self.items.iter().position(|entry| entry.item == item)?;
        self.select_index(index)
    }

    /// Activates the currently highlighted main menu entry.
    #[must_use]
    pub fn activate_selected(&self) -> MenuAction {
        self.selected_item()
            .map_or(MenuAction::None, |entry| entry.item.action())
    }

    /// Processes keyboard/mouse input for the main menu (`wrapAround = qtrue`).
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        if self.items.is_empty() {
            return MenuAction::None;
        }
        match key {
            MenuInputKey::Up => {
                self.cursor = if self.cursor == 0 {
                    self.items.len() - 1
                } else {
                    self.cursor - 1
                };
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Down => {
                self.cursor = (self.cursor + 1) % self.items.len();
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.activate_selected(),
            MenuInputKey::Left
            | MenuInputKey::Right
            | MenuInputKey::Escape
            | MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    /// Builds a [`MenuFramework`] populated with `MTYPE_PTEXT` items matching `UI_MainMenu`.
    #[must_use]
    pub fn to_menu_framework(&self) -> MenuFramework {
        let mut framework = MenuFramework::new(true, true, true);
        let style = UI_CENTER | UI_DROPSHADOW;
        for entry in &self.items {
            let item = MenuItem {
                common: MenuCommon {
                    id: entry.item.id(),
                    name: String::new(),
                    x: entry.x,
                    y: entry.y,
                    flags: QMF_CENTER_JUSTIFY | QMF_PULSEIFFOCUS,
                    ..MenuCommon::default()
                },
                kind: MenuKind::Text {
                    string: entry.label.to_string(),
                    style,
                    color: COLOR_RED,
                    text_kind: TextKind::Proportional,
                },
                callback: None,
                statusbar: None,
            };
            let _ = framework.add_item(item);
        }
        if let Ok(cursor) = i32::try_from(self.cursor) {
            let _ = framework.set_cursor(cursor);
        }
        framework
    }
}

// ---------------------------------------------------------------------------
// 3. InGameMenuState (code/q3_ui/ui_ingame.c)
// ---------------------------------------------------------------------------

/// Whether the local client is also running the server (`sv_running` in `ui_ingame.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerHosting {
    /// Local listen server (`sv_running != 0`).
    #[default]
    LocalServer,
    /// Connected to a remote server (`sv_running == 0`).
    RemoteClient,
}

/// Whether bot commands are enabled (`bot_enable` and non-SP in `ui_ingame.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BotAvailability {
    /// Adding bots is allowed.
    #[default]
    Enabled,
    /// Adding bots is disabled or unavailable in single-player tier mode.
    Disabled,
}

/// Interactive availability state for a menu item (`QMF_GRAYED` vs enabled).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ItemState {
    /// Item can be focused and activated.
    #[default]
    Enabled,
    /// Item is grayed out and skipped during cursor navigation.
    Grayed,
}

/// Logical entries in the Quake III Arena in-game menu (`ui_ingame.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InGameMenuItemId {
    /// Resume playing (`RESUME GAME` -> `ForceOff`).
    ResumeGame,
    /// Join game or change team (`START` / Join / Team -> `Push(TeamSelect)`).
    Team,
    /// Open setup menu (`SETUP` -> `Push(Setup)`).
    Setup,
    /// Add bots to a local match (`ADD BOTS` -> `Push(AddBots)`).
    AddBots,
    /// Restart current map (`RESTART ARENA` -> `ExecCommand("map_restart 0\n")`).
    RestartArena,
    /// Disconnect from match (`LEAVE ARENA` -> `ExecCommand("disconnect\n")`).
    LeaveArena,
    /// Exit game confirmation (`EXIT GAME` -> `Push(ConfirmQuit)`).
    ExitGame,
}

impl InGameMenuItemId {
    /// Returns the C `ID_*` integer identifier from `ui_ingame.c`.
    #[must_use]
    pub const fn id(self) -> i32 {
        match self {
            Self::Team => ID_INGAME_TEAM,
            Self::AddBots => ID_INGAME_ADDBOTS,
            Self::Setup => ID_INGAME_SETUP,
            Self::RestartArena => ID_INGAME_RESTART,
            Self::ResumeGame => ID_INGAME_RESUME,
            Self::LeaveArena => ID_INGAME_LEAVEARENA,
            Self::ExitGame => ID_INGAME_QUIT,
        }
    }

    /// Returns the display label for the item.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ResumeGame => "RESUME GAME",
            Self::Team => "START",
            Self::Setup => "SETUP",
            Self::AddBots => "ADD BOTS",
            Self::RestartArena => "RESTART ARENA",
            Self::LeaveArena => "LEAVE ARENA",
            Self::ExitGame => "EXIT GAME",
        }
    }

    /// Returns the [`MenuAction`] emitted when this item is activated.
    #[must_use]
    pub fn action(self) -> MenuAction {
        match self {
            Self::ResumeGame => MenuAction::ForceOff,
            Self::Team => MenuAction::Push(MenuId::TeamSelect),
            Self::Setup => MenuAction::Push(MenuId::Setup),
            Self::AddBots => MenuAction::Push(MenuId::AddBots),
            Self::RestartArena => MenuAction::ExecCommand("map_restart 0\n".to_string()),
            Self::LeaveArena => MenuAction::ExecCommand("disconnect\n".to_string()),
            Self::ExitGame => MenuAction::Push(MenuId::ConfirmQuit),
        }
    }
}

/// Positioned entry in [`InGameMenuState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InGameMenuEntry {
    /// Logical item identifier.
    pub item: InGameMenuItemId,
    /// Virtual 640x480 X coordinate (`320`).
    pub x: i32,
    /// Virtual 640x480 Y coordinate.
    pub y: i32,
    /// Display string.
    pub label: &'static str,
    /// Enabled or grayed state.
    pub state: ItemState,
}

/// State of the Quake III Arena in-game pause menu (`code/q3_ui/ui_ingame.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InGameMenuState {
    items: Vec<InGameMenuEntry>,
    cursor: usize,
}

impl Default for InGameMenuState {
    fn default() -> Self {
        Self::new()
    }
}

impl InGameMenuState {
    /// Creates an in-game menu with local server hosting and bots enabled.
    #[must_use]
    pub fn new() -> Self {
        Self::with_context(ServerHosting::LocalServer, BotAvailability::Enabled)
    }

    /// Creates an in-game menu applying `ui_ingame.c`'s graying rules for host/bot availability.
    #[must_use]
    pub fn with_context(hosting: ServerHosting, bots: BotAvailability) -> Self {
        let ordered = [
            InGameMenuItemId::ResumeGame,
            InGameMenuItemId::Team,
            InGameMenuItemId::Setup,
            InGameMenuItemId::AddBots,
            InGameMenuItemId::RestartArena,
            InGameMenuItemId::LeaveArena,
            InGameMenuItemId::ExitGame,
        ];

        let mut y = INGAME_MENU_START_Y;
        let mut items = Vec::with_capacity(ordered.len());
        for (idx, item) in ordered.into_iter().enumerate() {
            if idx > 0 {
                y += INGAME_MENU_VERTICAL_SPACING;
            }
            let state = match item {
                InGameMenuItemId::AddBots
                    if hosting == ServerHosting::RemoteClient
                        || bots == BotAvailability::Disabled =>
                {
                    ItemState::Grayed
                }
                InGameMenuItemId::RestartArena if hosting == ServerHosting::RemoteClient => {
                    ItemState::Grayed
                }
                _ => ItemState::Enabled,
            };
            items.push(InGameMenuEntry {
                item,
                x: 320,
                y,
                label: item.label(),
                state,
            });
        }

        let cursor = items
            .iter()
            .position(|entry| entry.state == ItemState::Enabled)
            .unwrap_or(0);

        Self { items, cursor }
    }

    /// Returns all entries in top-to-bottom layout order.
    #[must_use]
    pub fn items(&self) -> &[InGameMenuEntry] {
        &self.items
    }

    /// Returns the currently highlighted item index.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the currently highlighted menu entry.
    #[must_use]
    pub fn selected_item(&self) -> Option<&InGameMenuEntry> {
        self.items.get(self.cursor)
    }

    /// Moves the cursor to `index` if enabled, returning `Some(MenuSound::Move)` on change.
    pub fn select_index(&mut self, index: usize) -> Option<MenuSound> {
        let entry = self.items.get(index)?;
        if entry.state == ItemState::Grayed || self.cursor == index {
            return None;
        }
        self.cursor = index;
        Some(MenuSound::Move)
    }

    /// Moves the cursor to the entry matching `item` if enabled.
    pub fn select_by_id(&mut self, item: InGameMenuItemId) -> Option<MenuSound> {
        let index = self.items.iter().position(|entry| entry.item == item)?;
        self.select_index(index)
    }

    /// Activates the currently highlighted in-game item.
    #[must_use]
    pub fn activate_selected(&self) -> MenuAction {
        match self.selected_item() {
            Some(entry) if entry.state == ItemState::Enabled => entry.item.action(),
            Some(_) => MenuAction::PlaySound(MenuSound::Buzz),
            None => MenuAction::None,
        }
    }

    /// Processes keyboard/mouse input for the in-game menu, skipping grayed entries.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up => self.step_cursor(CursorStep::Backward),
            MenuInputKey::Down => self.step_cursor(CursorStep::Forward),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.activate_selected(),
            MenuInputKey::Escape => MenuAction::ForceOff,
            MenuInputKey::Left | MenuInputKey::Right | MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    /// Builds a non-fullscreen [`MenuFramework`] mirroring `InGame_MenuInit`.
    #[must_use]
    pub fn to_menu_framework(&self) -> MenuFramework {
        let mut framework = MenuFramework::new(false, false, true);
        let style = UI_CENTER | UI_SMALLFONT;
        for entry in &self.items {
            let mut flags = QMF_CENTER_JUSTIFY | QMF_PULSEIFFOCUS;
            if entry.state == ItemState::Grayed {
                flags |= QMF_GRAYED;
            }
            let item = MenuItem {
                common: MenuCommon {
                    id: entry.item.id(),
                    name: String::new(),
                    x: entry.x,
                    y: entry.y,
                    flags,
                    ..MenuCommon::default()
                },
                kind: MenuKind::Text {
                    string: entry.label.to_string(),
                    style,
                    color: COLOR_RED,
                    text_kind: TextKind::Proportional,
                },
                callback: None,
                statusbar: None,
            };
            let _ = framework.add_item(item);
        }
        if let Ok(cursor) = i32::try_from(self.cursor) {
            let _ = framework.set_cursor(cursor);
        }
        framework
    }

    fn step_cursor(&mut self, direction: CursorStep) -> MenuAction {
        let len = self.items.len();
        if len == 0 {
            return MenuAction::None;
        }
        for offset in 1..=len {
            let candidate = match direction {
                CursorStep::Forward => (self.cursor + offset) % len,
                CursorStep::Backward => (self.cursor + len - offset) % len,
            };
            if self.items[candidate].state == ItemState::Enabled {
                if candidate == self.cursor {
                    return MenuAction::None;
                }
                self.cursor = candidate;
                return MenuAction::PlaySound(MenuSound::Move);
            }
        }
        MenuAction::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorStep {
    Forward,
    Backward,
}

// ---------------------------------------------------------------------------
// 4. ConfirmMenuState (code/q3_ui/ui_confirm.c)
// ---------------------------------------------------------------------------

/// Selection choice inside [`ConfirmMenuState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConfirmChoice {
    /// Confirm the prompted action (`ID_CONFIRM_YES`).
    Yes,
    /// Cancel and pop the confirmation dialog (`ID_CONFIRM_NO`, Q3A default).
    #[default]
    No,
}

impl ConfirmChoice {
    /// Toggles between [`Self::Yes`] and [`Self::No`].
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Yes => Self::No,
            Self::No => Self::Yes,
        }
    }
}

/// State of a YES/NO confirmation dialog (`code/q3_ui/ui_confirm.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmMenuState {
    question: String,
    selected: ConfirmChoice,
    on_confirm: MenuAction,
    connection: ConnectionState,
    yes_x: i32,
    slash_x: i32,
    no_x: i32,
}

impl ConfirmMenuState {
    /// Creates a confirmation dialog with cursor initially on [`ConfirmChoice::No`],
    /// matching `Menu_SetCursorToItem(&s_confirm.menu, &s_confirm.no)` in `ui_confirm.c`.
    #[must_use]
    pub fn new(
        question: impl Into<String>,
        on_confirm: MenuAction,
        connection: ConnectionState,
    ) -> Self {
        let n1 = ui_proportional_string_width(b"YES/NO");
        let n2 = ui_proportional_string_width(b"YES") + PROP_GAP_WIDTH;
        let n3 = ui_proportional_string_width(b"/") + PROP_GAP_WIDTH;
        let l1 = 320 - (n1 / 2);
        let l2 = l1 + n2;
        let l3 = l2 + n3;

        Self {
            question: question.into(),
            selected: ConfirmChoice::No,
            on_confirm,
            connection,
            yes_x: l1,
            slash_x: l2,
            no_x: l3,
        }
    }

    /// Creates the standard `"EXIT GAME?"` confirmation prompt producing `ExecCommand("quit\n")`.
    #[must_use]
    pub fn exit_game(connection: ConnectionState) -> Self {
        Self::new(
            "EXIT GAME?",
            MenuAction::ExecCommand("quit\n".to_string()),
            connection,
        )
    }

    /// Creates a `"LEAVE ARENA?"` confirmation prompt producing `ExecCommand("disconnect\n")`.
    #[must_use]
    pub fn disconnect(connection: ConnectionState) -> Self {
        Self::new(
            "LEAVE ARENA?",
            MenuAction::ExecCommand("disconnect\n".to_string()),
            connection,
        )
    }

    /// Creates a `"RESTART ARENA?"` confirmation prompt producing `ExecCommand("map_restart 0\n")`.
    #[must_use]
    pub fn restart_arena(connection: ConnectionState) -> Self {
        Self::new(
            "RESTART ARENA?",
            MenuAction::ExecCommand("map_restart 0\n".to_string()),
            connection,
        )
    }

    /// Returns the confirmation question text (e.g. `"EXIT GAME?"`).
    #[must_use]
    pub fn question(&self) -> &str {
        &self.question
    }

    /// Returns the currently highlighted choice (`YES` or `NO`).
    #[must_use]
    pub const fn selected(&self) -> ConfirmChoice {
        self.selected
    }

    /// Sets the highlighted choice directly.
    pub const fn select(&mut self, choice: ConfirmChoice) {
        self.selected = choice;
    }

    /// Returns `true` when fullscreen (disconnected), matching `ui_confirm.c`.
    #[must_use]
    pub const fn is_fullscreen(&self) -> bool {
        matches!(self.connection, ConnectionState::Disconnected)
    }

    /// Returns the virtual X coordinate of the `"/"` separator between `YES` and `NO`.
    #[must_use]
    pub const fn slash_x(&self) -> i32 {
        self.slash_x
    }

    /// Handles Left/Right/Up/Down/Y/N/Enter/Mouse1/Escape input (`ConfirmMenu_Key`).
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Left | MenuInputKey::Right | MenuInputKey::Up | MenuInputKey::Down => {
                self.selected = self.selected.toggle();
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Char('y' | 'Y') => {
                self.selected = ConfirmChoice::Yes;
                self.on_confirm.clone()
            }
            MenuInputKey::Char('n' | 'N') => {
                self.selected = ConfirmChoice::No;
                MenuAction::Pop
            }
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Enter | MenuInputKey::Mouse1 => match self.selected {
                ConfirmChoice::Yes => self.on_confirm.clone(),
                ConfirmChoice::No => MenuAction::Pop,
            },
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    /// Builds a [`MenuFramework`] with `YES` and `NO` items matching `UI_ConfirmMenu_Style`.
    #[must_use]
    pub fn to_menu_framework(&self) -> MenuFramework {
        let mut framework = MenuFramework::new(self.is_fullscreen(), false, true);
        let yes = MenuItem {
            common: MenuCommon {
                id: ID_CONFIRM_YES,
                name: String::new(),
                x: self.yes_x,
                y: 264,
                flags: QMF_LEFT_JUSTIFY | QMF_PULSEIFFOCUS,
                ..MenuCommon::default()
            },
            kind: MenuKind::Text {
                string: "YES".to_string(),
                style: UI_LEFT,
                color: COLOR_RED,
                text_kind: TextKind::Proportional,
            },
            callback: None,
            statusbar: None,
        };
        let no = MenuItem {
            common: MenuCommon {
                id: ID_CONFIRM_NO,
                name: String::new(),
                x: self.no_x,
                y: 264,
                flags: QMF_LEFT_JUSTIFY | QMF_PULSEIFFOCUS,
                ..MenuCommon::default()
            },
            kind: MenuKind::Text {
                string: "NO".to_string(),
                style: UI_LEFT,
                color: COLOR_RED,
                text_kind: TextKind::Proportional,
            },
            callback: None,
            statusbar: None,
        };
        let _ = framework.add_item(yes);
        let _ = framework.add_item(no);
        let target_id = match self.selected {
            ConfirmChoice::Yes => ID_CONFIRM_YES,
            ConfirmChoice::No => ID_CONFIRM_NO,
        };
        let _ = framework.set_cursor_to_item(target_id);
        framework
    }
}

// ---------------------------------------------------------------------------
// 5. StartServerMenuState (code/q3_ui/ui_startserver.c)
// ---------------------------------------------------------------------------

/// Playable Q3A gametypes selectable in start-server and server-browser menus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GameType {
    /// Free For All (`GT_FFA = 0`).
    #[default]
    FreeForAll,
    /// One-on-one Tournament (`GT_TOURNAMENT = 1`).
    Tournament,
    /// Team Deathmatch (`GT_TEAM = 3`).
    TeamDeathmatch,
    /// Capture the Flag (`GT_CTF = 4`).
    CaptureTheFlag,
}

impl GameType {
    /// Ordered list of selectable gametypes.
    pub const ALL: [Self; 4] = [
        Self::FreeForAll,
        Self::Tournament,
        Self::TeamDeathmatch,
        Self::CaptureTheFlag,
    ];

    /// Returns the Q3A `g_gametype` integer value (`GT_*`).
    #[must_use]
    pub const fn cvar_value(self) -> i32 {
        match self {
            Self::FreeForAll => 0,
            Self::Tournament => 1,
            Self::TeamDeathmatch => 3,
            Self::CaptureTheFlag => 4,
        }
    }

    /// Converts a `g_gametype` integer (`GT_*`) into a [`GameType`].
    #[must_use]
    pub const fn from_cvar_value(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::FreeForAll),
            1 => Some(Self::Tournament),
            3 => Some(Self::TeamDeathmatch),
            4 => Some(Self::CaptureTheFlag),
            _ => None,
        }
    }

    /// Returns the display label from `gametype_items` (`ui_startserver.c`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FreeForAll => "Free For All",
            Self::Tournament => "Tournament",
            Self::TeamDeathmatch => "Team Deathmatch",
            Self::CaptureTheFlag => "Capture the Flag",
        }
    }

    /// Returns the arena `type` filter bitmask (`StartServer_GametypeEvent`).
    ///
    /// In Q3A, `Free For All` matches maps tagged `ffa` or `single`.
    #[must_use]
    pub const fn match_bits(self) -> u32 {
        match self {
            Self::FreeForAll => GAMETYPE_BIT_FFA | GAMETYPE_BIT_SINGLE_PLAYER,
            Self::Tournament => GAMETYPE_BIT_TOURNAMENT,
            Self::TeamDeathmatch => GAMETYPE_BIT_TEAM,
            Self::CaptureTheFlag => GAMETYPE_BIT_CTF,
        }
    }

    /// Returns the master-server query token used by `globalservers` (`ui_servers2.c`).
    #[must_use]
    pub const fn master_token(self) -> &'static str {
        match self {
            Self::FreeForAll => "ffa",
            Self::Tournament => "tourney",
            Self::TeamDeathmatch => "team",
            Self::CaptureTheFlag => "ctf",
        }
    }

    /// Cycles to the next gametype with wrap-around.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::FreeForAll => Self::Tournament,
            Self::Tournament => Self::TeamDeathmatch,
            Self::TeamDeathmatch => Self::CaptureTheFlag,
            Self::CaptureTheFlag => Self::FreeForAll,
        }
    }

    /// Cycles to the previous gametype with wrap-around.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::FreeForAll => Self::CaptureTheFlag,
            Self::Tournament => Self::FreeForAll,
            Self::TeamDeathmatch => Self::Tournament,
            Self::CaptureTheFlag => Self::TeamDeathmatch,
        }
    }
}

/// Parses an arena `type` string into `GAMETYPE_BIT_*` flags (`GametypeBits` in `ui_startserver.c`).
#[must_use]
pub fn gametype_bits(type_str: &str) -> u32 {
    let mut bits = 0_u32;
    for token in type_str.split_ascii_whitespace() {
        if token.eq_ignore_ascii_case("ffa") {
            bits |= GAMETYPE_BIT_FFA;
        } else if token.eq_ignore_ascii_case("tourney") {
            bits |= GAMETYPE_BIT_TOURNAMENT;
        } else if token.eq_ignore_ascii_case("single") {
            bits |= GAMETYPE_BIT_SINGLE_PLAYER;
        } else if token.eq_ignore_ascii_case("team") {
            bits |= GAMETYPE_BIT_TEAM;
        } else if token.eq_ignore_ascii_case("ctf") {
            bits |= GAMETYPE_BIT_CTF;
        }
    }
    bits
}

/// Bot difficulty levels from `botSkill_list` in `ui_startserver.c` (`g_spSkill` 1..=5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BotSkill {
    /// Level 1: `"I Can Win"`.
    ICanWin,
    /// Level 2: `"Bring It On"` (Q3A default).
    #[default]
    BringItOn,
    /// Level 3: `"Hurt Me Plenty"`.
    HurtMePlenty,
    /// Level 4: `"Hardcore"`.
    Hardcore,
    /// Level 5: `"Nightmare!"`.
    Nightmare,
}

impl BotSkill {
    /// Returns the Q3A `g_spSkill` integer value (`1..=5`).
    #[must_use]
    pub const fn level(self) -> u8 {
        match self {
            Self::ICanWin => 1,
            Self::BringItOn => 2,
            Self::HurtMePlenty => 3,
            Self::Hardcore => 4,
            Self::Nightmare => 5,
        }
    }

    /// Converts a `1..=5` skill level into a [`BotSkill`].
    #[must_use]
    pub const fn from_level(level: u8) -> Option<Self> {
        match level {
            1 => Some(Self::ICanWin),
            2 => Some(Self::BringItOn),
            3 => Some(Self::HurtMePlenty),
            4 => Some(Self::Hardcore),
            5 => Some(Self::Nightmare),
            _ => None,
        }
    }

    /// Returns the display label from `botSkill_list`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ICanWin => "I Can Win",
            Self::BringItOn => "Bring It On",
            Self::HurtMePlenty => "Hurt Me Plenty",
            Self::Hardcore => "Hardcore",
            Self::Nightmare => "Nightmare!",
        }
    }

    /// Steps to the next higher skill level (wrapping around).
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::ICanWin => Self::BringItOn,
            Self::BringItOn => Self::HurtMePlenty,
            Self::HurtMePlenty => Self::Hardcore,
            Self::Hardcore => Self::Nightmare,
            Self::Nightmare => Self::ICanWin,
        }
    }

    /// Steps to the previous lower skill level (wrapping around).
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::ICanWin => Self::Nightmare,
            Self::BringItOn => Self::ICanWin,
            Self::HurtMePlenty => Self::BringItOn,
            Self::Hardcore => Self::HurtMePlenty,
            Self::Nightmare => Self::Hardcore,
        }
    }
}

/// Parsed arena entry from `scripts/arenas.txt` or `scripts/*.arena`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArenaEntry {
    /// Short map BSP name (`map`, e.g. `"q3dm17"`).
    pub map: String,
    /// Human-readable title (`longname`, e.g. `"The Longest Yard"`).
    pub longname: String,
    /// Default bot list for skirmish/single-player (`bots`).
    pub bots: Vec<String>,
    /// Recommended fraglimit if specified (`fraglimit`).
    pub fraglimit: Option<u32>,
    /// Optional special tag (`special`, e.g. `"Training"` or `"Final"`).
    pub special: Option<String>,
    /// Supported gametype bitmask computed by [`gametype_bits`].
    pub type_bits: u32,
}

impl ArenaEntry {
    /// Returns `true` if this arena supports `gametype` per `StartServer_GametypeEvent`.
    #[must_use]
    pub const fn supports(&self, gametype: GameType) -> bool {
        self.type_bits & gametype.match_bits() != 0
    }

    /// Returns the Q3A levelshot shader path (`"levelshots/<MAP>"`).
    #[must_use]
    pub fn levelshot_path(&self) -> String {
        format!("levelshots/{}", self.map.to_ascii_uppercase())
    }
}

/// Collection of arenas parsed via [`UiMemoryPool::ui_parse_infos`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArenaList {
    entries: Vec<ArenaEntry>,
}

impl ArenaList {
    /// Creates an empty arena list.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses arena entries from raw `scripts/arenas.txt` bytes using [`UiMemoryPool`].
    #[must_use]
    pub fn from_arenas_script(buf: &[u8]) -> Self {
        let mut pool = UiMemoryPool::new();
        let _ = pool.ui_parse_infos(buf, MAX_ARENAS);
        Self::from_memory_pool(&pool)
    }

    /// Builds an arena list from info strings already parsed into a [`UiMemoryPool`].
    #[must_use]
    pub fn from_memory_pool(pool: &UiMemoryPool) -> Self {
        let mut entries = Vec::with_capacity(pool.infos.len());
        for info in &pool.infos {
            let map = info_string_field(info, b"map");
            if map.is_empty() {
                continue;
            }
            let longname = info_string_field(info, b"longname");
            let bots = info_string_field(info, b"bots")
                .split_ascii_whitespace()
                .map(ToString::to_string)
                .collect();
            let fraglimit = info_string_field(info, b"fraglimit").parse::<u32>().ok();
            let special_raw = info_string_field(info, b"special");
            let special = (!special_raw.is_empty()).then_some(special_raw);
            let type_str = info_string_field(info, b"type");
            let type_bits = gametype_bits(&type_str);
            entries.push(ArenaEntry {
                map,
                longname,
                bots,
                fraglimit,
                special,
                type_bits,
            });
        }
        Self { entries }
    }

    /// Constructs an arena list directly from prepared entries.
    #[must_use]
    pub fn from_entries(entries: Vec<ArenaEntry>) -> Self {
        Self { entries }
    }

    /// Appends additional arenas parsed from another `.arena` script buffer.
    pub fn append_arenas_script(&mut self, buf: &[u8]) {
        let extra = Self::from_arenas_script(buf);
        self.entries.extend(extra.entries);
    }

    /// Returns all parsed arenas in load order.
    #[must_use]
    pub fn entries(&self) -> &[ArenaEntry] {
        &self.entries
    }

    /// Returns the total number of arenas.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no arenas are loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the arena at `index`, if present.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&ArenaEntry> {
        self.entries.get(index)
    }

    /// Looks up an arena by short map name (ASCII case-insensitive).
    #[must_use]
    pub fn find_by_map(&self, map: &str) -> Option<&ArenaEntry> {
        self.entries
            .iter()
            .find(|entry| entry.map.eq_ignore_ascii_case(map))
    }

    /// Returns all arenas matching `gametype`.
    #[must_use]
    pub fn filtered_by_gametype(&self, gametype: GameType) -> Vec<&ArenaEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.supports(gametype))
            .collect()
    }
}

/// Active focus control inside [`StartServerMenuState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StartServerFocus {
    /// Gametype spin control (`ID_GAMETYPE`).
    #[default]
    GameType,
    /// Map grid slot `0..MAX_MAPSPERPAGE` (`ID_PICTURES + slot`).
    MapSlot(usize),
    /// Previous page button (`ID_PREVPAGE`).
    PrevPage,
    /// Next page button (`ID_NEXTPAGE`).
    NextPage,
    /// Frag limit selector.
    FragLimit,
    /// Time limit selector.
    TimeLimit,
    /// Bot skill selector.
    BotSkill,
    /// Launch / Fight button (`ID_GO`).
    Start,
    /// Back button (`ID_STARTSERVERBACK`).
    Back,
}

/// State of the Start Server / Skirmish screen (`code/q3_ui/ui_startserver.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartServerMenuState {
    arenas: ArenaList,
    gametype: GameType,
    filtered_indices: Vec<usize>,
    page: usize,
    current_map: usize,
    fraglimit: u32,
    timelimit: u32,
    capturelimit: u32,
    bot_skill: BotSkill,
    focus: StartServerFocus,
}

impl StartServerMenuState {
    /// Creates a start-server screen backed by `arenas`, initialized to Free For All.
    #[must_use]
    pub fn new(arenas: ArenaList) -> Self {
        let mut state = Self {
            arenas,
            gametype: GameType::FreeForAll,
            filtered_indices: Vec::new(),
            page: 0,
            current_map: 0,
            fraglimit: 20,
            timelimit: 0,
            capturelimit: 8,
            bot_skill: BotSkill::BringItOn,
            focus: StartServerFocus::GameType,
        };
        state.rebuild_filtered_maps();
        state
    }

    /// Parses raw `scripts/arenas.txt` bytes and initializes [`StartServerMenuState`].
    #[must_use]
    pub fn from_arenas_script(buf: &[u8]) -> Self {
        Self::new(ArenaList::from_arenas_script(buf))
    }

    /// Initializes [`StartServerMenuState`] from an already populated [`UiMemoryPool`].
    #[must_use]
    pub fn from_memory_pool(pool: &UiMemoryPool) -> Self {
        Self::new(ArenaList::from_memory_pool(pool))
    }

    /// Returns the underlying full [`ArenaList`].
    #[must_use]
    pub const fn arenas(&self) -> &ArenaList {
        &self.arenas
    }

    /// Returns the active [`GameType`].
    #[must_use]
    pub const fn gametype(&self) -> GameType {
        self.gametype
    }

    /// Changes the active gametype, rebuilding the filtered map list and resetting pagination.
    pub fn set_gametype(&mut self, gametype: GameType) {
        self.gametype = gametype;
        self.rebuild_filtered_maps();
    }

    /// Cycles to the next gametype and updates the filtered map list.
    pub fn next_gametype(&mut self) {
        self.set_gametype(self.gametype.next());
    }

    /// Cycles to the previous gametype and updates the filtered map list.
    pub fn prev_gametype(&mut self) {
        self.set_gametype(self.gametype.prev());
    }

    /// Returns the number of maps matching the active gametype.
    #[must_use]
    pub fn filtered_count(&self) -> usize {
        self.filtered_indices.len()
    }

    /// Returns all maps matching the active gametype in arena order.
    #[must_use]
    pub fn filtered_maps(&self) -> Vec<&ArenaEntry> {
        self.filtered_indices
            .iter()
            .filter_map(|&idx| self.arenas.get(idx))
            .collect()
    }

    /// Returns the current 0-based page index.
    #[must_use]
    pub const fn page(&self) -> usize {
        self.page
    }

    /// Returns the total number of pages (`ceil(filtered_count / MAX_MAPSPERPAGE)`).
    #[must_use]
    pub fn max_pages(&self) -> usize {
        self.filtered_indices.len().div_ceil(MAX_MAPSPERPAGE)
    }

    /// Returns up to [`MAX_MAPSPERPAGE`] (4) maps visible on the current page.
    #[must_use]
    pub fn current_page_maps(&self) -> Vec<&ArenaEntry> {
        let start = self.page.saturating_mul(MAX_MAPSPERPAGE);
        self.filtered_indices
            .iter()
            .skip(start)
            .take(MAX_MAPSPERPAGE)
            .filter_map(|&idx| self.arenas.get(idx))
            .collect()
    }

    /// Advances to the next page if available, returning [`MenuSound::Move`] or [`MenuSound::Buzz`].
    pub fn next_page(&mut self) -> MenuSound {
        let max_pages = self.max_pages();
        if self.page + 1 < max_pages {
            self.page += 1;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Moves to the previous page if available, returning [`MenuSound::Move`] or [`MenuSound::Buzz`].
    pub fn prev_page(&mut self) -> MenuSound {
        if self.page > 0 {
            self.page -= 1;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects a slot (`0..MAX_MAPSPERPAGE`) on the current page (`StartServer_MapEvent`).
    pub fn select_page_slot(&mut self, slot: usize) -> MenuSound {
        if slot >= MAX_MAPSPERPAGE {
            return MenuSound::Buzz;
        }
        let target = self.page.saturating_mul(MAX_MAPSPERPAGE) + slot;
        if target < self.filtered_indices.len() {
            self.current_map = target;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects a map in the active filtered list by short name (ASCII case-insensitive),
    /// jumping to the page containing it and returning its filtered index.
    pub fn select_map_by_name(&mut self, map_name: &str) -> Option<usize> {
        let pos = self.filtered_indices.iter().position(|&arena_idx| {
            self.arenas
                .get(arena_idx)
                .is_some_and(|entry| entry.map.eq_ignore_ascii_case(map_name))
        })?;
        self.current_map = pos;
        self.page = pos / MAX_MAPSPERPAGE;
        Some(pos)
    }

    /// Returns the 0-based index of the selected map within the filtered list, if any.
    #[must_use]
    pub fn selected_map_index(&self) -> Option<usize> {
        (!self.filtered_indices.is_empty()).then_some(self.current_map)
    }

    /// Returns the currently selected map entry, if the filtered list is non-empty.
    #[must_use]
    pub fn selected_map(&self) -> Option<&ArenaEntry> {
        let &arena_idx = self.filtered_indices.get(self.current_map)?;
        self.arenas.get(arena_idx)
    }

    /// Returns the configured fraglimit (`0` = no limit).
    #[must_use]
    pub const fn fraglimit(&self) -> u32 {
        self.fraglimit
    }

    /// Sets the fraglimit, clamped to `0..=MAX_SERVER_LIMIT`.
    pub const fn set_fraglimit(&mut self, limit: u32) {
        self.fraglimit = if limit > MAX_SERVER_LIMIT {
            MAX_SERVER_LIMIT
        } else {
            limit
        };
    }

    /// Returns the configured timelimit in minutes (`0` = no limit).
    #[must_use]
    pub const fn timelimit(&self) -> u32 {
        self.timelimit
    }

    /// Sets the timelimit, clamped to `0..=MAX_SERVER_LIMIT`.
    pub const fn set_timelimit(&mut self, limit: u32) {
        self.timelimit = if limit > MAX_SERVER_LIMIT {
            MAX_SERVER_LIMIT
        } else {
            limit
        };
    }

    /// Returns the configured CTF capturelimit (`0` = no limit).
    #[must_use]
    pub const fn capturelimit(&self) -> u32 {
        self.capturelimit
    }

    /// Sets the CTF capturelimit, clamped to `0..=MAX_CAPTURE_LIMIT`.
    pub const fn set_capturelimit(&mut self, limit: u32) {
        self.capturelimit = if limit > MAX_CAPTURE_LIMIT {
            MAX_CAPTURE_LIMIT
        } else {
            limit
        };
    }

    /// Returns the selected bot difficulty.
    #[must_use]
    pub const fn bot_skill(&self) -> BotSkill {
        self.bot_skill
    }

    /// Sets the bot difficulty.
    pub const fn set_bot_skill(&mut self, skill: BotSkill) {
        self.bot_skill = skill;
    }

    /// Returns the currently focused control.
    #[must_use]
    pub const fn focus(&self) -> StartServerFocus {
        self.focus
    }

    /// Moves focus to a specific control.
    pub const fn set_focus(&mut self, focus: StartServerFocus) {
        self.focus = focus;
    }

    /// Emits the Q3A console command sequence to launch the configured match.
    ///
    /// Returns `None` when no maps exist for the active gametype.
    #[must_use]
    pub fn build_launch_command(&self) -> Option<String> {
        let map = self.selected_map()?;
        if self.gametype == GameType::CaptureTheFlag {
            Some(format!(
                "g_gametype {}; fraglimit {}; capturelimit {}; timelimit {}; g_spSkill {}; map {}\n",
                self.gametype.cvar_value(),
                self.fraglimit,
                self.capturelimit,
                self.timelimit,
                self.bot_skill.level(),
                map.map,
            ))
        } else {
            Some(format!(
                "g_gametype {}; fraglimit {}; timelimit {}; g_spSkill {}; map {}\n",
                self.gametype.cvar_value(),
                self.fraglimit,
                self.timelimit,
                self.bot_skill.level(),
                map.map,
            ))
        }
    }

    /// Produces the [`MenuAction`] for pressing Fight / Launch.
    #[must_use]
    pub fn launch(&self) -> MenuAction {
        self.build_launch_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd)
            })
    }

    /// Handles keyboard/mouse navigation and editing in the start-server menu.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        const FOCUS_ORDER: [StartServerFocus; 12] = [
            StartServerFocus::GameType,
            StartServerFocus::MapSlot(0),
            StartServerFocus::MapSlot(1),
            StartServerFocus::MapSlot(2),
            StartServerFocus::MapSlot(3),
            StartServerFocus::PrevPage,
            StartServerFocus::NextPage,
            StartServerFocus::FragLimit,
            StartServerFocus::TimeLimit,
            StartServerFocus::BotSkill,
            StartServerFocus::Start,
            StartServerFocus::Back,
        ];

        match key {
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Up => {
                let idx = FOCUS_ORDER
                    .iter()
                    .position(|&f| f == self.focus)
                    .unwrap_or(0);
                let prev = if idx == 0 {
                    FOCUS_ORDER.len() - 1
                } else {
                    idx - 1
                };
                self.focus = FOCUS_ORDER[prev];
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Down => {
                let idx = FOCUS_ORDER
                    .iter()
                    .position(|&f| f == self.focus)
                    .unwrap_or(0);
                self.focus = FOCUS_ORDER[(idx + 1) % FOCUS_ORDER.len()];
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Left => self.adjust_focused(CursorStep::Backward),
            MenuInputKey::Right => self.adjust_focused(CursorStep::Forward),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.activate_focused(),
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    fn adjust_focused(&mut self, step: CursorStep) -> MenuAction {
        match self.focus {
            StartServerFocus::GameType => {
                match step {
                    CursorStep::Forward => self.next_gametype(),
                    CursorStep::Backward => self.prev_gametype(),
                }
                MenuAction::PlaySound(MenuSound::Move)
            }
            StartServerFocus::FragLimit => {
                let updated = match step {
                    CursorStep::Forward => self.fraglimit.saturating_add(5).min(MAX_SERVER_LIMIT),
                    CursorStep::Backward => self.fraglimit.saturating_sub(5),
                };
                if updated == self.fraglimit {
                    MenuAction::PlaySound(MenuSound::Buzz)
                } else {
                    self.fraglimit = updated;
                    MenuAction::PlaySound(MenuSound::Move)
                }
            }
            StartServerFocus::TimeLimit => {
                let updated = match step {
                    CursorStep::Forward => self.timelimit.saturating_add(5).min(MAX_SERVER_LIMIT),
                    CursorStep::Backward => self.timelimit.saturating_sub(5),
                };
                if updated == self.timelimit {
                    MenuAction::PlaySound(MenuSound::Buzz)
                } else {
                    self.timelimit = updated;
                    MenuAction::PlaySound(MenuSound::Move)
                }
            }
            StartServerFocus::BotSkill => {
                self.bot_skill = match step {
                    CursorStep::Forward => self.bot_skill.next(),
                    CursorStep::Backward => self.bot_skill.prev(),
                };
                MenuAction::PlaySound(MenuSound::Move)
            }
            StartServerFocus::MapSlot(_)
            | StartServerFocus::PrevPage
            | StartServerFocus::NextPage
            | StartServerFocus::Start
            | StartServerFocus::Back => MenuAction::None,
        }
    }

    fn activate_focused(&mut self) -> MenuAction {
        match self.focus {
            StartServerFocus::GameType => {
                self.next_gametype();
                MenuAction::PlaySound(MenuSound::Move)
            }
            StartServerFocus::MapSlot(slot) => MenuAction::PlaySound(self.select_page_slot(slot)),
            StartServerFocus::PrevPage => MenuAction::PlaySound(self.prev_page()),
            StartServerFocus::NextPage => MenuAction::PlaySound(self.next_page()),
            StartServerFocus::FragLimit => {
                self.set_fraglimit(self.fraglimit.saturating_add(5));
                MenuAction::PlaySound(MenuSound::Move)
            }
            StartServerFocus::TimeLimit => {
                self.set_timelimit(self.timelimit.saturating_add(5));
                MenuAction::PlaySound(MenuSound::Move)
            }
            StartServerFocus::BotSkill => {
                self.bot_skill = self.bot_skill.next();
                MenuAction::PlaySound(MenuSound::Move)
            }
            StartServerFocus::Start => self.launch(),
            StartServerFocus::Back => MenuAction::Pop,
        }
    }

    fn rebuild_filtered_maps(&mut self) {
        let match_bits = self.gametype.match_bits();
        self.filtered_indices = self
            .arenas
            .entries()
            .iter()
            .enumerate()
            .filter_map(|(idx, arena)| (arena.type_bits & match_bits != 0).then_some(idx))
            .collect();
        self.page = 0;
        self.current_map = 0;
    }
}

// ---------------------------------------------------------------------------
// 6. ServerBrowserState (code/q3_ui/ui_servers2.c)
// ---------------------------------------------------------------------------

/// Server list source (`UIAS_*` in `ui_servers2.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerSource {
    /// Local LAN broadcast discovery (`UIAS_LOCAL`).
    Local,
    /// Primary Internet master server (`UIAS_GLOBAL0`, default in `ui_main.c`).
    #[default]
    Internet1,
    /// Saved favorite server addresses (`UIAS_FAVORITES`).
    Favorites,
}

impl ServerSource {
    /// Returns the display label from `master_items` (`ui_servers2.c`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Internet1 => "Internet",
            Self::Favorites => "Favorites",
        }
    }

    /// Cycles to the next server source.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Local => Self::Internet1,
            Self::Internet1 => Self::Favorites,
            Self::Favorites => Self::Local,
        }
    }

    /// Cycles to the previous server source.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Local => Self::Favorites,
            Self::Internet1 => Self::Local,
            Self::Favorites => Self::Internet1,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Local => 0,
            Self::Internet1 => 1,
            Self::Favorites => 2,
        }
    }
}

/// Server browser sort criteria (`SORT_*` in `ui_servers2.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerSortKey {
    /// Sort alphabetically by host name (`SORT_HOST`).
    Host,
    /// Sort alphabetically by map name (`SORT_MAP`).
    Map,
    /// Sort descending by open player slots (`SORT_CLIENTS`).
    Clients,
    /// Sort ascending by `g_gametype` integer value (`SORT_GAME`).
    GameType,
    /// Sort ascending by ping milliseconds, then host name (`SORT_PING`, Q3A default).
    #[default]
    Ping,
}

impl ServerSortKey {
    /// Returns the display label from `sortkey_items` (`ui_servers2.c`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Host => "Server Name",
            Self::Map => "Map Name",
            Self::Clients => "Open Player Spots",
            Self::GameType => "Game Type",
            Self::Ping => "Ping Time",
        }
    }

    /// Cycles to the next sort key.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Host => Self::Map,
            Self::Map => Self::Clients,
            Self::Clients => Self::GameType,
            Self::GameType => Self::Ping,
            Self::Ping => Self::Host,
        }
    }
}

/// Gametype filter applied in [`ServerBrowserState`] (`GAMES_*` in `ui_servers2.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerGameTypeFilter {
    /// Display servers running any gametype (`GAMES_ALL`).
    #[default]
    All,
    /// Restrict to servers running a single [`GameType`].
    Only(GameType),
}

/// Inclusion toggle for empty or full servers (`showempty` / `showfull` in `ui_servers2.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerVisibility {
    /// Hide matching servers.
    Hide,
    /// Show matching servers (Q3A default).
    #[default]
    Show,
}

/// One server row in [`ServerBrowserState`] (`servernode_t` in `ui_servers2.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerListEntry {
    /// Network address string (`adrstr`, e.g. `"192.168.1.5:27960"`).
    pub address: String,
    /// Host display name (`hostname`).
    pub hostname: String,
    /// Active map name (`mapname`).
    pub mapname: String,
    /// Connected player count (`numclients`).
    pub num_clients: u32,
    /// Maximum player slots (`maxclients`).
    pub max_clients: u32,
    /// Ping latency in milliseconds (`pingtime`).
    pub ping_ms: u32,
    /// Server gametype (`gametype`).
    pub gametype: GameType,
    /// Server minimum ping limit (`minPing`, `0` if unset).
    pub min_ping: u32,
    /// Server maximum ping limit (`maxPing`, `0` if unset).
    pub max_ping: u32,
}

impl ServerListEntry {
    /// Parses a server entry from a Q3A ping-response info string (`ArenaServers_Insert`).
    #[must_use]
    pub fn from_info_string(address: impl Into<String>, info: &[u8], ping_ms: u32) -> Self {
        let hostname = clean_info_text(&info_bytes_field(info, b"hostname"));
        let mapname = clean_info_text(&info_bytes_field(info, b"mapname"));
        let num_clients = info_string_field(info, b"clients")
            .parse::<u32>()
            .unwrap_or(0);
        let max_clients = info_string_field(info, b"sv_maxclients")
            .parse::<u32>()
            .unwrap_or(0);
        let min_ping = info_string_field(info, b"minPing")
            .parse::<u32>()
            .unwrap_or(0);
        let max_ping = info_string_field(info, b"maxPing")
            .parse::<u32>()
            .unwrap_or(0);
        let gametype = info_string_field(info, b"gametype")
            .parse::<i32>()
            .ok()
            .and_then(GameType::from_cvar_value)
            .unwrap_or(GameType::FreeForAll);

        Self {
            address: address.into(),
            hostname,
            mapname,
            num_clients,
            max_clients,
            ping_ms,
            gametype,
            min_ping,
            max_ping,
        }
    }

    /// Returns the number of open player spots (`max_clients - num_clients`, saturating at 0).
    #[must_use]
    pub const fn open_slots(&self) -> u32 {
        self.max_clients.saturating_sub(self.num_clients)
    }

    /// Returns `true` when zero players are connected.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.num_clients == 0
    }

    /// Returns `true` when the server has no open player slots.
    #[must_use]
    pub const fn is_full(&self) -> bool {
        self.num_clients >= self.max_clients
    }
}

/// State of the Quake III Arena multiplayer server browser (`code/q3_ui/ui_servers2.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerBrowserState {
    source: ServerSource,
    sort_key: ServerSortKey,
    gametype_filter: ServerGameTypeFilter,
    show_empty: ServerVisibility,
    show_full: ServerVisibility,
    lists: [Vec<ServerListEntry>; 3],
    visible_indices: Vec<usize>,
    selected: usize,
}

impl Default for ServerBrowserState {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerBrowserState {
    /// Creates a server browser with Q3A's default cvar settings
    /// (`Internet1`, `All`, `Ping`, showing empty and full servers).
    #[must_use]
    pub fn new() -> Self {
        Self {
            source: ServerSource::Internet1,
            sort_key: ServerSortKey::Ping,
            gametype_filter: ServerGameTypeFilter::All,
            show_empty: ServerVisibility::Show,
            show_full: ServerVisibility::Show,
            lists: [Vec::new(), Vec::new(), Vec::new()],
            visible_indices: Vec::new(),
            selected: 0,
        }
    }

    /// Returns the active [`ServerSource`].
    #[must_use]
    pub const fn source(&self) -> ServerSource {
        self.source
    }

    /// Switches the active server source and refreshes the visible list.
    pub fn set_source(&mut self, source: ServerSource) {
        self.source = source;
        self.sort_and_refresh();
    }

    /// Returns the active [`ServerSortKey`].
    #[must_use]
    pub const fn sort_key(&self) -> ServerSortKey {
        self.sort_key
    }

    /// Updates the active sort key, re-sorting deterministically and resetting selection.
    pub fn set_sort_key(&mut self, sort_key: ServerSortKey) {
        self.sort_key = sort_key;
        self.sort_and_refresh();
    }

    /// Returns the active gametype filter.
    #[must_use]
    pub const fn gametype_filter(&self) -> ServerGameTypeFilter {
        self.gametype_filter
    }

    /// Updates the gametype filter and rebuilds the visible server table.
    pub fn set_gametype_filter(&mut self, filter: ServerGameTypeFilter) {
        self.gametype_filter = filter;
        self.refresh_visible();
    }

    /// Returns whether empty servers are shown or hidden.
    #[must_use]
    pub const fn show_empty(&self) -> ServerVisibility {
        self.show_empty
    }

    /// Sets empty-server visibility and rebuilds the visible server table.
    pub fn set_show_empty(&mut self, visibility: ServerVisibility) {
        self.show_empty = visibility;
        self.refresh_visible();
    }

    /// Returns whether full servers are shown or hidden.
    #[must_use]
    pub const fn show_full(&self) -> ServerVisibility {
        self.show_full
    }

    /// Sets full-server visibility and rebuilds the visible server table.
    pub fn set_show_full(&mut self, visibility: ServerVisibility) {
        self.show_full = visibility;
        self.refresh_visible();
    }

    /// Appends a server entry to the active source's list and updates sorting/filtering.
    pub fn add_server(&mut self, entry: ServerListEntry) {
        let idx = self.source.index();
        self.lists[idx].push(entry);
        self.sort_and_refresh();
    }

    /// Replaces the active source's server list and updates sorting/filtering.
    pub fn set_servers(&mut self, entries: Vec<ServerListEntry>) {
        self.set_servers_for_source(self.source, entries);
    }

    /// Replaces the server list for a specific `source`.
    pub fn set_servers_for_source(&mut self, source: ServerSource, entries: Vec<ServerListEntry>) {
        let idx = source.index();
        self.lists[idx] = entries;
        if source == self.source {
            self.sort_and_refresh();
        }
    }

    /// Returns all raw (unfiltered) entries currently stored for `source`.
    #[must_use]
    pub fn servers_for_source(&self, source: ServerSource) -> &[ServerListEntry] {
        &self.lists[source.index()]
    }

    /// Returns the filtered and deterministically sorted visible servers for the active source.
    #[must_use]
    pub fn visible_servers(&self) -> Vec<&ServerListEntry> {
        let list = &self.lists[self.source.index()];
        self.visible_indices
            .iter()
            .filter_map(|&idx| list.get(idx))
            .collect()
    }

    /// Returns the count of visible servers after filtering.
    #[must_use]
    pub fn visible_count(&self) -> usize {
        self.visible_indices.len()
    }

    /// Returns the selected index within [`Self::visible_servers`], or `None` when empty.
    #[must_use]
    pub fn selected_index(&self) -> Option<usize> {
        (!self.visible_indices.is_empty()).then_some(self.selected)
    }

    /// Selects a row in the visible list by index.
    pub fn select_index(&mut self, index: usize) -> MenuSound {
        if index < self.visible_indices.len() {
            self.selected = index;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Returns the currently selected visible server entry, if any.
    #[must_use]
    pub fn selected_server(&self) -> Option<&ServerListEntry> {
        let &raw_idx = self.visible_indices.get(self.selected)?;
        self.lists[self.source.index()].get(raw_idx)
    }

    /// Removes the selected entry when viewing [`ServerSource::Favorites`] (`ArenaServers_Remove`).
    pub fn remove_selected_favorite(&mut self) -> Option<ServerListEntry> {
        if self.source != ServerSource::Favorites {
            return None;
        }
        let &raw_idx = self.visible_indices.get(self.selected)?;
        let list = &mut self.lists[ServerSource::Favorites.index()];
        if raw_idx >= list.len() {
            return None;
        }
        let removed = list.remove(raw_idx);
        self.refresh_visible();
        Some(removed)
    }

    /// Builds the refresh console command emitted by `ArenaServers_StartRefresh`.
    #[must_use]
    pub fn refresh_command(&self, protocol: u32) -> Option<String> {
        match self.source {
            ServerSource::Local => Some("localservers\n".to_string()),
            ServerSource::Internet1 => {
                let mut cmd = format!("globalservers 0 {protocol}");
                if let ServerGameTypeFilter::Only(gt) = self.gametype_filter {
                    cmd.push(' ');
                    cmd.push_str(gt.master_token());
                }
                if self.show_empty == ServerVisibility::Show {
                    cmd.push_str(" empty");
                }
                if self.show_full == ServerVisibility::Show {
                    cmd.push_str(" full");
                }
                cmd.push('\n');
                Some(cmd)
            }
            ServerSource::Favorites => None,
        }
    }

    /// Emits `connect <address>\n` for the currently selected server (`ArenaServers_Go`).
    #[must_use]
    pub fn connect_command(&self) -> Option<String> {
        self.selected_server()
            .map(|entry| format!("connect {}\n", entry.address))
    }

    /// Produces the [`MenuAction`] to join the currently selected server.
    #[must_use]
    pub fn connect(&self) -> MenuAction {
        self.connect_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd)
            })
    }

    /// Handles keyboard/mouse input on the server list.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up => {
                if self.visible_indices.is_empty() || self.selected == 0 {
                    MenuAction::PlaySound(MenuSound::Buzz)
                } else {
                    self.selected -= 1;
                    MenuAction::PlaySound(MenuSound::Move)
                }
            }
            MenuInputKey::Down => {
                if self.selected + 1 < self.visible_indices.len() {
                    self.selected += 1;
                    MenuAction::PlaySound(MenuSound::Move)
                } else {
                    MenuAction::PlaySound(MenuSound::Buzz)
                }
            }
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.connect(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Left | MenuInputKey::Right | MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    fn sort_and_refresh(&mut self) {
        let sort_key = self.sort_key;
        let list = &mut self.lists[self.source.index()];
        list.sort_by(|a, b| compare_servers(sort_key, a, b));
        self.refresh_visible();
    }

    fn refresh_visible(&mut self) {
        let list = &self.lists[self.source.index()];
        self.visible_indices = list
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| self.matches_filters(entry).then_some(idx))
            .collect();
        self.selected = 0;
    }

    const fn matches_filters(&self, entry: &ServerListEntry) -> bool {
        if matches!(self.show_empty, ServerVisibility::Hide) && entry.is_empty() {
            return false;
        }
        if matches!(self.show_full, ServerVisibility::Hide) && entry.is_full() {
            return false;
        }
        match self.gametype_filter {
            ServerGameTypeFilter::All => true,
            ServerGameTypeFilter::Only(expected) => {
                entry.gametype.cvar_value() == expected.cvar_value()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn cmp_ascii_ignore_case(lhs: &str, rhs: &str) -> Ordering {
    for (a, b) in lhs.bytes().zip(rhs.bytes()) {
        let ord = a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    lhs.len().cmp(&rhs.len())
}

fn compare_servers(sort_key: ServerSortKey, a: &ServerListEntry, b: &ServerListEntry) -> Ordering {
    let primary = match sort_key {
        ServerSortKey::Host => cmp_ascii_ignore_case(&a.hostname, &b.hostname),
        ServerSortKey::Map => cmp_ascii_ignore_case(&a.mapname, &b.mapname),
        // `SORT_CLIENTS` sorts descending by open player slots (`ui_servers2.c` lines 302-319).
        ServerSortKey::Clients => b.open_slots().cmp(&a.open_slots()),
        ServerSortKey::GameType => a.gametype.cvar_value().cmp(&b.gametype.cvar_value()),
        ServerSortKey::Ping => a
            .ping_ms
            .cmp(&b.ping_ms)
            .then_with(|| cmp_ascii_ignore_case(&a.hostname, &b.hostname)),
    };

    primary
        .then_with(|| a.ping_ms.cmp(&b.ping_ms))
        .then_with(|| cmp_ascii_ignore_case(&a.hostname, &b.hostname))
        .then_with(|| a.hostname.cmp(&b.hostname))
        .then_with(|| cmp_ascii_ignore_case(&a.mapname, &b.mapname))
        .then_with(|| a.address.cmp(&b.address))
}

fn info_bytes_field(info: &[u8], key: &[u8]) -> Vec<u8> {
    info_value_for_key(info, key).unwrap_or_default()
}

fn info_string_field(info: &[u8], key: &[u8]) -> String {
    let bytes = info_bytes_field(info, key);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn clean_info_text(raw: &[u8]) -> String {
    let mut buf = Vec::with_capacity(raw.len() + 1);
    buf.extend_from_slice(raw);
    buf.push(0);
    let len = q_clean_str(&mut buf);
    buf.truncate(len);
    String::from_utf8_lossy(&buf).into_owned()
}
