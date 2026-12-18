//! Quake III: Team Arena `.menu` runtime engine.
//!
//! Ports the execution side of `code/ui/ui_shared.c` (`Item_RunScript`,
//! `Menus_ActivateByName`, `Menus_CloseByName`, `Menus_CloseAll`,
//! `Menu_HandleKey`, `Menu_HandleMouseMove`, `Menu_Paint`, `Item_Paint`) and
//! `code/ui/ui_main.c` (`UI_RunMenuScript`, `UI_FeederCount`,
//! `UI_FeederItemText`, `UI_FeederSelection`) into safe, self-contained Rust.

use std::collections::BTreeMap;

use crate::atoms::{UiSys, ui_draw_rect, ui_fill_rect};
use crate::qmenu::{
    K_DOWNARROW, K_END, K_ENTER, K_ESCAPE, K_HOME, K_KP_DOWNARROW, K_KP_END, K_KP_ENTER, K_KP_HOME,
    K_KP_LEFTARROW, K_KP_RIGHTARROW, K_KP_UPARROW, K_LEFTARROW, K_MOUSE1, K_MWHEELDOWN, K_MWHEELUP,
    K_RIGHTARROW, K_TAB, K_UPARROW,
};
use crate::text::ui_draw_string;
use crate::types::{UI_LEFT, UI_SMALLFONT, UiState, Vec4};

/// Feeder ID for player model heads (`FEEDER_HEADS` in `ui/menudef.h`).
pub const FEEDER_HEADS: i32 = 0x00;
/// Feeder ID for available maps (`FEEDER_MAPS` in `ui/menudef.h`).
pub const FEEDER_MAPS: i32 = 0x01;
/// Feeder ID for multiplayer servers (`FEEDER_SERVERS` in `ui/menudef.h`).
pub const FEEDER_SERVERS: i32 = 0x02;
/// Feeder ID for bot / player entries (`FEEDER_PLAYER_LIST` in `ui/menudef.h`).
pub const FEEDER_BOTS: i32 = 0x07;
/// Feeder ID for installed mods (`FEEDER_MODS` in `ui/menudef.h`).
pub const FEEDER_MODS: i32 = 0x09;
/// Feeder ID for recorded demos (`FEEDER_DEMOS` in `ui/menudef.h`).
pub const FEEDER_DEMOS: i32 = 0x0a;

/// Virtual screen width for fullscreen menu backgrounds (`SCREEN_WIDTH`).
const VIRTUAL_SCREEN_WIDTH: f32 = 640.0;
/// Virtual screen height for fullscreen menu backgrounds (`SCREEN_HEIGHT`).
const VIRTUAL_SCREEN_HEIGHT: f32 = 480.0;
/// Default row height in virtual pixels for `ListBox` items.
const LISTBOX_ROW_HEIGHT: f32 = 16.0;
/// Number of discrete keyboard steps across a slider's range (matches `ui_shared.c`).
const SLIDER_KEYBOARD_STEPS: f32 = 20.0;
/// Maximum nested script invocation depth to guard against cyclic menu scripts.
const MAX_SCRIPT_DEPTH: usize = 16;

/// Axis-aligned rectangle in 640x480 virtual UI coordinates (`rectDef_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuntimeRect {
    /// Left X coordinate in virtual pixels.
    pub x: f32,
    /// Top Y coordinate in virtual pixels.
    pub y: f32,
    /// Width in virtual pixels.
    pub w: f32,
    /// Height in virtual pixels.
    pub h: f32,
}

impl RuntimeRect {
    /// Construct a rectangle from origin and dimensions.
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Return `true` when `(px, py)` lies within the half-open bounds
    /// `[x, x + w) x [y, y + h)`.
    #[must_use]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px < self.x + self.w
            && py >= self.y
            && py < self.y + self.h
    }
}

/// Interactive or decorative widget kind for a Team Arena menu item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RuntimeItemKind {
    /// Static or clickable text label (`ITEM_TYPE_TEXT`).
    #[default]
    Text,
    /// Clickable push button (`ITEM_TYPE_BUTTON`).
    Button,
    /// Boolean toggle bound to a cvar (`ITEM_TYPE_CHECKBOX` / `ITEM_TYPE_YESNO`).
    CheckBox,
    /// Numeric range slider bound to a cvar (`ITEM_TYPE_SLIDER`).
    Slider,
    /// Scrollable feeder-backed list (`ITEM_TYPE_LISTBOX`).
    ListBox,
    /// Editable text input field (`ITEM_TYPE_EDITFIELD`).
    EditField,
    /// Engine-drawn custom widget (`ITEM_TYPE_OWNERDRAW`).
    OwnerDraw,
    /// Multi-choice cyclic selector (`ITEM_TYPE_MULTI`).
    Multi,
}

/// Runtime state for a single item inside a Team Arena menu (`itemDef_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeItem {
    /// Unique or script-addressable item name (`window.name`).
    pub name: String,
    /// Optional group tag used by `show`, `hide`, `setitemcolor`, and `transition`.
    pub group: Option<String>,
    /// Displayed label text.
    pub text: String,
    /// Virtual 640x480 bounding rectangle.
    pub rect: RuntimeRect,
    /// Widget kind controlling input and rendering behavior.
    pub kind: RuntimeItemKind,
    /// Whether this item is currently visible (`WINDOW_VISIBLE`).
    pub visible: bool,
    /// Whether this item can receive focus and input.
    pub enabled: bool,
    /// Whether this item currently has input focus (`WINDOW_HASFOCUS`).
    pub focused: bool,
    /// Optional cvar name bound to this item (`CheckBox`, `Slider`, `EditField`, `Multi`).
    pub cvar: Option<String>,
    /// Optional feeder data source for `ListBox` items.
    pub feeder_id: Option<FeederId>,
    /// Optional `(min, max)` value bounds for `Slider` items.
    pub slider_range: Option<(f32, f32)>,
    /// Script statements executed on activation (`action`).
    pub on_action: Vec<String>,
    /// Script statements executed on hover/focus entry (`mouseEnter` / `onFocus`).
    pub on_enter: Vec<String>,
    /// Script statements executed on hover/focus exit (`mouseExit` / `leaveFocus`).
    pub on_exit: Vec<String>,
    /// Foreground RGBA color (`window.foreColor`).
    pub forecolor: [f32; 4],
    /// Background RGBA color (`window.backColor`).
    pub backcolor: [f32; 4],
}

impl Default for RuntimeItem {
    fn default() -> Self {
        Self {
            name: String::new(),
            group: None,
            text: String::new(),
            rect: RuntimeRect::default(),
            kind: RuntimeItemKind::Text,
            visible: true,
            enabled: true,
            focused: false,
            cvar: None,
            feeder_id: None,
            slider_range: None,
            on_action: Vec::new(),
            on_enter: Vec::new(),
            on_exit: Vec::new(),
            forecolor: [1.0, 1.0, 1.0, 1.0],
            backcolor: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

impl RuntimeItem {
    /// Return `true` if `target` matches this item's name or group
    /// (ASCII case-insensitively, mirroring `Menu_ItemsMatchingGroup`).
    #[must_use]
    pub fn matches_group(&self, target: &str) -> bool {
        self.name.eq_ignore_ascii_case(target)
            || self
                .group
                .as_deref()
                .is_some_and(|group| group.eq_ignore_ascii_case(target))
    }

    /// Return `true` when this item is both visible and enabled for interaction.
    #[must_use]
    pub const fn is_interactive(&self) -> bool {
        self.visible && self.enabled
    }
}

/// Runtime state for a Team Arena menu definition (`menuDef_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuntimeMenu {
    /// Menu name used by `open` / `close` (`window.name`).
    pub name: String,
    /// Whether the menu covers the entire screen (`fullScreen`).
    pub fullscreen: bool,
    /// Whether the menu is currently visible (`WINDOW_VISIBLE`).
    pub visible: bool,
    /// Script statements executed when the menu is activated (`onOpen`).
    pub on_open: Vec<String>,
    /// Script statements executed when the menu is closed (`onClose`).
    pub on_close: Vec<String>,
    /// Script statements executed when Escape is pressed (`onESC`).
    pub on_esc: Vec<String>,
    /// Items belonging to this menu in paint and focus order.
    pub items: Vec<RuntimeItem>,
}

/// Identifies a data source feeding a Team Arena `ListBox` widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FeederId {
    /// Available maps (`FEEDER_MAPS`).
    Maps,
    /// Multiplayer servers (`FEEDER_SERVERS`).
    Servers,
    /// Bot / player entries (`FEEDER_BOTS`).
    Bots,
    /// Installed game modifications (`FEEDER_MODS`).
    Mods,
    /// Recorded demo files (`FEEDER_DEMOS`).
    Demos,
    /// Player model heads (`FEEDER_HEADS`).
    PlayerModels,
    /// Mod-defined or additional numeric feeder ID.
    Custom(i32),
}

impl From<i32> for FeederId {
    fn from(raw: i32) -> Self {
        match raw {
            FEEDER_HEADS => Self::PlayerModels,
            FEEDER_MAPS => Self::Maps,
            FEEDER_SERVERS => Self::Servers,
            FEEDER_BOTS => Self::Bots,
            FEEDER_MODS => Self::Mods,
            FEEDER_DEMOS => Self::Demos,
            other => Self::Custom(other),
        }
    }
}

impl From<FeederId> for i32 {
    fn from(id: FeederId) -> Self {
        match id {
            FeederId::PlayerModels => FEEDER_HEADS,
            FeederId::Maps => FEEDER_MAPS,
            FeederId::Servers => FEEDER_SERVERS,
            FeederId::Bots => FEEDER_BOTS,
            FeederId::Mods => FEEDER_MODS,
            FeederId::Demos => FEEDER_DEMOS,
            FeederId::Custom(raw) => raw,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FeederState {
    items: Vec<String>,
    selected: Option<usize>,
    scroll_offset: usize,
}

/// Registry storing item lists, selections, and scroll offsets for all feeders.
///
/// Mirrors the `UI_FeederCount`, `UI_FeederItemText`, and `UI_FeederSelection`
/// dispatch table in `code/ui/ui_main.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeederTable {
    entries: BTreeMap<FeederId, FeederState>,
}

impl FeederTable {
    /// Create an empty feeder table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the string entries for `feeder`, clamping selection and scroll
    /// offset into the new bounds.
    pub fn set_items(&mut self, feeder: FeederId, items: Vec<String>) {
        let state = self.entries.entry(feeder).or_default();
        state.items = items;
        if state.items.is_empty() {
            state.selected = None;
            state.scroll_offset = 0;
        } else {
            let last = state.items.len() - 1;
            state.selected = Some(state.selected.map_or(0, |idx| idx.min(last)));
            state.scroll_offset = state.scroll_offset.min(last);
        }
    }

    /// Append a single item to `feeder`.
    pub fn push_item(&mut self, feeder: FeederId, item: impl Into<String>) {
        let state = self.entries.entry(feeder).or_default();
        state.items.push(item.into());
        if state.selected.is_none() {
            state.selected = Some(0);
        }
    }

    /// Return the number of entries in `feeder` (`UI_FeederCount`).
    #[must_use]
    pub fn count(&self, feeder: FeederId) -> usize {
        self.entries
            .get(&feeder)
            .map_or(0, |state| state.items.len())
    }

    /// Return the text of entry `index` in `feeder` (`UI_FeederItemText`).
    #[must_use]
    pub fn item_text(&self, feeder: FeederId, index: usize) -> Option<&str> {
        self.entries
            .get(&feeder)
            .and_then(|state| state.items.get(index))
            .map(String::as_str)
    }

    /// Select entry `index` in `feeder` (`UI_FeederSelection`).
    ///
    /// Returns `true` if `index` was within bounds and selected, or `false`
    /// if the feeder is empty or `index` is out of range.
    pub fn select(&mut self, feeder: FeederId, index: usize) -> bool {
        let Some(state) = self.entries.get_mut(&feeder) else {
            return false;
        };
        if index >= state.items.len() {
            return false;
        }
        state.selected = Some(index);
        if index < state.scroll_offset {
            state.scroll_offset = index;
        }
        true
    }

    /// Return the currently selected index for `feeder`, if any.
    #[must_use]
    pub fn selected_index(&self, feeder: FeederId) -> Option<usize> {
        self.entries.get(&feeder).and_then(|state| state.selected)
    }

    /// Return the currently selected item's text for `feeder`, if any.
    #[must_use]
    pub fn selected_text(&self, feeder: FeederId) -> Option<&str> {
        let state = self.entries.get(&feeder)?;
        let index = state.selected?;
        state.items.get(index).map(String::as_str)
    }

    /// Return the current scroll offset (first visible row index) for `feeder`.
    #[must_use]
    pub fn scroll_offset(&self, feeder: FeederId) -> usize {
        self.entries
            .get(&feeder)
            .map_or(0, |state| state.scroll_offset)
    }

    /// Update the scroll offset for `feeder`, clamped to valid row bounds.
    pub fn set_scroll_offset(&mut self, feeder: FeederId, offset: usize) {
        if let Some(state) = self.entries.get_mut(&feeder) {
            if state.items.is_empty() {
                state.scroll_offset = 0;
            } else {
                state.scroll_offset = offset.min(state.items.len() - 1);
            }
        }
    }

    /// Move selection one item forward, clamping at the last entry.
    pub fn select_next(&mut self, feeder: FeederId) -> Option<usize> {
        let state = self.entries.get_mut(&feeder)?;
        if state.items.is_empty() {
            return None;
        }
        let last = state.items.len() - 1;
        let next = state.selected.map_or(0, |idx| (idx + 1).min(last));
        state.selected = Some(next);
        Some(next)
    }

    /// Move selection one item backward, clamping at index `0`.
    pub fn select_prev(&mut self, feeder: FeederId) -> Option<usize> {
        let state = self.entries.get_mut(&feeder)?;
        if state.items.is_empty() {
            return None;
        }
        let prev = state.selected.map_or(0, |idx| idx.saturating_sub(1));
        state.selected = Some(prev);
        if prev < state.scroll_offset {
            state.scroll_offset = prev;
        }
        Some(prev)
    }
}

/// Side-effect command emitted by the Team Arena menu script VM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaUiCommand {
    /// Play a local UI sound asset (`play <sound>`).
    PlaySound(String),
    /// Append a console command string (`exec <cmd>`).
    ExecConsole(String),
    /// Update an engine cvar (`setcvar <name> <value>` or widget interaction).
    SetCvar {
        /// Cvar name.
        name: String,
        /// New string value.
        value: String,
    },
    /// Dispatch a game-specific `uiScript` action (`uiScript <name> [args]`).
    UiScript {
        /// Script command name.
        name: String,
        /// Optional script arguments.
        args: Vec<String>,
    },
    /// Close all active menus (`closeall` / `uiScript closeingame`).
    CloseAll,
    /// Request engine shutdown (`quit` / `uiScript Quit`).
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemVisibility {
    Visible,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusDirection {
    Next,
    Prev,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepDirection {
    Increase,
    Decrease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColorSlot {
    Fore,
    Back,
}

#[derive(Clone, Debug, PartialEq)]
struct ItemTransition {
    menu_idx: usize,
    item_idx: usize,
    target: RuntimeRect,
    step: RuntimeRect,
    step_time_ms: u32,
    accum_ms: u32,
}

/// Team Arena `.menu` runtime engine managing the menu stack, feeders,
/// cvar mirror, script VM, input handling, and 2D rendering.
#[derive(Clone, Debug)]
pub struct TaMenuRuntime {
    menus: Vec<RuntimeMenu>,
    menu_stack: Vec<usize>,
    feeders: FeederTable,
    cvars: BTreeMap<String, String>,
    commands: Vec<TaUiCommand>,
    cursor_x: f32,
    cursor_y: f32,
    transitions: Vec<ItemTransition>,
    uis: UiState,
}

impl Default for TaMenuRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl TaMenuRuntime {
    /// Construct a fresh Team Arena menu runtime with default 640x480 scaling.
    #[must_use]
    pub fn new() -> Self {
        let mut uis = UiState::new();
        uis.white_shader = 1;
        uis.charset = 2;
        Self {
            menus: Vec::new(),
            menu_stack: Vec::new(),
            feeders: FeederTable::new(),
            cvars: BTreeMap::new(),
            commands: Vec::new(),
            cursor_x: 0.0,
            cursor_y: 0.0,
            transitions: Vec::new(),
            uis,
        }
    }

    /// Register a menu definition. If a menu with the same name (ASCII
    /// case-insensitively) already exists, it is replaced in place.
    pub fn register_menu(&mut self, menu: RuntimeMenu) {
        if let Some(existing_idx) = self.find_menu_index(&menu.name) {
            if let Some(slot) = self.menus.get_mut(existing_idx) {
                *slot = menu;
            }
        } else {
            self.menus.push(menu);
        }
    }

    /// Look up a registered menu by name (ASCII case-insensitive).
    #[must_use]
    pub fn menu(&self, name: &str) -> Option<&RuntimeMenu> {
        let idx = self.find_menu_index(name)?;
        self.menus.get(idx)
    }

    /// Mutably look up a registered menu by name (ASCII case-insensitive).
    pub fn menu_mut(&mut self, name: &str) -> Option<&mut RuntimeMenu> {
        let idx = self.find_menu_index(name)?;
        self.menus.get_mut(idx)
    }

    /// Return the top-most menu currently active on the menu stack.
    #[must_use]
    pub fn active_menu(&self) -> Option<&RuntimeMenu> {
        let idx = *self.menu_stack.last()?;
        self.menus.get(idx)
    }

    /// Return the name of the top-most active menu, if any.
    #[must_use]
    pub fn active_menu_name(&self) -> Option<&str> {
        self.active_menu().map(|menu| menu.name.as_str())
    }

    /// Return the names of all open menus from bottom to top of the stack.
    #[must_use]
    pub fn open_menu_names(&self) -> Vec<&str> {
        self.menu_stack
            .iter()
            .filter_map(|&idx| self.menus.get(idx).map(|menu| menu.name.as_str()))
            .collect()
    }

    /// Return the number of menus currently on the active menu stack.
    #[must_use]
    pub fn stack_depth(&self) -> usize {
        self.menu_stack.len()
    }

    /// Borrow the feeder registry.
    #[must_use]
    pub const fn feeders(&self) -> &FeederTable {
        &self.feeders
    }

    /// Mutably borrow the feeder registry.
    pub const fn feeders_mut(&mut self) -> &mut FeederTable {
        &mut self.feeders
    }

    /// Seed an internal cvar value without emitting a [`TaUiCommand::SetCvar`].
    pub fn seed_cvar(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.cvars
            .insert(name.into().to_ascii_lowercase(), value.into());
    }

    /// Read the current mirrored cvar value (ASCII case-insensitive).
    #[must_use]
    pub fn cvar_value(&self, name: &str) -> Option<&str> {
        self.cvars
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// Read a mirrored cvar parsed as `f32`, defaulting to `0.0`.
    #[must_use]
    pub fn cvar_float(&self, name: &str) -> f32 {
        self.cvar_value(name)
            .and_then(|raw| raw.trim().parse::<f32>().ok())
            .unwrap_or(0.0)
    }

    /// Return the most recent virtual cursor coordinates `(x, y)`.
    #[must_use]
    pub const fn cursor_position(&self) -> (f32, f32) {
        (self.cursor_x, self.cursor_y)
    }

    /// Mutably access the underlying [`UiState`] used during [`Self::paint`].
    pub const fn ui_state_mut(&mut self) -> &mut UiState {
        &mut self.uis
    }

    /// Return the number of in-flight `transition` animations.
    #[must_use]
    pub fn active_transition_count(&self) -> usize {
        self.transitions.len()
    }

    /// Activate a registered menu by name (`Menus_ActivateByName`).
    ///
    /// Pushes the menu to the top of the menu stack, marks it visible, and
    /// executes its `on_open` script statements. Returns `false` if no menu
    /// with `name` is registered.
    pub fn activate_by_name(&mut self, name: &str) -> bool {
        self.activate_by_name_depth(name, 0)
    }

    /// Close a registered menu by name (`Menus_CloseByName`).
    ///
    /// Pops the menu from the stack, clears item focus, marks it hidden, and
    /// executes its `on_close` script statements. Returns `true` if the menu
    /// was open or visible, or `false` if unknown or already closed.
    pub fn close_by_name(&mut self, name: &str) -> bool {
        self.close_by_name_depth(name, 0)
    }

    /// Close every open/visible menu (`Menus_CloseAll`), running each visible
    /// menu's `on_close` script and emitting [`TaUiCommand::CloseAll`].
    pub fn close_all(&mut self) {
        self.close_all_depth(0);
    }

    /// Execute one Team Arena UI script line (which may contain multiple
    /// `;`-separated statements) against the currently active menu.
    pub fn run_script_line(&mut self, line: &str) {
        let context = self.menu_stack.last().copied();
        self.run_script_line_in_context(context, line, 0);
    }

    /// Update virtual cursor coordinates, adjust focus on the top menu, and
    /// fire `on_exit` / `on_enter` scripts on hover transitions
    /// (`Menu_HandleMouseMove`).
    pub fn handle_mouse_move(&mut self, x: f32, y: f32) {
        self.cursor_x = x;
        self.cursor_y = y;

        let Some(&menu_idx) = self.menu_stack.last() else {
            return;
        };
        let Some(menu) = self.menus.get(menu_idx) else {
            return;
        };
        if !menu.visible {
            return;
        }

        let prev_focused = menu.items.iter().position(|item| item.focused);
        let next_focused = menu
            .items
            .iter()
            .position(|item| item.is_interactive() && item.rect.contains(x, y));

        if prev_focused == next_focused {
            return;
        }

        self.change_focus(menu_idx, prev_focused, next_focused, 0);
    }

    /// Handle a key press on the active menu (`Menu_HandleKey`).
    ///
    /// Supports `K_ESCAPE` (`on_esc` or close), `K_TAB` / `K_UPARROW` /
    /// `K_DOWNARROW` focus and `ListBox` feeder cycling, `K_LEFTARROW` /
    /// `K_RIGHTARROW` slider/checkbox adjustments, and `K_MOUSE1` / `K_ENTER`
    /// item activation.
    pub fn handle_key(&mut self, key: i32) {
        let Some(&menu_idx) = self.menu_stack.last() else {
            return;
        };
        let Some(menu) = self.menus.get(menu_idx) else {
            return;
        };
        if !menu.visible {
            return;
        }

        if key == K_ESCAPE {
            let on_esc = menu.on_esc.clone();
            let menu_name = menu.name.clone();
            if on_esc.is_empty() {
                self.close_by_name_depth(&menu_name, 0);
            } else {
                self.run_script_list(Some(menu_idx), &on_esc, 0);
            }
            return;
        }

        // For mouse clicks, ensure the hovered item under the cursor is focused
        // before dispatching widget-specific interaction or on_action.
        if key == K_MOUSE1 {
            self.handle_mouse_click(menu_idx);
            return;
        }

        // Check focused item widget-specific handling first (mirrors Item_HandleKey).
        let focused_idx = self.menus.get(menu_idx).and_then(|m| {
            m.items
                .iter()
                .position(|item| item.focused && item.is_interactive())
        });

        if let Some(item_idx) = focused_idx
            && self.handle_focused_item_key(menu_idx, item_idx, key)
        {
            return;
        }

        match key {
            K_TAB | K_DOWNARROW | K_KP_DOWNARROW => {
                self.cycle_focus(menu_idx, FocusDirection::Next);
            }
            K_UPARROW | K_KP_UPARROW => {
                self.cycle_focus(menu_idx, FocusDirection::Prev);
            }
            K_ENTER | K_KP_ENTER => {
                if let Some(item_idx) = focused_idx {
                    self.trigger_item_action(menu_idx, item_idx, 0);
                }
            }
            _ => {}
        }
    }

    /// Advance active `transition` animations by `delta_ms` milliseconds.
    pub fn advance_transitions(&mut self, delta_ms: u32) {
        let mut idx = 0;
        while idx < self.transitions.len() {
            let done = {
                let tr = &mut self.transitions[idx];
                tr.accum_ms = tr.accum_ms.saturating_add(delta_ms);

                let Some(item) = self
                    .menus
                    .get_mut(tr.menu_idx)
                    .and_then(|menu| menu.items.get_mut(tr.item_idx))
                else {
                    self.transitions.swap_remove(idx);
                    continue;
                };

                while tr.step_time_ms > 0 && tr.accum_ms >= tr.step_time_ms {
                    tr.accum_ms -= tr.step_time_ms;
                    item.rect.x = approach(item.rect.x, tr.target.x, tr.step.x);
                    item.rect.y = approach(item.rect.y, tr.target.y, tr.step.y);
                    item.rect.w = approach(item.rect.w, tr.target.w, tr.step.w);
                    item.rect.h = approach(item.rect.h, tr.target.h, tr.step.h);
                    if item.rect == tr.target {
                        break;
                    }
                }
                item.rect == tr.target
            };

            if done {
                self.transitions.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
    }

    /// Paint all visible menus on the stack from bottom to top using [`UiSys`]
    /// primitives (`Menu_Paint` + `Item_Paint`).
    pub fn paint<S: UiSys>(&self, sys: &mut S) {
        for &menu_idx in &self.menu_stack {
            let Some(menu) = self.menus.get(menu_idx) else {
                continue;
            };
            if !menu.visible {
                continue;
            }

            if menu.fullscreen {
                ui_fill_rect(
                    sys,
                    &self.uis,
                    0.0,
                    0.0,
                    VIRTUAL_SCREEN_WIDTH,
                    VIRTUAL_SCREEN_HEIGHT,
                    [0.0, 0.0, 0.0, 1.0],
                );
            }

            for item in &menu.items {
                if !item.visible {
                    continue;
                }
                self.paint_item(sys, item);
            }
        }
    }

    /// Drain and return all queued [`TaUiCommand`] side effects in FIFO order.
    pub fn drain_commands(&mut self) -> Vec<TaUiCommand> {
        std::mem::take(&mut self.commands)
    }

    fn find_menu_index(&self, name: &str) -> Option<usize> {
        self.menus
            .iter()
            .position(|menu| menu.name.eq_ignore_ascii_case(name))
    }

    fn activate_by_name_depth(&mut self, name: &str, depth: usize) -> bool {
        let Some(idx) = self.find_menu_index(name) else {
            return false;
        };

        self.menu_stack.retain(|&open_idx| open_idx != idx);
        self.menu_stack.push(idx);

        let on_open = {
            let Some(menu) = self.menus.get_mut(idx) else {
                return false;
            };
            menu.visible = true;
            menu.on_open.clone()
        };

        self.run_script_list(Some(idx), &on_open, depth);
        true
    }

    fn close_by_name_depth(&mut self, name: &str, depth: usize) -> bool {
        let Some(idx) = self.find_menu_index(name) else {
            return false;
        };

        let on_stack = self.menu_stack.contains(&idx);
        let was_visible = self.menus.get(idx).is_some_and(|menu| menu.visible);
        if !on_stack && !was_visible {
            return false;
        }

        self.menu_stack.retain(|&open_idx| open_idx != idx);

        let on_close = {
            let Some(menu) = self.menus.get_mut(idx) else {
                return false;
            };
            menu.visible = false;
            for item in &mut menu.items {
                item.focused = false;
            }
            menu.on_close.clone()
        };

        if was_visible {
            self.run_script_list(Some(idx), &on_close, depth);
        }
        true
    }

    fn close_all_depth(&mut self, depth: usize) {
        let mut to_close: Vec<usize> = self.menu_stack.drain(..).rev().collect();
        for (idx, menu) in self.menus.iter().enumerate() {
            if menu.visible && !to_close.contains(&idx) {
                to_close.push(idx);
            }
        }

        let mut close_scripts = Vec::new();
        for idx in to_close {
            if let Some(menu) = self.menus.get_mut(idx) {
                let was_visible = menu.visible;
                menu.visible = false;
                for item in &mut menu.items {
                    item.focused = false;
                }
                if was_visible && !menu.on_close.is_empty() {
                    close_scripts.push((idx, menu.on_close.clone()));
                }
            }
        }

        for (idx, scripts) in close_scripts {
            self.run_script_list(Some(idx), &scripts, depth);
        }

        self.commands.push(TaUiCommand::CloseAll);
    }

    fn run_script_list(&mut self, context: Option<usize>, scripts: &[String], depth: usize) {
        if depth >= MAX_SCRIPT_DEPTH {
            return;
        }
        for line in scripts {
            self.run_script_line_in_context(context, line, depth);
        }
    }

    fn run_script_line_in_context(&mut self, context: Option<usize>, line: &str, depth: usize) {
        if depth >= MAX_SCRIPT_DEPTH {
            return;
        }
        let statements = parse_script_statements(line);
        for tokens in statements {
            self.execute_statement(context, &tokens, depth);
        }
    }

    fn execute_statement(&mut self, context: Option<usize>, tokens: &[String], depth: usize) {
        let Some(cmd) = tokens.first() else {
            return;
        };
        let args = &tokens[1..];
        let lower = cmd.to_ascii_lowercase();

        match lower.as_str() {
            "open" => {
                if let Some(name) = args.first() {
                    self.activate_by_name_depth(name, depth + 1);
                }
            }
            "conditionalopen" => {
                if let (Some(cvar), Some(when_nonzero), Some(when_zero)) =
                    (args.first(), args.get(1), args.get(2))
                {
                    let target = if self.cvar_float(cvar) == 0.0 {
                        when_zero
                    } else {
                        when_nonzero
                    };
                    self.activate_by_name_depth(target, depth + 1);
                }
            }
            "close" => {
                if let Some(name) = args.first() {
                    self.close_by_name_depth(name, depth + 1);
                }
            }
            "closeall" => {
                self.close_all_depth(depth + 1);
            }
            "play" | "playlooped" => {
                if let Some(sound) = args.first() {
                    self.commands.push(TaUiCommand::PlaySound(sound.clone()));
                }
            }
            "setcvar" => {
                if let (Some(var), Some(val)) = (args.first(), args.get(1)) {
                    self.update_cvar_and_emit(var, val);
                }
            }
            "setplayermodel" => {
                if let Some(model) = args.first() {
                    self.update_cvar_and_emit("team_model", model);
                }
            }
            "setplayerhead" => {
                if let Some(head) = args.first() {
                    self.update_cvar_and_emit("team_headmodel", head);
                }
            }
            "exec" => {
                if !args.is_empty() {
                    self.commands.push(TaUiCommand::ExecConsole(args.join(" ")));
                }
            }
            "show" | "fadein" => {
                if let (Some(menu_idx), Some(group)) = (context, args.first()) {
                    self.set_group_visibility(menu_idx, group, ItemVisibility::Visible);
                }
            }
            "hide" | "fadeout" => {
                if let (Some(menu_idx), Some(group)) = (context, args.first()) {
                    self.set_group_visibility(menu_idx, group, ItemVisibility::Hidden);
                }
            }
            "setfocus" => {
                if let (Some(menu_idx), Some(target)) = (context, args.first()) {
                    self.set_focus_by_name(menu_idx, target, depth + 1);
                }
            }
            "setitemcolor" => {
                if let Some(menu_idx) = context {
                    self.apply_set_item_color(menu_idx, args);
                }
            }
            "uiscript" => {
                self.dispatch_ui_script(args, depth + 1);
            }
            "transition" => {
                if let Some(menu_idx) = context {
                    self.apply_transition(menu_idx, args);
                }
            }
            "quit" => {
                self.commands.push(TaUiCommand::Quit);
            }
            _ => {}
        }
    }

    fn dispatch_ui_script(&mut self, args: &[String], depth: usize) {
        let Some(name) = args.first() else {
            return;
        };
        let rest: Vec<String> = args[1..].to_vec();
        self.commands.push(TaUiCommand::UiScript {
            name: name.clone(),
            args: rest,
        });

        if name.eq_ignore_ascii_case("Quit") {
            self.commands.push(TaUiCommand::Quit);
        } else if name.eq_ignore_ascii_case("closeingame") {
            self.close_all_depth(depth);
        }
    }

    fn set_group_visibility(&mut self, menu_idx: usize, group: &str, visibility: ItemVisibility) {
        let Some(menu) = self.menus.get_mut(menu_idx) else {
            return;
        };
        let visible = matches!(visibility, ItemVisibility::Visible);
        for item in &mut menu.items {
            if item.matches_group(group) {
                item.visible = visible;
                if !visible {
                    item.focused = false;
                }
            }
        }
    }

    fn set_focus_by_name(&mut self, menu_idx: usize, target: &str, depth: usize) {
        let Some(menu) = self.menus.get(menu_idx) else {
            return;
        };
        let next_idx = menu
            .items
            .iter()
            .position(|item| item.is_interactive() && item.name.eq_ignore_ascii_case(target));
        let Some(next_idx) = next_idx else {
            return;
        };
        let prev_idx = menu.items.iter().position(|item| item.focused);
        if prev_idx == Some(next_idx) {
            return;
        }
        self.change_focus(menu_idx, prev_idx, Some(next_idx), depth);
    }

    fn apply_set_item_color(&mut self, menu_idx: usize, args: &[String]) {
        if args.len() < 6 {
            return;
        }
        let target = &args[0];
        let slot = if args[1].eq_ignore_ascii_case("forecolor") {
            ColorSlot::Fore
        } else if args[1].eq_ignore_ascii_case("backcolor") {
            ColorSlot::Back
        } else {
            return;
        };

        let (Ok(r), Ok(g), Ok(b), Ok(a)) = (
            args[2].parse::<f32>(),
            args[3].parse::<f32>(),
            args[4].parse::<f32>(),
            args[5].parse::<f32>(),
        ) else {
            return;
        };
        let color = [r, g, b, a];

        let Some(menu) = self.menus.get_mut(menu_idx) else {
            return;
        };
        for item in &mut menu.items {
            if item.matches_group(target) {
                match slot {
                    ColorSlot::Fore => item.forecolor = color,
                    ColorSlot::Back => item.backcolor = color,
                }
            }
        }
    }

    fn apply_transition(&mut self, menu_idx: usize, args: &[String]) {
        let Some(target) = args.first() else {
            return;
        };

        // Full Team Arena form:
        // transition <name> <x1> <y1> <w1> <h1_> <x2> <y2> <w2> <h2_> <time_ms> <steps>
        if args.len() >= 11 {
            let Some(rect_from) = parse_rect(&args[1..5]) else {
                return;
            };
            let Some(rect_to) = parse_rect(&args[5..9]) else {
                return;
            };
            let Ok(step_time_ms) = args[9].parse::<u32>() else {
                return;
            };
            let Ok(steps) = args[10].parse::<f32>() else {
                return;
            };

            let matching_indices: Vec<usize> = self.menus.get(menu_idx).map_or_default(|menu| {
                menu.items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| item.matches_group(target).then_some(i))
                    .collect()
            });

            for item_idx in matching_indices {
                self.transitions
                    .retain(|tr| !(tr.menu_idx == menu_idx && tr.item_idx == item_idx));

                if let Some(item) = self
                    .menus
                    .get_mut(menu_idx)
                    .and_then(|menu| menu.items.get_mut(item_idx))
                {
                    item.visible = true;
                    if step_time_ms == 0 || steps <= 0.0 {
                        item.rect = rect_to;
                    } else {
                        item.rect = rect_from;
                        let step = RuntimeRect::new(
                            (rect_to.x - rect_from.x).abs() / steps,
                            (rect_to.y - rect_from.y).abs() / steps,
                            (rect_to.w - rect_from.w).abs() / steps,
                            (rect_to.h - rect_from.h).abs() / steps,
                        );
                        self.transitions.push(ItemTransition {
                            menu_idx,
                            item_idx,
                            target: rect_to,
                            step,
                            step_time_ms,
                            accum_ms: 0,
                        });
                    }
                }
            }
            return;
        }

        // Shorthand immediate target form: transition <name> <x> <y> <w> <h>
        if args.len() >= 5
            && let Some(rect_to) = parse_rect(&args[1..5])
            && let Some(menu) = self.menus.get_mut(menu_idx)
        {
            for item in &mut menu.items {
                if item.matches_group(target) {
                    item.visible = true;
                    item.rect = rect_to;
                }
            }
        }
    }

    fn change_focus(
        &mut self,
        menu_idx: usize,
        prev_idx: Option<usize>,
        next_idx: Option<usize>,
        depth: usize,
    ) {
        if let Some(prev) = prev_idx {
            let exit_scripts = self
                .menus
                .get_mut(menu_idx)
                .and_then(|menu| menu.items.get_mut(prev))
                .map(|item| {
                    item.focused = false;
                    item.on_exit.clone()
                });
            if let Some(scripts) = exit_scripts {
                self.run_script_list(Some(menu_idx), &scripts, depth);
            }
        }

        if let Some(next) = next_idx {
            let enter_scripts = self
                .menus
                .get_mut(menu_idx)
                .filter(|menu| menu.visible)
                .and_then(|menu| menu.items.get_mut(next))
                .filter(|item| item.is_interactive())
                .map(|item| {
                    item.focused = true;
                    item.on_enter.clone()
                });
            if let Some(scripts) = enter_scripts {
                self.run_script_list(Some(menu_idx), &scripts, depth);
            }
        }
    }

    fn cycle_focus(&mut self, menu_idx: usize, direction: FocusDirection) {
        let Some(menu) = self.menus.get(menu_idx) else {
            return;
        };
        let interactive: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| item.is_interactive().then_some(idx))
            .collect();

        if interactive.is_empty() {
            return;
        }

        let prev_idx = menu.items.iter().position(|item| item.focused);
        let next_idx = match prev_idx.and_then(|curr| interactive.iter().position(|&i| i == curr)) {
            Some(pos) => match direction {
                FocusDirection::Next => interactive[(pos + 1) % interactive.len()],
                FocusDirection::Prev => {
                    interactive[(pos + interactive.len() - 1) % interactive.len()]
                }
            },
            None => match direction {
                FocusDirection::Next => interactive[0],
                FocusDirection::Prev => interactive[interactive.len() - 1],
            },
        };

        if prev_idx != Some(next_idx) {
            self.change_focus(menu_idx, prev_idx, Some(next_idx), 0);
        }
    }

    fn handle_mouse_click(&mut self, menu_idx: usize) {
        let Some(menu) = self.menus.get(menu_idx) else {
            return;
        };
        let hit_idx = menu.items.iter().position(|item| {
            item.is_interactive() && item.rect.contains(self.cursor_x, self.cursor_y)
        });
        let Some(item_idx) = hit_idx else {
            return;
        };

        let prev_idx = menu.items.iter().position(|item| item.focused);
        if prev_idx != Some(item_idx) {
            self.change_focus(menu_idx, prev_idx, Some(item_idx), 0);
        }

        // Re-check item state in case on_exit / on_enter changed menu visibility.
        let kind = self
            .menus
            .get(menu_idx)
            .filter(|m| m.visible)
            .and_then(|m| m.items.get(item_idx))
            .filter(|item| item.is_interactive())
            .map(|item| item.kind);

        let Some(kind) = kind else {
            return;
        };

        match kind {
            RuntimeItemKind::CheckBox => {
                self.toggle_checkbox(menu_idx, item_idx);
                self.trigger_item_action(menu_idx, item_idx, 0);
            }
            RuntimeItemKind::Slider => {
                self.set_slider_from_cursor(menu_idx, item_idx);
                self.trigger_item_action(menu_idx, item_idx, 0);
            }
            RuntimeItemKind::ListBox => {
                self.select_listbox_from_cursor(menu_idx, item_idx);
                self.trigger_item_action(menu_idx, item_idx, 0);
            }
            RuntimeItemKind::Text
            | RuntimeItemKind::Button
            | RuntimeItemKind::EditField
            | RuntimeItemKind::OwnerDraw
            | RuntimeItemKind::Multi => {
                self.trigger_item_action(menu_idx, item_idx, 0);
            }
        }
    }

    fn handle_focused_item_key(&mut self, menu_idx: usize, item_idx: usize, key: i32) -> bool {
        let Some(kind) = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .map(|item| item.kind)
        else {
            return false;
        };

        match kind {
            RuntimeItemKind::CheckBox => match key {
                K_ENTER | K_KP_ENTER | K_LEFTARROW | K_KP_LEFTARROW | K_RIGHTARROW
                | K_KP_RIGHTARROW => {
                    self.toggle_checkbox(menu_idx, item_idx);
                    self.trigger_item_action(menu_idx, item_idx, 0);
                    true
                }
                _ => false,
            },
            RuntimeItemKind::Slider => match key {
                K_RIGHTARROW | K_KP_RIGHTARROW | K_ENTER | K_KP_ENTER => {
                    self.step_slider(menu_idx, item_idx, StepDirection::Increase);
                    self.trigger_item_action(menu_idx, item_idx, 0);
                    true
                }
                K_LEFTARROW | K_KP_LEFTARROW => {
                    self.step_slider(menu_idx, item_idx, StepDirection::Decrease);
                    self.trigger_item_action(menu_idx, item_idx, 0);
                    true
                }
                _ => false,
            },
            RuntimeItemKind::ListBox => self.handle_listbox_key(menu_idx, item_idx, key),
            RuntimeItemKind::Text
            | RuntimeItemKind::Button
            | RuntimeItemKind::EditField
            | RuntimeItemKind::OwnerDraw
            | RuntimeItemKind::Multi => false,
        }
    }

    fn handle_listbox_key(&mut self, menu_idx: usize, item_idx: usize, key: i32) -> bool {
        let Some(feeder) = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .and_then(|item| item.feeder_id)
        else {
            return false;
        };

        match key {
            K_UPARROW | K_KP_UPARROW => {
                self.feeders.select_prev(feeder);
                self.trigger_item_action(menu_idx, item_idx, 0);
                true
            }
            K_DOWNARROW | K_KP_DOWNARROW => {
                self.feeders.select_next(feeder);
                self.trigger_item_action(menu_idx, item_idx, 0);
                true
            }
            K_HOME | K_KP_HOME => {
                self.feeders.select(feeder, 0);
                self.trigger_item_action(menu_idx, item_idx, 0);
                true
            }
            K_END | K_KP_END => {
                let count = self.feeders.count(feeder);
                if count > 0 {
                    self.feeders.select(feeder, count - 1);
                }
                self.trigger_item_action(menu_idx, item_idx, 0);
                true
            }
            K_MWHEELUP => {
                let offset = self.feeders.scroll_offset(feeder).saturating_sub(1);
                self.feeders.set_scroll_offset(feeder, offset);
                true
            }
            K_MWHEELDOWN => {
                let offset = self.feeders.scroll_offset(feeder).saturating_add(1);
                self.feeders.set_scroll_offset(feeder, offset);
                true
            }
            _ => false,
        }
    }

    fn toggle_checkbox(&mut self, menu_idx: usize, item_idx: usize) {
        let Some(cvar_name) = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .and_then(|item| item.cvar.clone())
        else {
            return;
        };

        let next_value = if self.cvar_is_truthy(&cvar_name) {
            "0"
        } else {
            "1"
        };
        self.update_cvar_and_emit(&cvar_name, next_value);
    }

    fn step_slider(&mut self, menu_idx: usize, item_idx: usize, direction: StepDirection) {
        let Some((cvar_name, range)) = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .and_then(|item| {
                item.cvar
                    .clone()
                    .map(|cvar| (cvar, item.slider_range.unwrap_or((0.0, 1.0))))
            })
        else {
            return;
        };

        let (min_val, max_val) = normalize_range(range);
        let step = (max_val - min_val) / SLIDER_KEYBOARD_STEPS;
        let current = self
            .cvar_value(&cvar_name)
            .map_or(min_val, |raw| raw.trim().parse::<f32>().unwrap_or(min_val));
        let updated = match direction {
            StepDirection::Increase => (current + step).clamp(min_val, max_val),
            StepDirection::Decrease => (current - step).clamp(min_val, max_val),
        };
        self.update_cvar_and_emit(&cvar_name, &format_slider_value(updated));
    }

    fn set_slider_from_cursor(&mut self, menu_idx: usize, item_idx: usize) {
        let Some((cvar_name, rect, range)) = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .and_then(|item| {
                item.cvar
                    .clone()
                    .map(|cvar| (cvar, item.rect, item.slider_range.unwrap_or((0.0, 1.0))))
            })
        else {
            return;
        };

        let (min_val, max_val) = normalize_range(range);
        let ratio = if rect.w > 0.0 {
            ((self.cursor_x - rect.x) / rect.w).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let value = min_val + ratio * (max_val - min_val);
        self.update_cvar_and_emit(&cvar_name, &format_slider_value(value));
    }

    fn select_listbox_from_cursor(&mut self, menu_idx: usize, item_idx: usize) {
        let Some((feeder, rect)) = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .and_then(|item| item.feeder_id.map(|id| (id, item.rect)))
        else {
            return;
        };

        let rel_y = (self.cursor_y - rect.y).max(0.0);
        let row = floor_nonneg_f32_to_usize(rel_y / LISTBOX_ROW_HEIGHT);
        let index = self.feeders.scroll_offset(feeder).saturating_add(row);
        self.feeders.select(feeder, index);
    }

    fn trigger_item_action(&mut self, menu_idx: usize, item_idx: usize, depth: usize) {
        let scripts = self
            .menus
            .get(menu_idx)
            .and_then(|menu| menu.items.get(item_idx))
            .map(|item| item.on_action.clone());
        if let Some(scripts) = scripts {
            self.run_script_list(Some(menu_idx), &scripts, depth);
        }
    }

    fn update_cvar_and_emit(&mut self, name: &str, value: &str) {
        self.cvars
            .insert(name.to_ascii_lowercase(), value.to_owned());
        self.commands.push(TaUiCommand::SetCvar {
            name: name.to_owned(),
            value: value.to_owned(),
        });
    }

    fn cvar_is_truthy(&self, name: &str) -> bool {
        let Some(raw) = self.cvar_value(name) else {
            return false;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("false") {
            return false;
        }
        trimmed.parse::<f32>() != Ok(0.0)
    }

    fn paint_item<S: UiSys>(&self, sys: &mut S, item: &RuntimeItem) {
        if item.backcolor[3] > 0.0 {
            ui_fill_rect(
                sys,
                &self.uis,
                item.rect.x,
                item.rect.y,
                item.rect.w,
                item.rect.h,
                item.backcolor,
            );
        }

        let fore = if item.enabled {
            item.forecolor
        } else {
            [
                item.forecolor[0] * 0.5,
                item.forecolor[1] * 0.5,
                item.forecolor[2] * 0.5,
                item.forecolor[3] * 0.5,
            ]
        };

        let tx = screen_coord_to_i32(item.rect.x);
        let ty = screen_coord_to_i32(item.rect.y);

        match item.kind {
            RuntimeItemKind::Text
            | RuntimeItemKind::Button
            | RuntimeItemKind::Multi
            | RuntimeItemKind::OwnerDraw => {
                if item.focused || (item.text.is_empty() && item.backcolor[3] <= 0.0) {
                    ui_draw_rect(
                        sys,
                        &self.uis,
                        item.rect.x,
                        item.rect.y,
                        item.rect.w,
                        item.rect.h,
                        fore,
                    );
                }
                if !item.text.is_empty() {
                    ui_draw_string(
                        sys,
                        &self.uis,
                        tx,
                        ty,
                        item.text.as_bytes(),
                        UI_LEFT | UI_SMALLFONT,
                        fore,
                    );
                }
            }
            RuntimeItemKind::CheckBox => {
                self.paint_checkbox(sys, item, tx, ty, fore);
            }
            RuntimeItemKind::Slider => {
                self.paint_slider(sys, item, tx, ty, fore);
            }
            RuntimeItemKind::ListBox => {
                ui_draw_rect(
                    sys,
                    &self.uis,
                    item.rect.x,
                    item.rect.y,
                    item.rect.w,
                    item.rect.h,
                    fore,
                );
                if let Some(feeder) = item.feeder_id {
                    self.paint_listbox_rows(sys, item, feeder, fore);
                }
            }
            RuntimeItemKind::EditField => {
                self.paint_edit_field(sys, item, tx, ty, fore);
            }
        }
    }

    fn paint_checkbox<S: UiSys>(
        &self,
        sys: &mut S,
        item: &RuntimeItem,
        tx: i32,
        ty: i32,
        fore: Vec4,
    ) {
        if !item.text.is_empty() {
            ui_draw_string(
                sys,
                &self.uis,
                tx,
                ty,
                item.text.as_bytes(),
                UI_LEFT | UI_SMALLFONT,
                fore,
            );
        }
        let box_size = item.rect.h.clamp(8.0, 16.0);
        let box_x = (item.rect.x + item.rect.w - box_size).max(item.rect.x);
        ui_draw_rect(sys, &self.uis, box_x, item.rect.y, box_size, box_size, fore);
        let checked = item
            .cvar
            .as_deref()
            .is_some_and(|cvar| self.cvar_is_truthy(cvar));
        if checked {
            ui_fill_rect(
                sys,
                &self.uis,
                box_x + 2.0,
                item.rect.y + 2.0,
                (box_size - 4.0).max(2.0),
                (box_size - 4.0).max(2.0),
                fore,
            );
        }
    }

    fn paint_slider<S: UiSys>(
        &self,
        sys: &mut S,
        item: &RuntimeItem,
        tx: i32,
        ty: i32,
        fore: Vec4,
    ) {
        if !item.text.is_empty() {
            ui_draw_string(
                sys,
                &self.uis,
                tx,
                ty,
                item.text.as_bytes(),
                UI_LEFT | UI_SMALLFONT,
                fore,
            );
        }
        let track_h = 4.0_f32.min(item.rect.h.max(2.0));
        let track_y = item.rect.y + (item.rect.h - track_h) * 0.5;
        ui_draw_rect(
            sys,
            &self.uis,
            item.rect.x,
            track_y,
            item.rect.w,
            track_h,
            fore,
        );
        let (min_val, max_val) = normalize_range(item.slider_range.unwrap_or((0.0, 1.0)));
        let current = item
            .cvar
            .as_deref()
            .map_or(min_val, |cvar| self.cvar_float(cvar));
        let span = (max_val - min_val).max(f32::EPSILON);
        let frac = ((current - min_val) / span).clamp(0.0, 1.0);
        let thumb_w = 6.0_f32.min(item.rect.w.max(2.0));
        let thumb_x = item.rect.x + frac * (item.rect.w - thumb_w).max(0.0);
        ui_fill_rect(
            sys,
            &self.uis,
            thumb_x,
            item.rect.y,
            thumb_w,
            item.rect.h.max(4.0),
            fore,
        );
    }

    fn paint_edit_field<S: UiSys>(
        &self,
        sys: &mut S,
        item: &RuntimeItem,
        tx: i32,
        ty: i32,
        fore: Vec4,
    ) {
        ui_draw_rect(
            sys,
            &self.uis,
            item.rect.x,
            item.rect.y,
            item.rect.w,
            item.rect.h,
            fore,
        );
        let display = item
            .cvar
            .as_deref()
            .and_then(|cvar| self.cvar_value(cvar))
            .unwrap_or(item.text.as_str());
        if !display.is_empty() {
            ui_draw_string(
                sys,
                &self.uis,
                tx + 2,
                ty,
                display.as_bytes(),
                UI_LEFT | UI_SMALLFONT,
                fore,
            );
        }
    }

    fn paint_listbox_rows<S: UiSys>(
        &self,
        sys: &mut S,
        item: &RuntimeItem,
        feeder: FeederId,
        fore: Vec4,
    ) {
        let count = self.feeders.count(feeder);
        let start = self.feeders.scroll_offset(feeder);
        let selected = self.feeders.selected_index(feeder);
        let mut row_y = item.rect.y;
        let max_y = item.rect.y + item.rect.h;

        for idx in start..count {
            if row_y + LISTBOX_ROW_HEIGHT > max_y + f32::EPSILON {
                break;
            }
            if selected == Some(idx) {
                ui_fill_rect(
                    sys,
                    &self.uis,
                    item.rect.x + 1.0,
                    row_y,
                    (item.rect.w - 2.0).max(0.0),
                    LISTBOX_ROW_HEIGHT,
                    [fore[0], fore[1], fore[2], 0.25],
                );
            }
            if let Some(label) = self.feeders.item_text(feeder, idx) {
                ui_draw_string(
                    sys,
                    &self.uis,
                    screen_coord_to_i32(item.rect.x + 2.0),
                    screen_coord_to_i32(row_y),
                    label.as_bytes(),
                    UI_LEFT | UI_SMALLFONT,
                    fore,
                );
            }
            row_y += LISTBOX_ROW_HEIGHT;
        }
    }
}

/// Tokenize a Team Arena script string into semicolon-delimited statements,
/// honoring double-quoted strings (including empty `""` tokens).
fn parse_script_statements(script: &str) -> Vec<Vec<String>> {
    let mut statements = Vec::new();
    let mut current_stmt = Vec::new();
    let mut current_tok = String::new();
    let mut in_token = false;
    let mut in_quotes = false;
    let mut chars = script.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '\\' && chars.peek() == Some(&'"') {
                if let Some(escaped) = chars.next() {
                    current_tok.push(escaped);
                }
            } else if ch == '"' {
                in_quotes = false;
            } else {
                current_tok.push(ch);
            }
            continue;
        }

        match ch {
            '"' => {
                in_quotes = true;
                in_token = true;
            }
            ';' => {
                if in_token {
                    current_stmt.push(std::mem::take(&mut current_tok));
                    in_token = false;
                }
                if !current_stmt.is_empty() {
                    statements.push(std::mem::take(&mut current_stmt));
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    current_stmt.push(std::mem::take(&mut current_tok));
                    in_token = false;
                }
            }
            other => {
                in_token = true;
                current_tok.push(other);
            }
        }
    }

    if in_token {
        current_stmt.push(current_tok);
    }
    if !current_stmt.is_empty() {
        statements.push(current_stmt);
    }

    statements
}

fn parse_rect(slice: &[String]) -> Option<RuntimeRect> {
    if slice.len() < 4 {
        return None;
    }
    let x = slice[0].parse::<f32>().ok()?;
    let y = slice[1].parse::<f32>().ok()?;
    let w = slice[2].parse::<f32>().ok()?;
    let h = slice[3].parse::<f32>().ok()?;
    Some(RuntimeRect::new(x, y, w, h))
}

const fn normalize_range(range: (f32, f32)) -> (f32, f32) {
    if range.0 <= range.1 {
        range
    } else {
        (range.1, range.0)
    }
}

fn format_slider_value(value: f32) -> String {
    let rounded = (value * 10_000.0).round() / 10_000.0;
    if (rounded - rounded.round()).abs() < 1e-4 {
        format!("{:.0}", rounded.round())
    } else {
        let raw = format!("{rounded:.4}");
        raw.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn approach(current: f32, target: f32, step: f32) -> f32 {
    if step <= 0.0 || (target - current).abs() <= step {
        target
    } else if current < target {
        current + step
    } else {
        current - step
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "virtual 640x480 screen coordinates are bounded floats truncated to i32 like C UI_DrawString"
)]
fn screen_coord_to_i32(value: f32) -> i32 {
    value.clamp(-32_768.0, 32_768.0) as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "non-negative bounded row index converted from floor(rel_y / row_height)"
)]
fn floor_nonneg_f32_to_usize(value: f32) -> usize {
    value.clamp(0.0, 1_000_000.0).floor() as usize
}
