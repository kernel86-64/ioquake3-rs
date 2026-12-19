//! Authentic client world entity simulation (`trigger_push`, `trigger_teleport`,
//! `trigger_hurt`, pickup items with respawn timers) and client connection /
//! UI menu state transitions (`CA_DISCONNECTED` vs `CA_ACTIVE`).

use ioq3_game::bg_misc::{BG_NUM_ITEMS, bg_itemlist, bg_player_touches_item};
use ioq3_game::bg_public::{
    CROUCH_HEIGHT, DEFAULT_GRAVITY, DEFAULT_HEIGHT, EF_NODRAW, ET_ITEM, GItem, IT_AMMO, IT_ARMOR,
    IT_HEALTH, IT_HOLDABLE, IT_POWERUP, IT_TEAM, IT_WEAPON, MAX_CLIENTS, MAX_POWERUPS, MINS_Z,
    PERS_TEAM, PLAYER_WIDTH, PM_DEAD, PM_NOCLIP, PM_NORMAL, PMF_DUCKED, PW_BATTLESUIT, PW_QUAD,
    PW_REGEN, STAT_ARMOR, STAT_HEALTH, STAT_MAX_HEALTH, TEAM_FREE,
};
use ioq3_game::g_combat::{DAMAGE_NO_PROTECTION, DEFAULT_PLAYER_MASS, compute_damage};
use ioq3_game::g_items::{
    FinishSpawnOutcome, ITEM_PHYSICS_BOUNCE, ItemPostPickup, ItemRules, PickupPredictMode,
    finish_spawning_item, respawn_item, touch_item,
};
use ioq3_game::g_spawn::{
    SpawnVars, parse_entity_lump, should_spawn_entity_for_gametype, spawn_float, spawn_int,
    spawn_string, spawn_vector,
};
use ioq3_game::g_trigger::{
    JumpPadEventStatus, TriggerHurtState, TriggerPushOutcome, aim_at_target, entity_abs_bounds,
    parse_brush_model_index, spawn_trigger_entity, trigger_hurt_touch, trigger_push_touch,
    trigger_teleport_touch,
};
use ioq3_game::g_utils::{GEntity, set_origin};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::vector_add;

/// UI menu constant: close all menus (`UIMENU_NONE`).
pub(crate) const UIMENU_NONE: i32 = 0;
/// UI menu constant: top-level main menu (`UIMENU_MAIN`).
pub(crate) const UIMENU_MAIN: i32 = 1;
/// UI menu constant: translucent in-game pause menu (`UIMENU_INGAME`).
pub(crate) const UIMENU_INGAME: i32 = 2;

/// Key catcher bit for console input (`KEYCATCH_CONSOLE`).
#[cfg(test)]
pub(crate) const KEYCATCH_CONSOLE: i32 = 0x01;
/// Key catcher bit for `ui.qvm` menu input (`KEYCATCH_UI`).
pub(crate) const KEYCATCH_UI: i32 = 0x02;

/// Default maximum player health (`100`) used when `STAT_MAX_HEALTH` is unset.
pub(crate) const DEFAULT_MAX_HEALTH: i32 = 100;
/// Default Quad Damage multiplier (`g_quadfactor` default `3.0`).
pub(crate) const DEFAULT_QUAD_FACTOR: f32 = 3.0;
/// Number of 1-second blink/wearoff warning intervals before a powerup expires (`POWERUP_BLINKS`).
pub(crate) const POWERUP_BLINKS: i32 = 5;
/// Duration of one powerup blink/wearoff warning interval in milliseconds (`POWERUP_BLINK_TIME`).
pub(crate) const POWERUP_BLINK_TIME_MS: i32 = 1_000;

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "matches C float conversion for damage scaling"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C (int)(damage * s_quadFactor) truncation"
)]
const fn f32_to_i32_trunc(value: f32) -> i32 {
    value as i32
}

/// Clears any expired timed powerup entries in `ps.powerups` (`ClientEndFrame` in `g_active.c`).
///
/// Unlimited entries (`i32::MAX`, e.g. CTF flags) and inactive (`<= 0`) slots are preserved.
pub(crate) fn expire_player_powerups(ps: &mut PlayerState, now_ms: i32) {
    for slot in &mut ps.powerups {
        if *slot > 0 && *slot != i32::MAX && *slot <= now_ms {
            *slot = 0;
        }
    }
}

/// Returns `true` when `ps` holds an active `powerup` slot at `now_ms`.
pub(crate) fn has_active_powerup(ps: &PlayerState, powerup: usize, now_ms: i32) -> bool {
    ps.powerups
        .get(powerup)
        .copied()
        .is_some_and(|until| until > now_ms)
}

/// Returns the active Quad Damage weapon multiplier (`g_quadfactor`, default `3.0`) when
/// `PW_QUAD` is active at `now_ms`, or `1.0` otherwise (`FireWeapon` in `g_weapon.c`).
pub(crate) fn quad_damage_factor(ps: &PlayerState, now_ms: i32, g_quadfactor: f32) -> f32 {
    if !has_active_powerup(ps, PW_QUAD, now_ms) {
        return 1.0;
    }
    if g_quadfactor.is_finite() && g_quadfactor > 0.0 {
        g_quadfactor
    } else {
        DEFAULT_QUAD_FACTOR
    }
}

/// Multiplies a base damage value by `factor`, matching C `damage *= s_quadFactor`.
pub(crate) fn scale_quad_damage(base_damage: i32, factor: f32) -> i32 {
    if base_damage <= 0 || !factor.is_finite() || factor <= 0.0 {
        return 0;
    }
    f32_to_i32_trunc(i32_to_f32(base_damage) * factor).max(1)
}

/// Authentic `CG_PowerupTimerSounds` (`code/cgame/cg_view.c`): returns `true` when any timed
/// powerup crosses a 1-second boundary within its final `POWERUP_BLINKS * POWERUP_BLINK_TIME_MS`
/// (5s, 4s, 3s, 2s, 1s remaining) between `old_time_ms` and `now_ms`.
pub(crate) fn check_powerup_wearoff_warning(
    powerups: &[i32; MAX_POWERUPS],
    old_time_ms: i32,
    now_ms: i32,
) -> bool {
    if now_ms <= old_time_ms {
        return false;
    }
    let window_ms = POWERUP_BLINKS * POWERUP_BLINK_TIME_MS;
    for &until in powerups {
        if until <= now_ms || until == i32::MAX {
            continue;
        }
        let rem_now = until.saturating_sub(now_ms);
        if rem_now >= window_ms {
            continue;
        }
        let rem_old = until.saturating_sub(old_time_ms);
        if rem_now / POWERUP_BLINK_TIME_MS != rem_old / POWERUP_BLINK_TIME_MS {
            return true;
        }
    }
    false
}

/// Authentic `ClientTimerActions` regeneration tick (`code/game/g_active.c`): while `PW_REGEN`
/// is active and the player is alive, heals `+15` hp/sec up to `max_health * 1.1` (110) and
/// `+5` hp/sec up to `max_health * 2` (200). Returns `true` if health increased this frame.
pub(crate) fn tick_player_regen(
    ps: &mut PlayerState,
    residual_ms: &mut i32,
    dt_ms: i32,
    now_ms: i32,
) -> bool {
    if ps.stats[STAT_HEALTH] <= 0 || !has_active_powerup(ps, PW_REGEN, now_ms) {
        *residual_ms = 0;
        return false;
    }
    *residual_ms = residual_ms.saturating_add(dt_ms.max(0));
    let max_health = if ps.stats[STAT_MAX_HEALTH] > 0 {
        ps.stats[STAT_MAX_HEALTH]
    } else {
        DEFAULT_MAX_HEALTH
    };
    let soft_cap = (max_health * 11) / 10;
    let hard_cap = max_health * 2;
    let mut healed = false;
    while *residual_ms >= 1_000 {
        *residual_ms -= 1_000;
        let hp = ps.stats[STAT_HEALTH];
        if hp < max_health {
            ps.stats[STAT_HEALTH] = (hp + 15).min(soft_cap);
            healed = true;
        } else if hp < hard_cap {
            ps.stats[STAT_HEALTH] = (hp + 5).min(hard_cap);
            healed = true;
        }
    }
    healed
}

/// Default deterministic PRNG seed for target selection and respawn jitter.
const DEFAULT_PRNG_SEED: i32 = 0x1337_5EED;

/// Whether the client started with `ui.qvm` enabled or bypassed via `--no-ui`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiStartupMode {
    /// Normal startup: begin in [`ClientConnState::Disconnected`] at `UIMENU_MAIN`.
    Enabled,
    /// `--no-ui`: begin directly in [`ClientConnState::Active`].
    Disabled,
}

/// Whether the drop-down console is currently open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConsoleVisibility {
    /// Console is open and captures keys.
    Open,
    /// Console is closed.
    Closed,
}

/// Whether `ui.qvm` currently owns the `KEYCATCH_UI` key catcher bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiCatcherState {
    /// `KEYCATCH_UI` is set: `ui.qvm` receives key events.
    Active,
    /// `KEYCATCH_UI` is clear: gameplay owns key events.
    Inactive,
}

impl UiCatcherState {
    /// Converts a raw Quake III key-catcher bitmask into a [`UiCatcherState`].
    pub(crate) const fn from_bits(catcher: i32) -> Self {
        if catcher & KEYCATCH_UI != 0 {
            Self::Active
        } else {
            Self::Inactive
        }
    }
}

/// Whether `ui.qvm` reports fullscreen menu coverage (`UI_IS_FULLSCREEN`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UiFullscreenState {
    /// Menu covers the full screen (`UI_IS_FULLSCREEN != 0`); skip 3D world rendering.
    Fullscreen,
    /// Menu does not cover the full screen (`UI_IS_FULLSCREEN == 0`).
    NotFullscreen,
}

impl UiFullscreenState {
    /// Converts the integer return value of `UI_IS_FULLSCREEN` into [`UiFullscreenState`].
    pub(crate) const fn from_vm_flag(flag: i32) -> Self {
        if flag != 0 {
            Self::Fullscreen
        } else {
            Self::NotFullscreen
        }
    }
}

/// Client connection state mirroring `connstate_t` (`CA_DISCONNECTED`,
/// `CA_CONNECTING`/`CA_CHALLENGING`/`CA_CONNECTED`/`CA_LOADING`, `CA_ACTIVE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClientConnState {
    /// Not in a map (`CA_DISCONNECTED`): `UIMENU_MAIN` is forced up whenever UI pops.
    #[default]
    Disconnected,
    /// Connecting to a remote server (`CA_CONNECTING`..`CA_PRIMED`): offline map is NEVER
    /// rendered or simulated; a connecting status screen is drawn and ESC cancels cleanly.
    Connecting,
    /// Active in a loaded map (`CA_ACTIVE`): 3D world renders and ESC toggles `UIMENU_INGAME`.
    Active,
}

/// High-level client action parsed from a `ui.qvm` or console command string.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum UiCommandAction {
    /// No connection/session lifecycle change.
    #[default]
    None,
    /// Start or switch to the named BSP map (`map`, `spmap`, `devmap`, `spdevmap`).
    LoadMap(String),
    /// Leave the active map and return to `UIMENU_MAIN` (`disconnect`).
    Disconnect,
    /// Terminate the client process (`quit` / `exit`).
    Quit,
}

/// Host side effect returned when applying a [`UiCommandAction`] to [`ClientConnState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConnTransition {
    /// Connection state did not change.
    Unchanged,
    /// Client transitioned to [`ClientConnState::Active`] to load `map_name`.
    StartMap {
        /// Map name without leading path prefix (e.g. `"q3dm1"`).
        map_name: String,
    },
    /// Client transitioned to [`ClientConnState::Disconnected`]; open `UIMENU_MAIN` (`1`).
    DisconnectedToMainMenu,
    /// Client should exit cleanly.
    QuitClient,
}

/// Host response to pressing Escape (`K_ESCAPE`), matching `code/client/cl_keys.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EscMenuAction {
    /// Disconnected with no UI catcher: ignore ESC so the client stays in the main menu.
    IgnoreStayInMainMenu,
    /// Connecting to a remote server: cancel connection, print `Disconnected.`, and return to `UIMENU_MAIN`.
    CancelConnect,
    /// `KEYCATCH_UI` is active: forward `K_ESCAPE` to `ui.qvm`.
    PassEscapeToUi,
    /// Active in gameplay with no UI menu open: call `set_active_menu(UIMENU_INGAME)`.
    OpenInGameMenu,
    /// Console is open: close the console before touching menus.
    CloseConsole,
}

/// Result of reconciling `ui.qvm` visibility against [`ClientConnState`] per
/// `SCR_DrawScreenField` in `code/client/cl_scrn.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuReconcile {
    /// Current UI state is valid for the connection state.
    KeepCurrent,
    /// Client is [`ClientConnState::Disconnected`] and `ui.qvm` popped or lost
    /// fullscreen/catcher coverage; immediately re-open `UIMENU_MAIN` (`1`).
    ForceMainMenu,
}

impl ClientConnState {
    /// Returns the initial connection state for the chosen [`UiStartupMode`].
    pub(crate) const fn initial(ui_mode: UiStartupMode) -> Self {
        match ui_mode {
            UiStartupMode::Enabled => Self::Disconnected,
            UiStartupMode::Disabled => Self::Active,
        }
    }

    /// Returns whether the 3D world should render on this frame (`cl_scrn.c`).
    ///
    /// While [`Self::Disconnected`], the 3D world is never rendered even if
    /// `ui.qvm` temporarily pops the menu stack.
    pub(crate) const fn should_render_world(self, fullscreen: UiFullscreenState) -> bool {
        matches!(
            (self, fullscreen),
            (Self::Active, UiFullscreenState::NotFullscreen)
        )
    }

    /// Decides what pressing Escape should do given console and UI catcher state.
    pub(crate) const fn handle_escape(
        self,
        console: ConsoleVisibility,
        ui_catcher: UiCatcherState,
    ) -> EscMenuAction {
        decide_escape_action(self, console, ui_catcher)
    }

    /// Reconciles `ui.qvm` state after key events / refresh so a disconnected
    /// client can never drop out of `UIMENU_MAIN` into a map.
    pub(crate) const fn reconcile_menu(
        self,
        fullscreen: UiFullscreenState,
        ui_catcher: UiCatcherState,
    ) -> MenuReconcile {
        reconcile_disconnected_menu(self, fullscreen, ui_catcher)
    }

    /// Applies a parsed [`UiCommandAction`], updating `self` and returning the
    /// resulting [`ConnTransition`].
    pub(crate) fn apply_command(&mut self, action: UiCommandAction) -> ConnTransition {
        match action {
            UiCommandAction::None => ConnTransition::Unchanged,
            UiCommandAction::LoadMap(map_name) => {
                *self = Self::Active;
                ConnTransition::StartMap { map_name }
            }
            UiCommandAction::Disconnect => {
                *self = Self::Disconnected;
                ConnTransition::DisconnectedToMainMenu
            }
            UiCommandAction::Quit => ConnTransition::QuitClient,
        }
    }
}

/// Decides how Escape (`K_ESCAPE`) is routed per `CL_KeyDownEvent` in `code/client/cl_keys.c`.
pub(crate) const fn decide_escape_action(
    conn_state: ClientConnState,
    console: ConsoleVisibility,
    ui_catcher: UiCatcherState,
) -> EscMenuAction {
    match console {
        ConsoleVisibility::Open => EscMenuAction::CloseConsole,
        ConsoleVisibility::Closed => match ui_catcher {
            UiCatcherState::Active => EscMenuAction::PassEscapeToUi,
            UiCatcherState::Inactive => match conn_state {
                ClientConnState::Active => EscMenuAction::OpenInGameMenu,
                ClientConnState::Connecting => EscMenuAction::CancelConnect,
                ClientConnState::Disconnected => EscMenuAction::IgnoreStayInMainMenu,
            },
        },
    }
}

/// Reconciles `ui.qvm` visibility against [`ClientConnState`] per
/// `SCR_DrawScreenField` (`code/client/cl_scrn.c`).
///
/// When [`ClientConnState::Disconnected`], if `ui.qvm` pops the main menu
/// (`NotFullscreen` or `KEYCATCH_UI` cleared), returns
/// [`MenuReconcile::ForceMainMenu`] so pressing ESC in the main menu never
/// drops the player into a map.
pub(crate) const fn reconcile_disconnected_menu(
    conn_state: ClientConnState,
    fullscreen: UiFullscreenState,
    ui_catcher: UiCatcherState,
) -> MenuReconcile {
    match conn_state {
        ClientConnState::Disconnected => match (fullscreen, ui_catcher) {
            (UiFullscreenState::Fullscreen, UiCatcherState::Active) => MenuReconcile::KeepCurrent,
            _ => MenuReconcile::ForceMainMenu,
        },
        ClientConnState::Connecting | ClientConnState::Active => MenuReconcile::KeepCurrent,
    }
}

/// Splits a semicolon- or newline-delimited Quake III command batch into
/// individual statements while respecting double-quoted strings.
fn split_command_statements(input: &str) -> Vec<&str> {
    let mut statements = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    for (idx, ch) in input.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ';' | '\n' | '\r' if !in_quotes => {
                if let Some(piece) = input.get(start..idx) {
                    let trimmed = piece.trim();
                    if !trimmed.is_empty() {
                        statements.push(trimmed);
                    }
                }
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    if let Some(tail) = input.get(start..) {
        let trimmed = tail.trim();
        if !trimmed.is_empty() {
            statements.push(trimmed);
        }
    }
    statements
}

/// Tokenizes a single Quake III command statement, stripping an optional
/// leading `/` or `\` console prefix, `//` comments, and outer quotes.
fn tokenize_statement(statement: &str) -> Vec<&str> {
    let trimmed = statement.trim();
    let stripped = trimmed
        .strip_prefix('/')
        .or_else(|| trimmed.strip_prefix('\\'))
        .unwrap_or(trimmed)
        .trim();

    let mut tokens = Vec::new();
    let bytes = stripped.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
            idx += 1;
        }
        if idx >= bytes.len() {
            break;
        }
        if bytes.get(idx) == Some(&b'/') && bytes.get(idx + 1) == Some(&b'/') {
            break;
        }
        if bytes.get(idx) == Some(&b'"') {
            idx += 1;
            let start = idx;
            while bytes.get(idx).is_some_and(|&byte| byte != b'"') {
                idx += 1;
            }
            if let Some(token) = stripped.get(start..idx) {
                tokens.push(token);
            }
            if bytes.get(idx) == Some(&b'"') {
                idx += 1;
            }
        } else {
            let start = idx;
            while bytes
                .get(idx)
                .is_some_and(|byte| !byte.is_ascii_whitespace())
            {
                idx += 1;
            }
            if let Some(token) = stripped.get(start..idx) {
                tokens.push(token);
            }
        }
    }
    tokens
}

/// Parses a `ui.qvm` or console command string (including semicolon- or
/// newline-separated batches such as `"wait; spmap q3dm1\n"` or
/// `"wait ; wait ; map q3dm17\n"`) into a [`UiCommandAction`].
pub(crate) fn parse_ui_or_console_command(cmd: &str) -> UiCommandAction {
    let mut action = UiCommandAction::None;
    for statement in split_command_statements(cmd) {
        let tokens = tokenize_statement(statement);
        let Some(&verb) = tokens.first() else {
            continue;
        };
        if verb.eq_ignore_ascii_case("quit") || verb.eq_ignore_ascii_case("exit") {
            return UiCommandAction::Quit;
        }
        if verb.eq_ignore_ascii_case("disconnect") {
            action = UiCommandAction::Disconnect;
            continue;
        }
        let is_map_verb = verb.eq_ignore_ascii_case("map")
            || verb.eq_ignore_ascii_case("spmap")
            || verb.eq_ignore_ascii_case("devmap")
            || verb.eq_ignore_ascii_case("spdevmap");
        if is_map_verb && let Some(&map_name) = tokens.get(1) {
            let cleaned = map_name.trim();
            if !cleaned.is_empty() {
                action = UiCommandAction::LoadMap(cleaned.to_owned());
            }
        }
    }
    action
}

/// High-level pickup category corresponding to `itemType_t` (`IT_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemCategory {
    /// Weapon pickup (`IT_WEAPON`).
    Weapon,
    /// Ammunition pickup (`IT_AMMO`).
    Ammo,
    /// Armor pickup (`IT_ARMOR`).
    Armor,
    /// Health pickup (`IT_HEALTH`).
    Health,
    /// Timed powerup (`IT_POWERUP`).
    Powerup,
    /// Holdable item (`IT_HOLDABLE`).
    Holdable,
    /// Team objective item (`IT_TEAM`).
    Team,
    /// Uncategorized item type.
    Other,
}

impl ItemCategory {
    /// Converts a `GItem::gi_type` (`IT_*`) constant into an [`ItemCategory`].
    pub(crate) const fn from_gi_type(gi_type: i32) -> Self {
        match gi_type {
            IT_WEAPON => Self::Weapon,
            IT_AMMO => Self::Ammo,
            IT_ARMOR => Self::Armor,
            IT_HEALTH => Self::Health,
            IT_POWERUP => Self::Powerup,
            IT_HOLDABLE => Self::Holdable,
            IT_TEAM => Self::Team,
            _ => Self::Other,
        }
    }
}

/// Details of an item picked up during [`WorldTriggerSim::step_player_triggers`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PickedUpItem {
    /// Index of the item in [`WorldTriggerSim::items`].
    pub world_item_index: usize,
    /// Index into `bg_misc::bg_itemlist()`.
    pub item_index: usize,
    /// Entity classname (e.g. `"item_health"`, `"weapon_rocketlauncher"`).
    pub classname: &'static str,
    /// Human-readable HUD pickup name (e.g. `"25 Health"`, `"Rocket Launcher"`).
    pub pickup_name: &'static str,
    /// HUD icon shader path from `bg_itemlist`.
    pub icon: &'static str,
    /// High-level item category (`Weapon`, `Ammo`, `Armor`, `Health`, ...).
    pub category: ItemCategory,
    /// Weapon/powerup/holdable tag (`GItem::gi_tag`).
    pub tag: i32,
    /// Pickup sound asset path from `bg_itemlist`.
    pub pickup_sound: &'static str,
    /// Scheduled respawn delay in seconds (`<= 0` when not respawning).
    pub respawn_seconds: i32,
}

/// Events produced by a single [`WorldTriggerSim::step_player_triggers`] step.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TriggerStepEvents {
    /// Ballistic launch velocity when first entering a jump pad (debounced
    /// while remaining inside the same jump pad).
    pub jumppad_triggered: Option<[f32; 3]>,
    /// Destination yaw in degrees when teleported by a `trigger_teleport`.
    pub teleported: Option<f32>,
    /// Total damage dealt by `trigger_hurt` volumes during this step.
    pub hurt_damage: i32,
    /// Shock sound path emitted by a non-silent `trigger_hurt`, if triggered.
    pub hurt_sound: Option<&'static str>,
    /// Items picked up by the player during this step.
    pub picked_up: Vec<PickedUpItem>,
    /// Indices into [`WorldTriggerSim::items`] that became active via respawn.
    pub respawned_items: Vec<usize>,
    /// Global respawn announcement sound paths (e.g. Quad Damage respawn).
    pub respawn_sounds: Vec<&'static str>,
}

/// Resolved `trigger_push` jump pad volume and ballistic launch velocity.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct JumpPadTrigger {
    entity_index: usize,
    absmin: [f32; 3],
    absmax: [f32; 3],
    velocity: [f32; 3],
    target: String,
}

#[cfg(test)]
impl JumpPadTrigger {
    /// World-space AABB minimum of the jump pad brush trigger.
    pub(crate) const fn absmin(&self) -> [f32; 3] {
        self.absmin
    }

    /// World-space AABB maximum of the jump pad brush trigger.
    pub(crate) const fn absmax(&self) -> [f32; 3] {
        self.absmax
    }

    /// World-space midpoint of the jump pad brush AABB.
    pub(crate) fn midpoint(&self) -> [f32; 3] {
        [
            f32::midpoint(self.absmin[0], self.absmax[0]),
            f32::midpoint(self.absmin[1], self.absmax[1]),
            f32::midpoint(self.absmin[2], self.absmax[2]),
        ]
    }

    /// Ballistic launch velocity computed by `g_trigger::aim_at_target`.
    pub(crate) const fn velocity(&self) -> [f32; 3] {
        self.velocity
    }

    /// Target name (`target_position`) aimed at by this jump pad.
    pub(crate) fn target(&self) -> &str {
        &self.target
    }
}

/// Resolved `trigger_teleport` brush volume and destination target name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TeleporterTrigger {
    entity_index: usize,
    absmin: [f32; 3],
    absmax: [f32; 3],
    target: String,
    dest_origin: Option<[f32; 3]>,
    dest_yaw: Option<f32>,
}

#[cfg(test)]
impl TeleporterTrigger {
    /// World-space AABB minimum of the teleporter brush trigger.
    pub(crate) const fn absmin(&self) -> [f32; 3] {
        self.absmin
    }

    /// World-space AABB maximum of the teleporter brush trigger.
    pub(crate) const fn absmax(&self) -> [f32; 3] {
        self.absmax
    }

    /// World-space midpoint of the teleporter brush AABB.
    pub(crate) fn midpoint(&self) -> [f32; 3] {
        [
            f32::midpoint(self.absmin[0], self.absmax[0]),
            f32::midpoint(self.absmin[1], self.absmax[1]),
            f32::midpoint(self.absmin[2], self.absmax[2]),
        ]
    }

    /// Target name (`misc_teleporter_dest`) linked to this teleporter.
    pub(crate) fn target(&self) -> &str {
        &self.target
    }

    /// Resolved primary destination origin, if found in the entity lump.
    pub(crate) const fn dest_origin(&self) -> Option<[f32; 3]> {
        self.dest_origin
    }

    /// Resolved primary destination yaw in degrees, if found in the entity lump.
    pub(crate) const fn dest_yaw(&self) -> Option<f32> {
        self.dest_yaw
    }
}

/// Resolved `trigger_hurt` brush volume and cooldown/active state.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HurtTrigger {
    entity_index: usize,
    absmin: [f32; 3],
    absmax: [f32; 3],
    damage: i32,
    spawnflags: i32,
    state: TriggerHurtState,
}

#[cfg(test)]
impl HurtTrigger {
    /// World-space AABB minimum of the hurt brush trigger.
    pub(crate) const fn absmin(&self) -> [f32; 3] {
        self.absmin
    }

    /// World-space AABB maximum of the hurt brush trigger.
    pub(crate) const fn absmax(&self) -> [f32; 3] {
        self.absmax
    }

    /// World-space midpoint of the hurt brush AABB.
    pub(crate) fn midpoint(&self) -> [f32; 3] {
        [
            f32::midpoint(self.absmin[0], self.absmax[0]),
            f32::midpoint(self.absmin[1], self.absmax[1]),
            f32::midpoint(self.absmin[2], self.absmax[2]),
        ]
    }

    /// Damage per trigger tick.
    pub(crate) const fn damage(&self) -> i32 {
        self.damage
    }

    /// Raw entity spawnflags (`START_OFF`, `SILENT`, `NO_PROTECTION`, `SLOW`).
    pub(crate) const fn spawnflags(&self) -> i32 {
        self.spawnflags
    }
}

/// Spawned map pickup item tracked by [`WorldTriggerSim`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WorldItem {
    entity: GEntity,
    item_index: usize,
    respawn_at_ms: Option<i32>,
}

impl WorldItem {
    /// Resting world-space origin (floor-planted or suspended).
    pub(crate) const fn origin(&self) -> [f32; 3] {
        self.entity.origin
    }

    /// Spawn yaw angle in degrees for model orientation.
    pub(crate) const fn yaw(&self) -> f32 {
        self.entity.angles[1]
    }

    /// Index into `bg_misc::bg_itemlist()`.
    #[cfg(test)]
    pub(crate) const fn item_index(&self) -> usize {
        self.item_index
    }

    /// Static `GItem` metadata from `bg_misc::bg_itemlist()`.
    pub(crate) fn item(&self) -> &'static GItem {
        let list = bg_itemlist();
        list.get(self.item_index).unwrap_or(&list[0])
    }

    /// Entity classname (e.g. `"item_health"`, `"weapon_shotgun"`).
    pub(crate) fn classname(&self) -> &'static str {
        self.item().classname.as_str()
    }

    /// Human-readable HUD pickup name (e.g. `"25 Health"`, `"Shotgun"`).
    #[cfg(test)]
    pub(crate) fn pickup_name(&self) -> &'static str {
        self.item().pickup_name.as_str()
    }

    /// Primary world MD3 model path from `bg_itemlist`.
    pub(crate) fn world_model(&self) -> Option<&'static str> {
        self.item().world_model.first().map(String::as_str)
    }

    /// All world MD3 model paths from `bg_itemlist` (e.g. cross + sphere).
    #[cfg(test)]
    pub(crate) fn world_models(&self) -> &'static [String] {
        self.item().world_model.as_slice()
    }

    /// HUD icon shader path from `bg_itemlist`.
    pub(crate) fn icon(&self) -> &'static str {
        self.item().icon.as_str()
    }

    /// Pickup sound path from `bg_itemlist`.
    #[cfg(test)]
    pub(crate) fn pickup_sound(&self) -> &'static str {
        self.item().pickup_sound.as_str()
    }

    /// High-level item category (`Weapon`, `Ammo`, `Armor`, `Health`, ...).
    pub(crate) fn category(&self) -> ItemCategory {
        ItemCategory::from_gi_type(self.item().gi_type)
    }

    /// Quake III item bounding radius (`ITEM_RADIUS = 15.0`).
    #[cfg(test)]
    pub(crate) const fn pickup_radius(&self) -> f32 {
        self.entity.maxs[0]
    }

    /// Returns whether the item is currently visible and touchable (not respawning).
    pub(crate) const fn is_active(&self) -> bool {
        self.entity.inuse && (self.entity.s.e_flags & EF_NODRAW) == 0
    }

    /// Scheduled respawn timestamp in milliseconds, if currently respawning.
    #[cfg(test)]
    pub(crate) const fn respawn_at_ms(&self) -> Option<i32> {
        self.respawn_at_ms
    }
}

/// `target_speaker` spawnflag: prestarted continuous looping sound (`SP_target_speaker`).
pub(crate) const SPEAKER_LOOPED_ON: i32 = 1;
/// `target_speaker` spawnflag: looping sound starting off until triggered (`SP_target_speaker`).
pub(crate) const SPEAKER_LOOPED_OFF: i32 = 2;
/// `target_speaker` spawnflag: global/broadcast sound audible across the whole map (`SP_target_speaker`).
pub(crate) const SPEAKER_GLOBAL: i32 = 4;
/// `target_speaker` spawnflag: plays only on the activating entity (`SP_target_speaker`).
pub(crate) const SPEAKER_ACTIVATOR: i32 = 8;

/// Parsed BSP `target_speaker` ambient sound entity (`SP_target_speaker` in `code/game/g_target.c`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MapSpeaker {
    /// World-space speaker origin (`origin` key).
    pub(crate) origin: [f32; 3],
    /// Normalized `.wav` asset path (`noise` key, `/` separators, `.wav` suffix ensured).
    pub(crate) noise: String,
    /// Raw `spawnflags` bitmask (`LOOPED_ON = 1`, `LOOPED_OFF = 2`, `GLOBAL = 4`, `ACTIVATOR = 8`).
    pub(crate) spawnflags: i32,
    /// Base interval in seconds for periodic non-looping speakers (`wait` key).
    pub(crate) wait: f32,
    /// Random jitter (+/- seconds) applied to `wait` (`random` key).
    pub(crate) random: f32,
}

impl MapSpeaker {
    /// Returns `true` if this speaker starts continuously looping on map load (`spawnflags & 1`).
    pub(crate) const fn is_looped_on(&self) -> bool {
        (self.spawnflags & SPEAKER_LOOPED_ON) != 0
    }

    /// Returns `true` if this speaker starts off until triggered (`spawnflags & 2`).
    pub(crate) const fn is_looped_off(&self) -> bool {
        (self.spawnflags & SPEAKER_LOOPED_OFF) != 0
    }

    /// Returns `true` if this speaker broadcasts globally (`spawnflags & 4`).
    pub(crate) const fn is_global(&self) -> bool {
        (self.spawnflags & SPEAKER_GLOBAL) != 0
    }

    /// Returns `true` if this speaker only plays when triggered by an activator (`spawnflags & 8`).
    pub(crate) const fn is_activator(&self) -> bool {
        (self.spawnflags & SPEAKER_ACTIVATOR) != 0
    }

    /// Returns `true` if this non-looping speaker automatically triggers every `wait ± random` seconds.
    pub(crate) fn is_periodic(&self) -> bool {
        !self.is_looped_on()
            && !self.is_looped_off()
            && !self.is_activator()
            && self.wait.is_finite()
            && self.wait > 0.0
    }
}

fn parse_target_speaker_vars(vars: &SpawnVars) -> Option<MapSpeaker> {
    let (raw_noise, has_noise) = spawn_string(vars, "noise", "NOSOUND");
    let trimmed = raw_noise.trim();
    if !has_noise
        || trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("NOSOUND")
        || trimmed.starts_with('*')
    {
        return None;
    }

    let normalized = trimmed.replace('\\', "/");
    let stripped = normalized.trim_start_matches('/');
    if stripped.is_empty() {
        return None;
    }
    let noise = if stripped.to_ascii_lowercase().contains(".wav") {
        stripped.to_owned()
    } else {
        format!("{stripped}.wav")
    };

    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let (spawnflags, _) = spawn_int(vars, "spawnflags", "0");
    let (wait, _) = spawn_float(vars, "wait", "0");
    let (random, _) = spawn_float(vars, "random", "0");

    Some(MapSpeaker {
        origin,
        noise,
        spawnflags,
        wait: if wait.is_finite() && wait > 0.0 {
            wait
        } else {
            0.0
        },
        random: if random.is_finite() && random > 0.0 {
            random
        } else {
            0.0
        },
    })
}

/// Parse all playable `target_speaker` entities from a BSP entity lump
/// (`SP_target_speaker` in `code/game/g_target.c`).
#[cfg(test)]
pub(crate) fn parse_target_speakers(entity_string: &str) -> Vec<MapSpeaker> {
    parse_entity_lump(entity_string)
        .iter()
        .filter(|vars| {
            let (classname, present) = spawn_string(vars, "classname", "");
            present && classname.eq_ignore_ascii_case("target_speaker")
        })
        .filter_map(parse_target_speaker_vars)
        .collect()
}

/// Client-side simulation of map brush triggers (`trigger_push`,
/// `trigger_teleport`, `trigger_hurt`), pickup items with authentic
/// `ioq3_game` physics and respawn timers, and `target_speaker` ambient emitters.
#[derive(Clone, Debug)]
pub(crate) struct WorldTriggerSim {
    world_entities: Vec<GEntity>,
    jump_pads: Vec<JumpPadTrigger>,
    teleporters: Vec<TeleporterTrigger>,
    hurt_triggers: Vec<HurtTrigger>,
    items: Vec<WorldItem>,
    speakers: Vec<MapSpeaker>,
    item_rules: ItemRules,
    prng_seed: i32,
}

fn aabb_overlaps(a_min: [f32; 3], a_max: [f32; 3], b_min: [f32; 3], b_max: [f32; 3]) -> bool {
    a_min[0] <= b_max[0]
        && a_max[0] >= b_min[0]
        && a_min[1] <= b_max[1]
        && a_max[1] >= b_min[1]
        && a_min[2] <= b_max[2]
        && a_max[2] >= b_min[2]
}

fn player_bounds(ps: &PlayerState) -> ([f32; 3], [f32; 3]) {
    let max_z = if ps.pm_flags & PMF_DUCKED != 0 {
        CROUCH_HEIGHT
    } else {
        DEFAULT_HEIGHT
    };
    (
        [-PLAYER_WIDTH, -PLAYER_WIDTH, MINS_Z],
        [PLAYER_WIDTH, PLAYER_WIDTH, max_z],
    )
}

fn has_valid_brush_model(ent: &GEntity, clip: &ClipMap) -> bool {
    parse_brush_model_index(&ent.model).is_some_and(|idx| idx < clip.models.len())
}

fn find_item_index(classname: &str) -> Option<usize> {
    bg_itemlist()
        .iter()
        .enumerate()
        .take(BG_NUM_ITEMS)
        .skip(1)
        .find(|(_, item)| item.classname.eq_ignore_ascii_case(classname))
        .map(|(idx, _)| idx)
}

fn parse_angles(vars: &SpawnVars) -> [f32; 3] {
    let (angles, has_angles) = spawn_vector(vars, "angles", "0 0 0");
    if has_angles {
        return angles;
    }
    let (yaw, has_angle) = spawn_float(vars, "angle", "0");
    if has_angle { [0.0, yaw, 0.0] } else { [0.0; 3] }
}

fn spawn_item_entity(vars: &SpawnVars, item_index: usize, entity_num: i32) -> GEntity {
    let item = &bg_itemlist()[item_index];
    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let angles = parse_angles(vars);
    let (spawnflags, _) = spawn_int(vars, "spawnflags", "0");
    let (wait, _) = spawn_float(vars, "wait", "0");
    let (random, _) = spawn_float(vars, "random", "0");
    let (count, _) = spawn_int(vars, "count", "0");
    let (team, _) = spawn_string(vars, "team", "");
    let (target, _) = spawn_string(vars, "target", "");
    let (targetname, _) = spawn_string(vars, "targetname", "");
    let speed = if item.gi_type == IT_POWERUP {
        let (noglobalsound, _) = spawn_float(vars, "noglobalsound", "0");
        noglobalsound
    } else {
        0.0
    };

    let mut ent = GEntity {
        inuse: true,
        classname: item.classname.clone(),
        spawnflags,
        origin,
        current_origin: origin,
        angles,
        current_angles: angles,
        target: target.to_owned(),
        targetname: targetname.to_owned(),
        team: team.to_owned(),
        speed,
        wait,
        random,
        count,
        item_index: Some(item_index),
        physics_bounce: ITEM_PHYSICS_BOUNCE,
        ..GEntity::default()
    };
    ent.s.number = entity_num;
    ent.s.e_type = ET_ITEM;
    ent.s.modelindex = i32::try_from(item_index).unwrap_or(0);
    ent.s.angles = angles;
    ent.s.apos.tr_base = angles;
    set_origin(&mut ent, origin);
    ent
}

fn spawn_world_item(
    vars: &SpawnVars,
    item_index: usize,
    entity_num: i32,
    floor_clip: Option<&ClipMap>,
    prng_seed: &mut i32,
) -> Option<WorldItem> {
    let mut ent = spawn_item_entity(vars, item_index, entity_num);
    match finish_spawning_item(&mut ent, floor_clip, 0, prng_seed) {
        FinishSpawnOutcome::Active { .. } | FinishSpawnOutcome::HiddenUntilTriggered => {
            Some(WorldItem {
                entity: ent,
                item_index,
                respawn_at_ms: None,
            })
        }
        FinishSpawnOutcome::DelayedPowerup { spawn_time } => Some(WorldItem {
            entity: ent,
            item_index,
            respawn_at_ms: Some(spawn_time),
        }),
        FinishSpawnOutcome::InvalidItem | FinishSpawnOutcome::StartSolidFreed => None,
    }
}

fn spawn_target_entity(vars: &SpawnVars, classname: &str, entity_num: i32) -> GEntity {
    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let angles = parse_angles(vars);
    let (targetname, _) = spawn_string(vars, "targetname", "");
    let (spawnflags, _) = spawn_int(vars, "spawnflags", "0");

    let mut ent = GEntity {
        inuse: true,
        classname: classname.to_owned(),
        spawnflags,
        origin,
        current_origin: origin,
        angles,
        current_angles: angles,
        targetname: targetname.to_owned(),
        ..GEntity::default()
    };
    ent.s.number = entity_num;
    ent.s.angles = angles;
    ent.s.apos.tr_base = angles;
    set_origin(&mut ent, origin);
    ent
}

fn resolve_jump_pads(
    world_entities: &mut [GEntity],
    pending_push: &[usize],
    prng_seed: &mut i32,
) -> Vec<JumpPadTrigger> {
    let mut jump_pads = Vec::with_capacity(pending_push.len());
    for &entity_index in pending_push {
        if let Some(velocity) =
            aim_at_target(world_entities, entity_index, DEFAULT_GRAVITY, prng_seed)
            && let Some(ent) = world_entities.get(entity_index)
        {
            let (absmin, absmax) = entity_abs_bounds(ent);
            jump_pads.push(JumpPadTrigger {
                entity_index,
                absmin,
                absmax,
                velocity,
                target: ent.target.clone(),
            });
        }
    }
    jump_pads
}

fn resolve_teleporters(
    world_entities: &[GEntity],
    pending_teleport: &[usize],
) -> Vec<TeleporterTrigger> {
    let mut teleporters = Vec::with_capacity(pending_teleport.len());
    for &entity_index in pending_teleport {
        if let Some(ent) = world_entities.get(entity_index) {
            let (absmin, absmax) = entity_abs_bounds(ent);
            let target = ent.target.clone();
            let dest = world_entities
                .iter()
                .find(|candidate| {
                    candidate.inuse
                        && !target.is_empty()
                        && candidate.targetname.eq_ignore_ascii_case(&target)
                })
                .map(|candidate| (candidate.s.origin, candidate.s.angles[1]));
            teleporters.push(TeleporterTrigger {
                entity_index,
                absmin,
                absmax,
                target,
                dest_origin: dest.map(|(origin, _)| origin),
                dest_yaw: dest.map(|(_, yaw)| yaw),
            });
        }
    }
    teleporters
}

impl WorldTriggerSim {
    /// Builds a [`WorldTriggerSim`] from a BSP entity lump and loaded [`ClipMap`]
    /// using the default Free-For-All (`GT_FFA`) gametype filter.
    #[cfg(test)]
    pub(crate) fn from_map(entity_string: &str, clip: &ClipMap) -> Self {
        Self::from_map_for_gametype(entity_string, clip, ioq3_game::bg_public::GT_FFA)
    }

    /// Builds a [`WorldTriggerSim`] from a BSP entity lump and loaded [`ClipMap`],
    /// filtering entities with authentic Quake III Arena gametype spawn rules
    /// (`should_spawn_entity_for_gametype`).
    ///
    /// Resolves:
    /// - Every `trigger_push` jump pad (`model = "*N"` AABB + `aim_at_target` ballistic velocity),
    /// - Every `trigger_teleport` (`model = "*N"` AABB + `misc_teleporter_dest` origin & yaw),
    /// - Every `trigger_hurt` (`model = "*N"` AABB + damage & spawnflags),
    /// - Every `bg_misc::bg_itemlist` pickup item (floor-planted or suspended via `finish_spawning_item`).
    pub(crate) fn from_map_for_gametype(
        entity_string: &str,
        clip: &ClipMap,
        gametype: i32,
    ) -> Self {
        let parsed = parse_entity_lump(entity_string);
        let mut world_entities: Vec<GEntity> = Vec::new();
        let mut pending_push: Vec<usize> = Vec::new();
        let mut pending_teleport: Vec<usize> = Vec::new();
        let mut hurt_triggers: Vec<HurtTrigger> = Vec::new();
        let mut items: Vec<WorldItem> = Vec::new();
        let mut speakers: Vec<MapSpeaker> = Vec::new();
        let mut prng_seed = DEFAULT_PRNG_SEED;
        let mut next_entity_num = MAX_CLIENTS;

        // Only trace item drops against `clip` when world collision geometry is loaded;
        // empty synthetic `ClipMap`s keep items at their spawn origin.
        let floor_clip = if clip.brushes.is_empty() || clip.nodes.is_empty() {
            None
        } else {
            Some(clip)
        };

        for vars in &parsed {
            if !should_spawn_entity_for_gametype(vars, gametype) {
                continue;
            }
            let (classname, present) = spawn_string(vars, "classname", "");
            if !present || classname.is_empty() {
                continue;
            }

            if let Some(mut trigger) = spawn_trigger_entity(vars, Some(clip), 0) {
                trigger.s.number = next_entity_num;
                next_entity_num = next_entity_num.saturating_add(1);

                match classname {
                    "trigger_push" if has_valid_brush_model(&trigger, clip) => {
                        pending_push.push(world_entities.len());
                        world_entities.push(trigger);
                    }
                    "trigger_teleport" if has_valid_brush_model(&trigger, clip) => {
                        pending_teleport.push(world_entities.len());
                        world_entities.push(trigger);
                    }
                    "trigger_hurt" if has_valid_brush_model(&trigger, clip) => {
                        let (absmin, absmax) = entity_abs_bounds(&trigger);
                        let state = TriggerHurtState::from_entity(&trigger);
                        let damage = trigger.damage;
                        let spawnflags = trigger.spawnflags;
                        let entity_index = world_entities.len();
                        world_entities.push(trigger);
                        hurt_triggers.push(HurtTrigger {
                            entity_index,
                            absmin,
                            absmax,
                            damage,
                            spawnflags,
                            state,
                        });
                    }
                    _ => {}
                }
                continue;
            }

            if let Some(item_index) = find_item_index(classname) {
                let entity_num = next_entity_num;
                next_entity_num = next_entity_num.saturating_add(1);
                if let Some(item) =
                    spawn_world_item(vars, item_index, entity_num, floor_clip, &mut prng_seed)
                {
                    items.push(item);
                }
                continue;
            }

            if classname.eq_ignore_ascii_case("target_speaker") {
                if let Some(speaker) = parse_target_speaker_vars(vars) {
                    speakers.push(speaker);
                }
                continue;
            }

            // Retain target entities (`target_position`, `misc_teleporter_dest`,
            // `info_notnull`, or any named origin) so `aim_at_target` and
            // `trigger_teleport_touch` resolve targets via `pick_target`.
            let (targetname, has_targetname) = spawn_string(vars, "targetname", "");
            if has_targetname && !targetname.is_empty() {
                let entity_num = next_entity_num;
                next_entity_num = next_entity_num.saturating_add(1);
                world_entities.push(spawn_target_entity(vars, classname, entity_num));
            }
        }

        let jump_pads = resolve_jump_pads(&mut world_entities, &pending_push, &mut prng_seed);
        let teleporters = resolve_teleporters(&world_entities, &pending_teleport);

        Self {
            world_entities,
            jump_pads,
            teleporters,
            hurt_triggers,
            items,
            speakers,
            item_rules: ItemRules {
                gametype,
                ..ItemRules::default()
            },
            prng_seed,
        }
    }

    /// Returns the active [`ItemRules`] governing weapon/item respawn timings.
    #[cfg(test)]
    pub(crate) const fn item_rules(&self) -> &ItemRules {
        &self.item_rules
    }

    /// Replaces the [`ItemRules`] used for pickup and respawn timing.
    #[cfg(test)]
    pub(crate) fn set_item_rules(&mut self, rules: ItemRules) {
        self.item_rules = rules;
    }

    /// Updates the active `g_gametype` used for weapon/item pickup rules (e.g. `GT_TEAM`).
    pub(crate) const fn set_gametype(&mut self, gametype: i32) {
        self.item_rules.gametype = gametype;
    }

    /// Returns all resolved `trigger_push` jump pads on the map.
    pub(crate) fn jump_pads(&self) -> &[JumpPadTrigger] {
        &self.jump_pads
    }

    /// Returns all resolved `trigger_teleport` volumes on the map.
    pub(crate) fn teleporters(&self) -> &[TeleporterTrigger] {
        &self.teleporters
    }

    /// Returns all resolved `trigger_hurt` volumes on the map.
    #[cfg(test)]
    pub(crate) fn hurt_triggers(&self) -> &[HurtTrigger] {
        &self.hurt_triggers
    }

    /// Returns all map pickup items (both active and currently respawning) in
    /// stable index order.
    pub(crate) fn items(&self) -> &[WorldItem] {
        &self.items
    }

    /// Returns all parsed BSP `target_speaker` ambient sound emitters on the map.
    pub(crate) fn speakers(&self) -> &[MapSpeaker] {
        &self.speakers
    }

    /// Iterates over `(world_item_index, &WorldItem)` for all currently active
    /// (non-respawning) items so the renderer draws MD3s only for available items.
    pub(crate) fn active_items(&self) -> impl Iterator<Item = (usize, &WorldItem)> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.is_active())
    }

    /// Returns the number of currently active (visible/touchable) pickup items.
    #[cfg(test)]
    pub(crate) fn active_item_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_active()).count()
    }

    /// Advances item respawn timers and tests player overlap against all jump
    /// pads, teleporters, hurt triggers, and active pickup items at `now_ms`.
    pub(crate) fn step_player_triggers(
        &mut self,
        ps: &mut PlayerState,
        now_ms: i32,
    ) -> TriggerStepEvents {
        let mut events = TriggerStepEvents::default();
        self.advance_item_respawns(now_ms, &mut events);
        expire_player_powerups(ps, now_ms);

        // Dead and noclip players do not activate world triggers (`g_active.c`).
        if ps.pm_type == PM_DEAD || ps.pm_type == PM_NOCLIP {
            return events;
        }

        // Ensure `STAT_MAX_HEALTH` has the Quake 3 default (100) so health/armor
        // pickup eligibility checks never reject valid pickups on default state.
        if ps.stats[STAT_MAX_HEALTH] <= 0 {
            ps.stats[STAT_MAX_HEALTH] = DEFAULT_MAX_HEALTH;
        }

        let (mins, maxs) = player_bounds(ps);
        let mut player_min = vector_add(&ps.origin, &mins);
        let mut player_max = vector_add(&ps.origin, &maxs);

        self.step_jump_pads(ps, player_min, player_max, &mut events);
        if self.step_teleporters(ps, player_min, player_max, &mut events) {
            player_min = vector_add(&ps.origin, &mins);
            player_max = vector_add(&ps.origin, &maxs);
        }
        self.step_hurt_triggers(ps, player_min, player_max, now_ms, &mut events);
        self.step_item_pickups(ps, now_ms, &mut events);

        events
    }

    fn advance_item_respawns(&mut self, now_ms: i32, events: &mut TriggerStepEvents) {
        for (idx, item) in self.items.iter_mut().enumerate() {
            if let Some(respawn_at) = item.respawn_at_ms
                && now_ms >= respawn_at
            {
                let outcome = respawn_item(&mut item.entity);
                item.respawn_at_ms = None;
                events.respawned_items.push(idx);
                if let Some(announcement) = outcome.announcement {
                    events.respawn_sounds.push(announcement.sound);
                }
            }
        }
    }

    fn step_jump_pads(
        &self,
        ps: &mut PlayerState,
        player_min: [f32; 3],
        player_max: [f32; 3],
        events: &mut TriggerStepEvents,
    ) {
        let mut touched_jumppad = false;
        for pad in &self.jump_pads {
            let Some(ent) = self.world_entities.get(pad.entity_index) else {
                continue;
            };
            if !ent.inuse {
                continue;
            }
            if aabb_overlaps(player_min, player_max, pad.absmin, pad.absmax) {
                touched_jumppad = true;
                if let TriggerPushOutcome::Pushed {
                    velocity,
                    event_status: JumpPadEventStatus::Emitted,
                } = trigger_push_touch(ent, ps)
                {
                    events.jumppad_triggered = Some(velocity);
                }
                break;
            }
        }
        if !touched_jumppad {
            ps.jumppad_ent = 0;
            ps.jumppad_frame = 0;
        }
    }

    fn step_teleporters(
        &mut self,
        ps: &mut PlayerState,
        player_min: [f32; 3],
        player_max: [f32; 3],
        events: &mut TriggerStepEvents,
    ) -> bool {
        let session_team = ps.persistant.get(PERS_TEAM).copied().unwrap_or(TEAM_FREE);
        for teleporter in &self.teleporters {
            let Some(ent) = self.world_entities.get(teleporter.entity_index) else {
                continue;
            };
            if !ent.inuse {
                continue;
            }
            if aabb_overlaps(player_min, player_max, teleporter.absmin, teleporter.absmax)
                && let Some(outcome) = trigger_teleport_touch(
                    ent,
                    &self.world_entities,
                    ps,
                    [0, 0, 0],
                    session_team,
                    &mut self.prng_seed,
                )
            {
                events.teleported = Some(outcome.viewangles[1]);
                return true;
            }
        }
        false
    }

    fn step_hurt_triggers(
        &mut self,
        ps: &mut PlayerState,
        player_min: [f32; 3],
        player_max: [f32; 3],
        now_ms: i32,
        events: &mut TriggerStepEvents,
    ) {
        let mut player_target = GEntity {
            inuse: true,
            takedamage: ps.stats[STAT_HEALTH] > 0 && ps.pm_type == PM_NORMAL,
            ..GEntity::default()
        };
        for hurt in &mut self.hurt_triggers {
            let Some(ent) = self.world_entities.get(hurt.entity_index) else {
                continue;
            };
            if !ent.inuse {
                continue;
            }
            if aabb_overlaps(player_min, player_max, hurt.absmin, hurt.absmax)
                && let Some(outcome) =
                    trigger_hurt_touch(ent, &mut hurt.state, &player_target, now_ms)
            {
                let effective_damage = if (outcome.dflags & DAMAGE_NO_PROTECTION) == 0
                    && has_active_powerup(ps, PW_BATTLESUIT, now_ms)
                {
                    (outcome.damage / 2).max(1)
                } else {
                    outcome.damage
                };
                let health = ps.stats[STAT_HEALTH];
                let armor = ps.stats[STAT_ARMOR];
                let dmg = compute_damage(
                    health,
                    armor,
                    effective_damage,
                    0,
                    [0.0; 3],
                    outcome.dflags,
                    DEFAULT_PLAYER_MASS,
                );
                ps.stats[STAT_HEALTH] = health.saturating_add(dmg.health_delta);
                ps.stats[STAT_ARMOR] = armor.saturating_add(dmg.armor_delta);
                if dmg.health_delta < 0 || dmg.armor_delta < 0 {
                    ps.damage_event = ps.damage_event.wrapping_add(1);
                    ps.damage_count = effective_damage.clamp(0, 255);
                }
                events.hurt_damage = events.hurt_damage.saturating_add(effective_damage);
                if let Some(sound) = outcome.sound {
                    events.hurt_sound = Some(sound);
                }
                player_target.takedamage = ps.stats[STAT_HEALTH] > 0;
            }
        }
    }

    fn step_item_pickups(
        &mut self,
        ps: &mut PlayerState,
        now_ms: i32,
        events: &mut TriggerStepEvents,
    ) {
        let item_table = bg_itemlist();
        for (idx, item) in self.items.iter_mut().enumerate() {
            if !item.is_active() || !bg_player_touches_item(ps, &item.entity.s, now_ms) {
                continue;
            }
            if let Some(outcome) = touch_item(
                &mut item.entity,
                ps,
                now_ms,
                &self.item_rules,
                PickupPredictMode::Predictable,
                &mut self.prng_seed,
            ) {
                item.respawn_at_ms = match outcome.lifecycle {
                    ItemPostPickup::ScheduledRespawn => Some(outcome.nextthink),
                    ItemPostPickup::StaysActive
                    | ItemPostPickup::UnlinkAfterEvent
                    | ItemPostPickup::FreeAfterEvent
                    | ItemPostPickup::HiddenNoRespawn => None,
                };
                if let Some(gitem) = item_table.get(outcome.item_index) {
                    events.picked_up.push(PickedUpItem {
                        world_item_index: idx,
                        item_index: outcome.item_index,
                        classname: outcome.classname,
                        pickup_name: gitem.pickup_name.as_str(),
                        icon: gitem.icon.as_str(),
                        category: ItemCategory::from_gi_type(gitem.gi_type),
                        tag: gitem.gi_tag,
                        pickup_sound: outcome.pickup_sound,
                        respawn_seconds: outcome.respawn_seconds,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_game::bg_public::{
        EV_JUMP_PAD, PM_DEAD, PM_NOCLIP, PM_NORMAL, PMF_TIME_KNOCKBACK, STAT_ARMOR, STAT_HEALTH,
        STAT_MAX_HEALTH, STAT_WEAPONS, WP_MACHINEGUN, WP_ROCKET_LAUNCHER,
    };
    use ioq3_game::g_items::{
        DEFAULT_WEAPON_RESPAWN, ITEM_RADIUS, RESPAWN_ARMOR, RESPAWN_HEALTH, WeaponStayMode,
    };
    use ioq3_game::g_trigger::TELEPORT_PUSH_SPEED;
    use ioq3_qcommon::cm_load::{CModel, ClipMap};
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::player_state::PlayerState;

    use super::{
        ClientConnState, ConnTransition, ConsoleVisibility, DEFAULT_MAX_HEALTH, EscMenuAction,
        ItemCategory, KEYCATCH_CONSOLE, KEYCATCH_UI, MenuReconcile, UIMENU_INGAME, UIMENU_MAIN,
        UIMENU_NONE, UiCatcherState, UiCommandAction, UiFullscreenState, UiStartupMode,
        WorldTriggerSim, decide_escape_action, parse_ui_or_console_command,
        reconcile_disconnected_menu,
    };

    fn make_player(origin: [f32; 3], health: i32, armor: i32) -> PlayerState {
        let mut ps = PlayerState {
            origin,
            pm_type: PM_NORMAL,
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = health;
        ps.stats[STAT_MAX_HEALTH] = DEFAULT_MAX_HEALTH;
        ps.stats[STAT_ARMOR] = armor;
        ps.stats[STAT_WEAPONS] = 1_i32 << WP_MACHINEGUN;
        ps
    }

    fn make_synthetic_clip(submodels: &[([f32; 3], [f32; 3])]) -> ClipMap {
        let mut clip = ClipMap::default();
        // Model 0 is worldspawn.
        clip.models.push(CModel::default());
        for &(mins, maxs) in submodels {
            clip.models.push(CModel {
                mins,
                maxs,
                ..CModel::default()
            });
        }
        clip
    }

    #[test]
    fn esc_in_main_menu_never_drops_into_map_when_disconnected() {
        assert_eq!(UIMENU_NONE, 0, "UIMENU_NONE constant");
        assert_eq!(UIMENU_MAIN, 1, "UIMENU_MAIN constant");
        assert_eq!(UIMENU_INGAME, 2, "UIMENU_INGAME constant");
        assert_eq!(KEYCATCH_CONSOLE, 1, "KEYCATCH_CONSOLE bit");
        assert_eq!(KEYCATCH_UI, 2, "KEYCATCH_UI bit");

        // Startup with UI enabled starts in CA_DISCONNECTED.
        let conn = ClientConnState::initial(UiStartupMode::Enabled);
        assert_eq!(
            conn,
            ClientConnState::Disconnected,
            "UI-enabled startup must begin Disconnected"
        );
        assert!(
            !conn.should_render_world(UiFullscreenState::Fullscreen),
            "disconnected client with fullscreen menu never renders world"
        );
        assert!(
            !conn.should_render_world(UiFullscreenState::NotFullscreen),
            "disconnected client never renders world even if menu popped"
        );

        let catcher_on = UiCatcherState::from_bits(KEYCATCH_UI);
        let catcher_off = UiCatcherState::from_bits(0);
        let fs_on = UiFullscreenState::from_vm_flag(1);
        let fs_off = UiFullscreenState::from_vm_flag(0);
        assert_eq!(
            conn.reconcile_menu(fs_on, catcher_on),
            MenuReconcile::KeepCurrent,
            "active fullscreen main menu should be kept"
        );
        assert_eq!(
            conn.handle_escape(ConsoleVisibility::Closed, catcher_on),
            EscMenuAction::PassEscapeToUi,
            "ESC with KEYCATCH_UI set passes to ui.qvm"
        );

        // When ui.qvm pops the root main menu (UI_ForceMenuOff clears fullscreen & KEYCATCH_UI),
        // reconcile_disconnected_menu forces UIMENU_MAIN back up!
        assert_eq!(
            reconcile_disconnected_menu(conn, fs_off, catcher_off),
            MenuReconcile::ForceMainMenu,
            "popping main menu while Disconnected must force UIMENU_MAIN back up"
        );
        assert_eq!(
            reconcile_disconnected_menu(conn, fs_off, catcher_on),
            MenuReconcile::ForceMainMenu,
            "losing fullscreen while Disconnected must force UIMENU_MAIN"
        );
        assert_eq!(
            reconcile_disconnected_menu(conn, fs_on, catcher_off),
            MenuReconcile::ForceMainMenu,
            "losing KEYCATCH_UI while Disconnected must force UIMENU_MAIN"
        );
        assert_eq!(
            decide_escape_action(conn, ConsoleVisibility::Closed, catcher_off),
            EscMenuAction::IgnoreStayInMainMenu,
            "ESC with no catcher while Disconnected stays in main menu"
        );
        assert_eq!(
            conn.handle_escape(ConsoleVisibility::Open, catcher_on),
            EscMenuAction::CloseConsole,
            "ESC with open console closes console"
        );
    }

    #[test]
    fn active_esc_toggles_ingame_menu_and_disconnect_returns_to_main() {
        let mut conn = ClientConnState::initial(UiStartupMode::Enabled);
        let catcher_on = UiCatcherState::from_bits(KEYCATCH_UI);
        let catcher_off = UiCatcherState::from_bits(0);
        let fs_on = UiFullscreenState::from_vm_flag(1);
        let fs_off = UiFullscreenState::from_vm_flag(0);

        let load = parse_ui_or_console_command("wait; spmap q3dm1\n");
        assert_eq!(
            conn.apply_command(load),
            ConnTransition::StartMap {
                map_name: "q3dm1".to_owned()
            },
            "spmap transitions to Active"
        );
        assert_eq!(conn, ClientConnState::Active, "conn is now Active");
        assert!(
            conn.should_render_world(fs_off),
            "Active client renders world when not fullscreen"
        );
        assert!(
            !conn.should_render_world(fs_on),
            "Active client skips world behind fullscreen submenu"
        );
        assert_eq!(
            conn.reconcile_menu(fs_off, catcher_off),
            MenuReconcile::KeepCurrent,
            "Active client does not force main menu when UI is closed"
        );

        // Pressing ESC in Active gameplay opens UIMENU_INGAME (2), and ESC again pops it.
        assert_eq!(
            conn.handle_escape(ConsoleVisibility::Closed, catcher_off),
            EscMenuAction::OpenInGameMenu,
            "ESC in Active gameplay opens UIMENU_INGAME"
        );
        assert_eq!(
            conn.handle_escape(ConsoleVisibility::Closed, catcher_on),
            EscMenuAction::PassEscapeToUi,
            "second ESC passes to ui.qvm to pop UIMENU_INGAME"
        );
        assert_eq!(
            conn.reconcile_menu(fs_off, catcher_on),
            MenuReconcile::KeepCurrent,
            "translucent UIMENU_INGAME is valid while Active"
        );

        let disc = parse_ui_or_console_command("disconnect\n");
        assert_eq!(
            conn.apply_command(disc),
            ConnTransition::DisconnectedToMainMenu,
            "disconnect transitions back to Disconnected + main menu"
        );
        assert_eq!(conn, ClientConnState::Disconnected, "conn is Disconnected");
        assert_eq!(
            conn.apply_command(UiCommandAction::None),
            ConnTransition::Unchanged,
            "None leaves state unchanged"
        );
        assert_eq!(
            conn.apply_command(UiCommandAction::Quit),
            ConnTransition::QuitClient,
            "Quit requests client exit"
        );
        assert_eq!(
            ClientConnState::initial(UiStartupMode::Disabled),
            ClientConnState::Active,
            "--no-ui starts directly in Active"
        );
    }

    #[test]
    fn connecting_state_never_renders_offline_world_and_esc_cancels_connect() {
        let mut conn = ClientConnState::Connecting;
        let catcher_off = UiCatcherState::from_bits(0);
        let fs_off = UiFullscreenState::from_vm_flag(0);
        let fs_on = UiFullscreenState::from_vm_flag(1);

        assert!(
            !conn.should_render_world(fs_off),
            "Connecting state must NEVER render offline 3D world"
        );
        assert!(
            !conn.should_render_world(fs_on),
            "Connecting state must not render world when fullscreen UI is active"
        );
        assert_eq!(
            conn.reconcile_menu(fs_off, catcher_off),
            MenuReconcile::KeepCurrent,
            "Connecting state keeps connect overlay visible without forcing UIMENU_MAIN"
        );
        assert_eq!(
            conn.handle_escape(ConsoleVisibility::Closed, catcher_off),
            EscMenuAction::CancelConnect,
            "ESC while Connecting cancels connection cleanly"
        );
        assert_eq!(
            conn.handle_escape(ConsoleVisibility::Open, catcher_off),
            EscMenuAction::CloseConsole,
            "ESC while console is open on Connecting screen closes console first"
        );
        assert_eq!(
            conn.apply_command(UiCommandAction::Disconnect),
            ConnTransition::DisconnectedToMainMenu,
            "disconnect while Connecting returns to Disconnected + main menu"
        );
        assert_eq!(conn, ClientConnState::Disconnected);
    }

    #[test]
    fn parses_ui_and_console_command_batches() {
        assert_eq!(
            parse_ui_or_console_command("wait; spmap q3dm7\n"),
            UiCommandAction::LoadMap("q3dm7".to_owned()),
            "semicolon batch with wait and spmap"
        );
        assert_eq!(
            parse_ui_or_console_command("wait ; wait ; map q3dm17\n"),
            UiCommandAction::LoadMap("q3dm17".to_owned()),
            "skirmish double-wait map batch from ui_startserver.c"
        );
        assert_eq!(
            parse_ui_or_console_command("devmap q3dm17"),
            UiCommandAction::LoadMap("q3dm17".to_owned()),
            "devmap command"
        );
        assert_eq!(
            parse_ui_or_console_command("/spdevmap \"q3tourney2\""),
            UiCommandAction::LoadMap("q3tourney2".to_owned()),
            "slash-prefixed quoted spdevmap command"
        );
        assert_eq!(
            parse_ui_or_console_command("disconnect"),
            UiCommandAction::Disconnect,
            "bare disconnect"
        );
        assert_eq!(
            parse_ui_or_console_command("disconnect; levelselect\n"),
            UiCommandAction::Disconnect,
            "disconnect followed by UI command"
        );
        assert_eq!(
            parse_ui_or_console_command("quit"),
            UiCommandAction::Quit,
            "bare quit"
        );
        assert_eq!(
            parse_ui_or_console_command("echo \"map q3dm1; quit\"; exit\n"),
            UiCommandAction::Quit,
            "exit command after quoted echo"
        );
        assert_eq!(
            parse_ui_or_console_command("echo \"map q3dm1; disconnect; quit\""),
            UiCommandAction::None,
            "quoted string arguments must not trigger lifecycle commands"
        );
        assert_eq!(
            parse_ui_or_console_command("map   \n// spmap q3dm1\nvid_restart"),
            UiCommandAction::None,
            "missing map argument and commented commands yield None"
        );
        assert_eq!(
            parse_ui_or_console_command("disconnect; map q3dm1"),
            UiCommandAction::LoadMap("q3dm1".to_owned()),
            "later map load supersedes earlier disconnect in same batch"
        );
    }

    fn make_synthetic_world() -> WorldTriggerSim {
        let clip = make_synthetic_clip(&[
            ([0.0, 0.0, 0.0], [64.0, 64.0, 32.0]),    // *1 trigger_push
            ([200.0, 0.0, 0.0], [264.0, 64.0, 64.0]), // *2 trigger_teleport
            ([400.0, 0.0, 0.0], [464.0, 64.0, 64.0]), // *3 trigger_hurt
        ]);
        let entities = r#"
            { "classname" "worldspawn" }
            { "classname" "trigger_push" "model" "*1" "target" "pad_apex" }
            { "classname" "target_position" "targetname" "pad_apex" "origin" "32 32 272" }
            { "classname" "trigger_teleport" "model" "*2" "target" "tp_dest" }
            { "classname" "misc_teleporter_dest" "targetname" "tp_dest" "origin" "900 100 50" "angle" "90" }
            { "classname" "trigger_hurt" "model" "*3" "dmg" "20" }
            { "classname" "item_health" "origin" "700 0 24" }
            { "classname" "item_quad" "origin" "800 0 24" }
        "#;
        WorldTriggerSim::from_map(entities, &clip)
    }

    #[test]
    fn synthetic_jump_pad_debounce_and_hurt_cooldown() {
        let mut sim = make_synthetic_world();
        assert_eq!(sim.jump_pads().len(), 1, "one jump pad resolved");
        assert_eq!(sim.teleporters().len(), 1, "one teleporter resolved");
        assert_eq!(sim.hurt_triggers().len(), 1, "one hurt trigger resolved");

        let pad = &sim.jump_pads()[0];
        let pad_mid = pad.midpoint();
        assert_eq!(pad.target(), "pad_apex", "jump pad target");
        assert_eq!(pad.absmin(), [0.0, 0.0, 0.0], "jump pad absmin");
        assert_eq!(pad.absmax(), [64.0, 64.0, 32.0], "jump pad absmax");
        assert!(pad.velocity()[2] > 500.0, "upward jump pad launch velocity");

        let tp = &sim.teleporters()[0];
        assert_eq!(tp.target(), "tp_dest", "teleporter target");
        assert_eq!(tp.absmin(), [200.0, 0.0, 0.0], "teleporter absmin");
        assert_eq!(tp.absmax(), [264.0, 64.0, 64.0], "teleporter absmax");
        assert_eq!(
            tp.dest_origin(),
            Some([900.0, 100.0, 50.0]),
            "teleporter destination origin"
        );
        assert_eq!(tp.dest_yaw(), Some(90.0), "teleporter destination yaw");

        let hurt = &sim.hurt_triggers()[0];
        let hurt_mid = hurt.midpoint();
        assert_eq!(hurt.damage(), 20, "hurt damage");
        assert_eq!(hurt.spawnflags(), 0, "hurt spawnflags");
        assert_eq!(hurt.absmin(), [400.0, 0.0, 0.0], "hurt absmin");
        assert_eq!(hurt.absmax(), [464.0, 64.0, 64.0], "hurt absmax");

        // Jump pad debounce: first step emits, second step suppresses, re-entry emits again.
        let mut ps = make_player(pad_mid, 100, 0);
        let ev1 = sim.step_player_triggers(&mut ps, 1000);
        assert!(
            ev1.jumppad_triggered.is_some(),
            "first touch fires jump pad"
        );
        assert_eq!(ps.events[0], EV_JUMP_PAD, "EV_JUMP_PAD recorded");
        assert!(
            sim.step_player_triggers(&mut ps, 1016)
                .jumppad_triggered
                .is_none(),
            "second touch inside same pad is debounced"
        );
        ps.origin = [-200.0, -200.0, 0.0];
        let _ = sim.step_player_triggers(&mut ps, 1032);
        ps.origin = pad_mid;
        assert!(
            sim.step_player_triggers(&mut ps, 1048)
                .jumppad_triggered
                .is_some(),
            "re-entering pad after leaving fires again"
        );

        // Hurt trigger deals 20 damage (split across armor + health) and respects cooldown.
        let mut victim = make_player(hurt_mid, 100, 50);
        let hurt_ev = sim.step_player_triggers(&mut victim, 2000);
        assert_eq!(hurt_ev.hurt_damage, 20, "hurt trigger reports 20 damage");
        assert_eq!(
            hurt_ev.hurt_sound,
            Some("sound/world/electro.wav"),
            "non-silent hurt trigger plays electro sound"
        );
        assert!(
            victim.stats[STAT_HEALTH] < 100 && victim.stats[STAT_ARMOR] < 50,
            "hurt damage splits across armor and health"
        );
        assert_eq!(
            sim.step_player_triggers(&mut victim, 2050).hurt_damage,
            0,
            "hurt trigger respects FRAMETIME cooldown"
        );

        // Noclip and dead players ignore triggers.
        let mut ghost = make_player(hurt_mid, 100, 0);
        ghost.pm_type = PM_NOCLIP;
        assert_eq!(
            sim.step_player_triggers(&mut ghost, 2500).hurt_damage,
            0,
            "noclip player ignores hurt triggers"
        );
        ghost.pm_type = PM_DEAD;
        assert_eq!(
            sim.step_player_triggers(&mut ghost, 2600).hurt_damage,
            0,
            "dead player ignores hurt triggers"
        );
    }

    #[test]
    fn synthetic_item_metadata_rules_and_delayed_quad_respawn() {
        let mut sim = make_synthetic_world();
        assert_eq!(sim.items().len(), 2, "health + delayed quad spawned");
        assert_eq!(sim.active_item_count(), 1, "only health active at t=0");

        let mut rules = *sim.item_rules();
        rules.weapon_stay = WeaponStayMode::Stay;
        sim.set_item_rules(rules);
        assert_eq!(
            sim.item_rules().weapon_stay,
            WeaponStayMode::Stay,
            "item rules updated"
        );

        let health_item = &sim.items()[0];
        assert_eq!(health_item.classname(), "item_health", "health classname");
        assert_eq!(health_item.pickup_name(), "25 Health", "health pickup name");
        assert_eq!(
            health_item.world_model(),
            Some("models/powerups/health/medium_cross.md3"),
            "health world model"
        );
        assert_eq!(health_item.world_models().len(), 2, "cross + sphere models");
        assert_eq!(health_item.icon(), "icons/iconh_yellow", "health icon");
        assert_eq!(
            health_item.pickup_sound(),
            "sound/items/n_health.wav",
            "health sound"
        );
        assert_eq!(
            health_item.category(),
            ItemCategory::Health,
            "health category"
        );
        assert!(
            (health_item.pickup_radius() - ITEM_RADIUS).abs() < 1e-5,
            "pickup radius equals ITEM_RADIUS"
        );
        assert!(health_item.yaw().abs() < 1e-5, "default item yaw is 0");
        assert!(health_item.item_index() > 0, "valid bg_itemlist index");

        let quad_spawn_at = sim.items()[1]
            .respawn_at_ms()
            .expect("quad powerup starts with delayed spawn timer");
        let mut observer = make_player([-500.0, -500.0, 0.0], 100, 0);
        let quad_ev = sim.step_player_triggers(&mut observer, quad_spawn_at);
        assert!(
            quad_ev.respawned_items.contains(&1),
            "quad spawns when delayed timer elapses"
        );
        assert!(
            quad_ev
                .respawn_sounds
                .contains(&"sound/items/poweruprespawn.wav"),
            "quad respawn emits global powerup respawn sound"
        );
    }

    #[test]
    fn q3dm17_jump_pads_and_teleporter_work_on_real_bsp() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping q3dm17 real BSP test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let bytes = paks.load_bsp("q3dm17").expect("load q3dm17.bsp");
        let clip = ClipMap::load(&bytes).expect("load q3dm17 ClipMap");
        let mut sim = WorldTriggerSim::from_map(&clip.entity_string, &clip);

        // q3dm17 ("The Longest Yard") has 13 jump pads, 3 teleporter entrances, and 1 void hurt trigger.
        assert_eq!(
            sim.jump_pads().len(),
            13,
            "q3dm17 must resolve all 13 trigger_push jump pads"
        );
        assert_eq!(
            sim.teleporters().len(),
            3,
            "q3dm17 must resolve all 3 trigger_teleport brushes"
        );
        assert_eq!(
            sim.hurt_triggers().len(),
            1,
            "q3dm17 must resolve the void trigger_hurt"
        );

        let pad_specs: Vec<([f32; 3], [f32; 3])> = sim
            .jump_pads()
            .iter()
            .map(|pad| (pad.midpoint(), pad.velocity()))
            .collect();

        for (index, &(midpoint, expected_vel)) in pad_specs.iter().enumerate() {
            assert!(
                expected_vel[2] > 100.0,
                "q3dm17 jump pad #{index} must launch upward, got {expected_vel:?}"
            );
            let mut ps = make_player(midpoint, 100, 0);
            let ev = sim.step_player_triggers(&mut ps, 1000);
            assert_eq!(
                ev.jumppad_triggered,
                Some(expected_vel),
                "standing in q3dm17 jump pad #{index} brush AABB must trigger launch"
            );
            assert_eq!(
                ps.velocity, expected_vel,
                "q3dm17 jump pad #{index} must set exact parabolic velocity"
            );
            assert!(
                ps.velocity[2] > 100.0,
                "q3dm17 jump pad #{index} player Z velocity must be upward"
            );
        }

        // Verify q3dm17 teleporter moves player to `misc_teleporter_dest` (`816 64 348`, angle 180)
        // with a 400 u/s forward push.
        let tp_mid = sim.teleporters()[0].midpoint();
        let dest_origin = sim.teleporters()[0]
            .dest_origin()
            .expect("q3dm17 teleporter destination origin");
        let dest_yaw = sim.teleporters()[0]
            .dest_yaw()
            .expect("q3dm17 teleporter destination yaw");
        let mut ps = make_player(tp_mid, 100, 0);
        let tp_ev = sim.step_player_triggers(&mut ps, 2000);
        assert_eq!(
            tp_ev.teleported,
            Some(dest_yaw),
            "entering q3dm17 teleporter must report destination yaw"
        );
        assert!(
            (ps.origin[0] - dest_origin[0]).abs() < 1e-3
                && (ps.origin[1] - dest_origin[1]).abs() < 1e-3
                && (ps.origin[2] - (dest_origin[2] + 1.0)).abs() < 1e-3,
            "player must land at misc_teleporter_dest + 1 Z: got {:?}, expected {:?}",
            ps.origin,
            dest_origin
        );
        let speed = ps.velocity[0].hypot(ps.velocity[1]);
        assert!(
            (speed - TELEPORT_PUSH_SPEED).abs() < 1e-2,
            "teleporter must apply 400 u/s forward push, got {speed:.2}"
        );
        assert!(
            ps.velocity[0] < -399.0,
            "q3dm17 dest yaw 180 pushes along -X, got {:?}",
            ps.velocity
        );
        assert_ne!(
            ps.pm_flags & PMF_TIME_KNOCKBACK,
            0,
            "teleporter must set PMF_TIME_KNOCKBACK hold flag"
        );

        // Verify void trigger_hurt deals lethal damage.
        let hurt_mid = sim.hurt_triggers()[0].midpoint();
        let mut falling = make_player(hurt_mid, 100, 50);
        let hurt_ev = sim.step_player_triggers(&mut falling, 3000);
        assert_eq!(
            hurt_ev.hurt_damage, 9999,
            "q3dm17 void trigger_hurt deals 9999 damage"
        );
        assert!(
            falling.stats[STAT_HEALTH] <= 0,
            "q3dm17 void trigger_hurt must kill player"
        );
    }

    fn assert_respawns_at(
        sim: &mut WorldTriggerSim,
        ps: &mut PlayerState,
        item_idx: usize,
        respawn_ms: i32,
        label: &str,
    ) {
        let _ = sim.step_player_triggers(ps, respawn_ms - 1);
        assert!(
            !sim.items()[item_idx].is_active(),
            "{label} must stay hidden 1 ms before respawn"
        );
        let ev = sim.step_player_triggers(ps, respawn_ms);
        assert!(
            sim.items()[item_idx].is_active(),
            "{label} must respawn at timer expiration"
        );
        assert!(
            ev.respawned_items.contains(&item_idx),
            "{label} respawn must be reported in respawned_items"
        );
    }

    fn pickup_active_classname(
        sim: &mut WorldTriggerSim,
        ps: &mut PlayerState,
        classname: &str,
        now_ms: i32,
        expected_name: &str,
        expected_category: ItemCategory,
        expected_sound: &str,
    ) -> usize {
        let (idx, origin) = sim
            .active_items()
            .find(|(_, item)| item.classname() == classname)
            .map_or_else(
                || panic!("q3dm1 must have an active {classname} pickup"),
                |(index, item)| (index, item.origin()),
            );
        ps.origin = origin;
        let ev = sim.step_player_triggers(ps, now_ms);
        assert!(
            ev.picked_up.iter().any(|p| p.world_item_index == idx
                && p.pickup_name == expected_name
                && p.category == expected_category
                && p.pickup_sound == expected_sound),
            "{classname} pickup event must include metadata and sound: {:?}",
            ev.picked_up
        );
        assert!(
            !sim.active_items().any(|(active_idx, _)| active_idx == idx),
            "active_items iterator must omit respawning {classname}"
        );
        idx
    }

    #[test]
    fn q3dm1_item_pickups_update_player_state_and_respawn_on_real_bsp() {
        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping q3dm1 real BSP test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let clip = ClipMap::load(&bytes).expect("load q3dm1 ClipMap");
        let mut sim = WorldTriggerSim::from_map(&clip.entity_string, &clip);

        let initial_active = sim.active_item_count();
        assert!(
            initial_active >= 15,
            "q3dm1 should spawn all map pickup items, got {initial_active}"
        );

        let mut ps = make_player([0.0; 3], 50, 0);
        let health_idx = pickup_active_classname(
            &mut sim,
            &mut ps,
            "item_health",
            1_000,
            "25 Health",
            ItemCategory::Health,
            "sound/items/n_health.wav",
        );
        assert_eq!(
            ps.stats[STAT_HEALTH], 75,
            "25 Health pickup should raise health from 50 to 75"
        );

        let armor_idx = pickup_active_classname(
            &mut sim,
            &mut ps,
            "item_armor_body",
            2_000,
            "Heavy Armor",
            ItemCategory::Armor,
            "sound/misc/ar2_pkup.wav",
        );
        assert_eq!(
            ps.stats[STAT_ARMOR], 100,
            "Heavy Armor pickup should grant 100 armor"
        );

        let weapon_idx = pickup_active_classname(
            &mut sim,
            &mut ps,
            "weapon_rocketlauncher",
            3_000,
            "Rocket Launcher",
            ItemCategory::Weapon,
            "sound/misc/w_pkup.wav",
        );
        assert_ne!(
            ps.stats[STAT_WEAPONS] & (1_i32 << WP_ROCKET_LAUNCHER),
            0,
            "Rocket Launcher pickup must set WP_ROCKET_LAUNCHER weapon bit"
        );
        assert_eq!(
            ps.ammo[WP_ROCKET_LAUNCHER], 10,
            "Rocket Launcher pickup must grant 10 rockets"
        );

        // Move away so respawned items are not immediately re-collected.
        ps.origin = [99_999.0, 99_999.0, 99_999.0];
        assert_respawns_at(
            &mut sim,
            &mut ps,
            weapon_idx,
            3_000 + DEFAULT_WEAPON_RESPAWN * 1000,
            "weapon",
        );
        assert_respawns_at(
            &mut sim,
            &mut ps,
            armor_idx,
            2_000 + RESPAWN_ARMOR * 1000,
            "armor",
        );
        assert_respawns_at(
            &mut sim,
            &mut ps,
            health_idx,
            1_000 + RESPAWN_HEALTH * 1000,
            "health",
        );
        assert_eq!(
            sim.active_item_count(),
            initial_active,
            "all picked-up items should be active again after respawns"
        );
    }

    #[test]
    fn quad_pickup_sets_30s_timer_stacks_and_expires_cleanly() {
        let clip = make_synthetic_clip(&[]);
        let entity_lump = r#"
            { "classname" "worldspawn" }
            { "classname" "item_quad" "origin" "200 0 24" }
            { "classname" "item_quad" "origin" "400 0 24" }
        "#;
        let mut sim = WorldTriggerSim::from_map(entity_lump, &clip);
        assert_eq!(sim.items().len(), 2);

        // Advance past delayed powerup spawn timers so both Quads are active.
        let spawn_at = sim
            .items()
            .iter()
            .filter_map(super::WorldItem::respawn_at_ms)
            .max()
            .expect("quads start with delayed spawn timer");
        let mut observer = make_player([-500.0, 0.0, 24.0], 100, 0);
        let _ = sim.step_player_triggers(&mut observer, spawn_at);
        assert_eq!(sim.active_item_count(), 2, "both quads active after delay");

        // Pick up first Quad at t = spawn_at + 500ms -> rounds down to second + 30_000ms.
        let pickup_t = spawn_at + 500;
        let expected_until = (pickup_t - (pickup_t % 1_000)) + 30_000;
        let mut ps = make_player([200.0, 0.0, 24.0], 100, 0);
        let ev = sim.step_player_triggers(&mut ps, pickup_t);
        assert_eq!(ev.picked_up.len(), 1);
        assert_eq!(ev.picked_up[0].classname, "item_quad");
        assert_eq!(ev.picked_up[0].category, ItemCategory::Powerup);
        assert_eq!(
            ev.picked_up[0].tag,
            i32::try_from(super::PW_QUAD).unwrap_or(1)
        );
        assert_eq!(ev.picked_up[0].pickup_sound, "sound/items/quaddamage.wav");
        assert_eq!(ev.picked_up[0].icon, "icons/quad");
        assert_eq!(
            ps.powerups[super::PW_QUAD],
            expected_until,
            "item_quad must grant 30s (30_000 ms) PW_QUAD timer"
        );
        assert!(
            (super::quad_damage_factor(&ps, pickup_t + 1_000, 3.0) - 3.0).abs() < 1e-6,
            "quad_damage_factor must be 3.0 while active"
        );

        // Pick up second Quad while first is still active -> stacks +30_000 ms.
        ps.origin = [400.0, 0.0, 24.0];
        let stack_ev = sim.step_player_triggers(&mut ps, pickup_t + 5_000);
        assert_eq!(stack_ev.picked_up.len(), 1);
        assert_eq!(
            ps.powerups[super::PW_QUAD],
            expected_until + 30_000,
            "picking up second Quad while active must stack +30s"
        );

        // Expire once clock reaches `until`.
        ps.origin = [-500.0, 0.0, 24.0];
        let _ = sim.step_player_triggers(&mut ps, expected_until + 30_000);
        assert_eq!(
            ps.powerups[super::PW_QUAD],
            0,
            "expired PW_QUAD timer must reset to 0"
        );
        assert!(
            (super::quad_damage_factor(&ps, expected_until + 30_000, 3.0) - 1.0).abs() < 1e-6,
            "quad_damage_factor must return to 1.0 after expiry"
        );
    }

    #[test]
    fn quad_wearoff_warning_regen_and_battlesuit_behave_authentically() {
        let mut ps = make_player([0.0, 0.0, 24.0], 70, 0);
        ps.powerups[super::PW_QUAD] = 40_000;

        // Above 5s remaining: no wearoff beep.
        assert!(!super::check_powerup_wearoff_warning(
            &ps.powerups,
            34_000,
            34_500
        ));
        // Crossing 3s, 2s, 1s remaining must each trigger wearoff warning.
        assert!(super::check_powerup_wearoff_warning(
            &ps.powerups,
            36_990,
            37_010
        ));
        assert!(super::check_powerup_wearoff_warning(
            &ps.powerups,
            37_990,
            38_010
        ));
        assert!(super::check_powerup_wearoff_warning(
            &ps.powerups,
            38_990,
            39_010
        ));
        // Same second bucket must not retrigger.
        assert!(!super::check_powerup_wearoff_warning(
            &ps.powerups,
            37_010,
            37_500
        ));
        // After expiry: no wearoff beep.
        assert!(!super::check_powerup_wearoff_warning(
            &ps.powerups,
            39_990,
            40_010
        ));

        // Unlimited flag timer (i32::MAX) never triggers wearoff.
        let mut flag_pw = [0; super::MAX_POWERUPS];
        flag_pw[7] = i32::MAX;
        assert!(!super::check_powerup_wearoff_warning(
            &flag_pw, 1_000, 2_000
        ));

        // Custom g_quadfactor cvar value is honored.
        assert_eq!(
            super::scale_quad_damage(50, super::quad_damage_factor(&ps, 20_000, 4.0)),
            200
        );
        assert_eq!(
            super::scale_quad_damage(50, super::quad_damage_factor(&ps, 20_000, 3.0)),
            150
        );

        // PW_REGEN heals +15/sec below 100 (soft cap 110), then +5/sec up to 200.
        ps.powerups[super::PW_REGEN] = 60_000;
        let mut residual = 0;
        assert!(super::tick_player_regen(
            &mut ps,
            &mut residual,
            1_000,
            10_000
        ));
        assert_eq!(ps.stats[STAT_HEALTH], 85);
        assert!(super::tick_player_regen(
            &mut ps,
            &mut residual,
            1_000,
            11_000
        ));
        assert_eq!(ps.stats[STAT_HEALTH], 100);
        assert!(super::tick_player_regen(
            &mut ps,
            &mut residual,
            1_000,
            12_000
        ));
        assert_eq!(ps.stats[STAT_HEALTH], 105);

        // Battle Suit halves hurt-trigger damage.
        let clip = make_synthetic_clip(&[([-64.0, -64.0, -64.0], [64.0, 64.0, 64.0])]);
        let lump = r#"
            { "classname" "worldspawn" }
            { "classname" "trigger_hurt" "model" "*1" "dmg" "40" }
        "#;
        let mut sim = WorldTriggerSim::from_map(lump, &clip);
        let mut shielded = make_player([0.0, 0.0, 0.0], 100, 0);
        shielded.powerups[super::PW_BATTLESUIT] = 50_000;
        let hurt_ev = sim.step_player_triggers(&mut shielded, 5_000);
        assert_eq!(
            hurt_ev.hurt_damage, 20,
            "Battle Suit halves trigger_hurt damage"
        );
        assert_eq!(shielded.stats[STAT_HEALTH], 80);
    }

    #[test]
    fn world_trigger_sim_filters_gametype_flags_and_ctf_flags() {
        use ioq3_game::bg_public::{GT_CTF, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GT_TOURNAMENT};

        let clip = make_synthetic_clip(&[]);
        let lump = r#"
            { "classname" "worldspawn" }
            { "classname" "holdable_teleporter" "origin" "-1600 -192 530" "notteam" "1" }
            { "classname" "ammo_bullets" "origin" "-1600 -192 528" "notfree" "1" }
            { "classname" "item_flight" "origin" "0 0 64" "notsingle" "1" }
            { "classname" "item_quad" "origin" "100 0 64" "gametype" "ffa team" }
            { "classname" "weapon_railgun" "origin" "200 0 64" "gametype" "tournament" }
            { "classname" "team_CTF_redflag" "origin" "300 0 64" }
            { "classname" "team_CTF_blueflag" "origin" "-300 0 64" }
        "#;

        let classes = |gt: i32| -> Vec<&'static str> {
            WorldTriggerSim::from_map_for_gametype(lump, &clip, gt)
                .items()
                .iter()
                .map(super::WorldItem::classname)
                .collect()
        };

        let ffa = classes(GT_FFA);
        assert!(ffa.contains(&"holdable_teleporter"));
        assert!(!ffa.contains(&"ammo_bullets"));
        assert!(ffa.contains(&"item_flight"));
        assert!(ffa.contains(&"item_quad"));
        assert!(!ffa.contains(&"weapon_railgun"));
        assert!(!ffa.contains(&"team_CTF_redflag"));
        assert!(!ffa.contains(&"team_CTF_blueflag"));

        let tourney = classes(GT_TOURNAMENT);
        assert!(tourney.contains(&"holdable_teleporter"));
        assert!(!tourney.contains(&"ammo_bullets"));
        assert!(!tourney.contains(&"item_quad"));
        assert!(tourney.contains(&"weapon_railgun"));
        assert!(!tourney.contains(&"team_CTF_redflag"));

        let single = classes(GT_SINGLE_PLAYER);
        assert!(single.contains(&"holdable_teleporter"));
        assert!(!single.contains(&"ammo_bullets"));
        assert!(!single.contains(&"item_flight"));
        assert!(!single.contains(&"item_quad"));
        assert!(!single.contains(&"team_CTF_redflag"));

        let tdm = classes(GT_TEAM);
        assert!(!tdm.contains(&"holdable_teleporter"));
        assert!(tdm.contains(&"ammo_bullets"));
        assert!(tdm.contains(&"item_flight"));
        assert!(tdm.contains(&"item_quad"));
        assert!(!tdm.contains(&"team_CTF_redflag"));
        assert!(!tdm.contains(&"team_CTF_blueflag"));

        let ctf = classes(GT_CTF);
        assert!(!ctf.contains(&"holdable_teleporter"));
        assert!(ctf.contains(&"ammo_bullets"));
        assert!(!ctf.contains(&"item_quad"));
        assert!(ctf.contains(&"team_CTF_redflag"));
        assert!(ctf.contains(&"team_CTF_blueflag"));
    }

    #[test]
    fn real_q3dm6_world_trigger_sim_filters_overlapping_ffa_and_tdm_items() {
        use ioq3_game::bg_public::{GT_FFA, GT_SINGLE_PLAYER, GT_TEAM};

        if !Path::new(DEFAULT_BASEDIR).exists() {
            eprintln!("skipping q3dm6 gametype filter test: assets directory missing");
            return;
        }
        let paks = PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open pak set");
        let Ok(bytes) = paks.load_bsp("q3dm6") else {
            return;
        };
        let clip = ClipMap::load(&bytes).expect("parse maps/q3dm6.bsp");

        let ffa = WorldTriggerSim::from_map_for_gametype(&clip.entity_string, &clip, GT_FFA);
        let single =
            WorldTriggerSim::from_map_for_gametype(&clip.entity_string, &clip, GT_SINGLE_PLAYER);
        let tdm = WorldTriggerSim::from_map_for_gametype(&clip.entity_string, &clip, GT_TEAM);

        // `finish_spawning_item` drops items vertically onto the floor; XY stays exact while
        // Z drops slightly from the map entity origin.
        let has_at_xy = |sim: &WorldTriggerSim, classname: &str, x: f32, y: f32| -> bool {
            sim.items().iter().any(|item| {
                let o = item.origin();
                item.classname() == classname && (o[0] - x).abs() <= 4.0 && (o[1] - y).abs() <= 4.0
            })
        };

        // FFA spots on q3dm6
        assert!(has_at_xy(&ffa, "holdable_teleporter", -1600.0, -192.0));
        assert!(!has_at_xy(&ffa, "ammo_bullets", -1600.0, -192.0));
        assert!(has_at_xy(&ffa, "item_health_large", -192.0, -576.0));
        assert!(!has_at_xy(&ffa, "item_health", -192.0, -576.0));
        assert!(has_at_xy(&ffa, "item_armor_combat", 256.0, -1344.0));
        assert!(!has_at_xy(&ffa, "item_armor_body", 256.0, -1344.0));
        assert!(has_at_xy(&ffa, "item_health_mega", -1216.0, 64.0));
        assert!(!has_at_xy(&ffa, "ammo_rockets", -1216.0, 64.0));

        // TDM spots on q3dm6
        assert!(has_at_xy(&tdm, "ammo_bullets", -1600.0, -192.0));
        assert!(!has_at_xy(&tdm, "holdable_teleporter", -1600.0, -192.0));
        assert!(has_at_xy(&tdm, "item_health", -192.0, -576.0));
        assert!(!has_at_xy(&tdm, "item_health_large", -192.0, -576.0));
        assert!(has_at_xy(&tdm, "item_armor_body", 256.0, -1344.0));
        assert!(!has_at_xy(&tdm, "item_armor_combat", 256.0, -1344.0));
        assert!(has_at_xy(&tdm, "ammo_rockets", -1216.0, 64.0));
        assert!(!has_at_xy(&tdm, "item_health_mega", -1216.0, 64.0));

        // Zero overlapping items (within 8 units) in FFA, Single Player, and TDM
        for (label, sim) in [
            ("q3dm6 FFA", &ffa),
            ("q3dm6 Single Player", &single),
            ("q3dm6 TDM", &tdm),
        ] {
            let items = sim.items();
            assert!(!items.is_empty(), "{label} must spawn map items");
            for (i, a) in items.iter().enumerate() {
                for b in items.iter().skip(i + 1) {
                    let ao = a.origin();
                    let bo = b.origin();
                    let dist = ((ao[0] - bo[0]).powi(2)
                        + (ao[1] - bo[1]).powi(2)
                        + (ao[2] - bo[2]).powi(2))
                    .sqrt();
                    assert!(
                        dist > 8.0,
                        "{label}: overlapping items {} at {ao:?} and {} at {bo:?} (dist={dist:.2})",
                        a.classname(),
                        b.classname()
                    );
                }
            }
        }
    }
}
