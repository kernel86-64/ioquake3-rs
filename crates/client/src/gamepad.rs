//! SDL2 `GameController` / Joystick input subsystem (`in_joystick`, `joy_threshold`,
//! `j_forward`, `j_side`, `j_yaw`, `j_pitch`).
//!
//! Splits input processing into two layers:
//! 1. Pure, deterministic math and edge-detection state ([`GamepadConfig`], [`GamepadAxes`],
//!    [`GamepadButtons`], [`GamepadState`], [`GamepadFrameOutput`]) that is fully unit-tested
//!    without hardware or an SDL window.
//! 2. [`SdlGamepadHost`], a thin raw-FFI wrapper over `libSDL2`'s `SDL_GameController` API
//!    that handles hotplug and headless/controller-less Linux environments gracefully.

use std::ffi::{CStr, c_char, c_int, c_void};

use ioq3_game::bg_pmove::BUTTON_ATTACK;
use ioq3_qcommon::msg::UserCmd;

/// Minimum allowed `joy_threshold` deadzone fraction.
pub(crate) const MIN_DEADZONE: f32 = 0.05;
/// Maximum allowed `joy_threshold` deadzone fraction.
pub(crate) const MAX_DEADZONE: f32 = 0.75;
/// Authentic Q3A default `joy_threshold`.
pub(crate) const DEFAULT_DEADZONE: f32 = 0.15;
/// Default left-stick forward/back movement scale (`j_forward`).
pub(crate) const DEFAULT_FORWARD_SCALE: f32 = 1.0;
/// Default left-stick strafe movement scale (`j_side`).
pub(crate) const DEFAULT_SIDE_SCALE: f32 = 1.0;
/// Default right-stick horizontal turn rate in degrees per second (`j_yaw`).
pub(crate) const DEFAULT_YAW_SPEED: f32 = 180.0;
/// Default right-stick vertical look rate in degrees per second (`j_pitch`).
pub(crate) const DEFAULT_PITCH_SPEED: f32 = 140.0;
/// Analog trigger pull threshold (`0.0..=1.0`) for digital fire (`RT`) and zoom (`LT`).
pub(crate) const TRIGGER_THRESHOLD: f32 = 0.25;
/// Maximum Quake III `UserCmd` movement axis magnitude (`[-127, 127]`).
pub(crate) const MAX_MOVE_AXIS: i8 = 127;

/// SDL2 subsystem flag for `SDL_GameController` (implies `SDL_INIT_JOYSTICK`).
pub(crate) const SDL_INIT_GAMECONTROLLER: u32 = 0x0000_2000;
/// SDL2 hotplug event type: a game controller was connected (`SDL_CONTROLLERDEVICEADDED`).
pub(crate) const SDL_CONTROLLERDEVICEADDED: u32 = 0x653;
/// SDL2 hotplug event type: an open game controller was removed (`SDL_CONTROLLERDEVICEREMOVED`).
pub(crate) const SDL_CONTROLLERDEVICEREMOVED: u32 = 0x654;

const SDL_CONTROLLER_AXIS_LEFTX: c_int = 0;
const SDL_CONTROLLER_AXIS_LEFTY: c_int = 1;
const SDL_CONTROLLER_AXIS_RIGHTX: c_int = 2;
const SDL_CONTROLLER_AXIS_RIGHTY: c_int = 3;
const SDL_CONTROLLER_AXIS_TRIGGERLEFT: c_int = 4;
const SDL_CONTROLLER_AXIS_TRIGGERRIGHT: c_int = 5;

const SDL_CONTROLLER_BUTTON_A: c_int = 0;
const SDL_CONTROLLER_BUTTON_B: c_int = 1;
const SDL_CONTROLLER_BUTTON_X: c_int = 2;
const SDL_CONTROLLER_BUTTON_Y: c_int = 3;
const SDL_CONTROLLER_BUTTON_BACK: c_int = 4;
const SDL_CONTROLLER_BUTTON_START: c_int = 6;
const SDL_CONTROLLER_BUTTON_LEFTSHOULDER: c_int = 9;
const SDL_CONTROLLER_BUTTON_RIGHTSHOULDER: c_int = 10;
const SDL_CONTROLLER_BUTTON_DPAD_UP: c_int = 11;
const SDL_CONTROLLER_BUTTON_DPAD_DOWN: c_int = 12;
const SDL_CONTROLLER_BUTTON_DPAD_LEFT: c_int = 13;
const SDL_CONTROLLER_BUTTON_DPAD_RIGHT: c_int = 14;

const MAX_SCALE_MAGNITUDE: f32 = 4.0;
const MAX_LOOK_SPEED_DEG_PER_SEC: f32 = 720.0;
const MAX_DT_SEC: f32 = 0.25;

#[link(name = "SDL2")]
unsafe extern "C" {
    fn SDL_InitSubSystem(flags: u32) -> c_int;
    fn SDL_QuitSubSystem(flags: u32);
    fn SDL_NumJoysticks() -> c_int;
    fn SDL_IsGameController(joystick_index: c_int) -> c_int;
    fn SDL_GameControllerOpen(joystick_index: c_int) -> *mut c_void;
    fn SDL_GameControllerClose(gamecontroller: *mut c_void);
    fn SDL_GameControllerGetAttached(gamecontroller: *mut c_void) -> c_int;
    fn SDL_GameControllerGetAxis(gamecontroller: *mut c_void, axis: c_int) -> i16;
    fn SDL_GameControllerGetButton(gamecontroller: *mut c_void, button: c_int) -> u8;
    fn SDL_GameControllerName(gamecontroller: *mut c_void) -> *const c_char;
}

/// Live gamepad tuning parameters sourced from `in_joystick`, `joy_threshold`,
/// `j_forward`, `j_side`, `j_yaw`, and `j_pitch`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GamepadConfig {
    /// Whether gamepad polling and merging are enabled (`in_joystick != 0`).
    pub enabled: bool,
    /// Stick deadzone threshold (`joy_threshold`, clamped to `0.05..=0.75`).
    pub threshold: f32,
    /// Left-stick forward/back movement multiplier (`j_forward`; negative inverts).
    pub forward_scale: f32,
    /// Left-stick strafe movement multiplier (`j_side`; negative inverts).
    pub side_scale: f32,
    /// Right-stick yaw turn rate in degrees/sec at full deflection (`j_yaw`; negative inverts).
    pub yaw_speed: f32,
    /// Right-stick pitch look rate in degrees/sec at full deflection (`j_pitch`; negative inverts).
    pub pitch_speed: f32,
}

impl Default for GamepadConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold: DEFAULT_DEADZONE,
            forward_scale: DEFAULT_FORWARD_SCALE,
            side_scale: DEFAULT_SIDE_SCALE,
            yaw_speed: DEFAULT_YAW_SPEED,
            pitch_speed: DEFAULT_PITCH_SPEED,
        }
    }
}

impl GamepadConfig {
    /// Build a sanitized [`GamepadConfig`] from live console cvar values.
    pub(crate) fn from_cvar_values(
        in_joystick: i32,
        joy_threshold: f32,
        j_forward: f32,
        j_side: f32,
        j_yaw: f32,
        j_pitch: f32,
    ) -> Self {
        Self {
            enabled: in_joystick != 0,
            threshold: clamp_deadzone(joy_threshold),
            forward_scale: sanitize_finite(
                j_forward,
                DEFAULT_FORWARD_SCALE,
                -MAX_SCALE_MAGNITUDE,
                MAX_SCALE_MAGNITUDE,
            ),
            side_scale: sanitize_finite(
                j_side,
                DEFAULT_SIDE_SCALE,
                -MAX_SCALE_MAGNITUDE,
                MAX_SCALE_MAGNITUDE,
            ),
            yaw_speed: sanitize_finite(
                j_yaw,
                DEFAULT_YAW_SPEED,
                -MAX_LOOK_SPEED_DEG_PER_SEC,
                MAX_LOOK_SPEED_DEG_PER_SEC,
            ),
            pitch_speed: sanitize_finite(
                j_pitch,
                DEFAULT_PITCH_SPEED,
                -MAX_LOOK_SPEED_DEG_PER_SEC,
                MAX_LOOK_SPEED_DEG_PER_SEC,
            ),
        }
    }

    /// Return the effective deadzone threshold clamped to `[0.05, 0.75]`.
    pub(crate) fn effective_threshold(&self) -> f32 {
        clamp_deadzone(self.threshold)
    }
}

/// Normalized analog stick and trigger positions for one gamepad sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GamepadAxes {
    /// Left stick X in `[-1.0, 1.0]` (`-1.0` = left, `+1.0` = right).
    pub left_x: f32,
    /// Left stick Y in `[-1.0, 1.0]` (`-1.0` = up/forward, `+1.0` = down/backward).
    pub left_y: f32,
    /// Right stick X in `[-1.0, 1.0]` (`-1.0` = look left, `+1.0` = look right).
    pub right_x: f32,
    /// Right stick Y in `[-1.0, 1.0]` (`-1.0` = look up, `+1.0` = look down).
    pub right_y: f32,
    /// Left trigger in `[0.0, 1.0]` (`0.0` = released, `1.0` = fully pressed).
    pub left_trigger: f32,
    /// Right trigger in `[0.0, 1.0]` (`0.0` = released, `1.0` = fully pressed).
    pub right_trigger: f32,
}

impl GamepadAxes {
    /// Normalize raw SDL2 `i16` axis readings (`-32768..=32767` sticks, `0..=32767` triggers).
    pub(crate) fn from_raw_sdl(
        left_x: i16,
        left_y: i16,
        right_x: i16,
        right_y: i16,
        left_trigger: i16,
        right_trigger: i16,
    ) -> Self {
        Self {
            left_x: normalize_stick_axis(left_x),
            left_y: normalize_stick_axis(left_y),
            right_x: normalize_stick_axis(right_x),
            right_y: normalize_stick_axis(right_y),
            left_trigger: normalize_trigger_axis(left_trigger),
            right_trigger: normalize_trigger_axis(right_trigger),
        }
    }
}

/// Digital button identifiers on a standard SDL2 game controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub(crate) enum GamepadButton {
    A = 1 << 0,
    B = 1 << 1,
    X = 1 << 2,
    Y = 1 << 3,
    Back = 1 << 4,
    Start = 1 << 5,
    LeftShoulder = 1 << 6,
    RightShoulder = 1 << 7,
    DpadUp = 1 << 8,
    DpadDown = 1 << 9,
    DpadLeft = 1 << 10,
    DpadRight = 1 << 11,
}

impl GamepadButton {
    const fn bit(self) -> u16 {
        match self {
            Self::A => 1 << 0,
            Self::B => 1 << 1,
            Self::X => 1 << 2,
            Self::Y => 1 << 3,
            Self::Back => 1 << 4,
            Self::Start => 1 << 5,
            Self::LeftShoulder => 1 << 6,
            Self::RightShoulder => 1 << 7,
            Self::DpadUp => 1 << 8,
            Self::DpadDown => 1 << 9,
            Self::DpadLeft => 1 << 10,
            Self::DpadRight => 1 << 11,
        }
    }
}

/// Compact bitmask of currently pressed [`GamepadButton`]s.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct GamepadButtons(u16);

impl GamepadButtons {
    /// Empty button state (nothing pressed).
    pub(crate) const EMPTY: Self = Self(0);

    /// Return whether `button` is currently pressed.
    pub(crate) const fn is_pressed(self, button: GamepadButton) -> bool {
        (self.0 & button.bit()) != 0
    }

    /// Mark `button` as pressed in this bitmask.
    pub(crate) const fn press(&mut self, button: GamepadButton) {
        self.0 |= button.bit();
    }

    /// Return a copy of `self` with `button` set.
    #[cfg(test)]
    pub(crate) const fn with(mut self, button: GamepadButton) -> Self {
        self.press(button);
        self
    }

    /// Return `true` on the rising edge when `button` transitioned from released to pressed.
    pub(crate) const fn just_pressed(self, prev: Self, button: GamepadButton) -> bool {
        self.is_pressed(button) && !prev.is_pressed(button)
    }
}

/// Weapon-cycle command triggered by shoulder button rising edges (`LB` / `RB`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum GamepadWeaponCycle {
    #[default]
    None,
    Prev,
    Next,
}

/// Compact bitmask of digital gameplay actions produced on a frame.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct GamepadActionFlags(u16);

impl GamepadActionFlags {
    const FIRE_HELD: u16 = 1 << 0;
    const ZOOM_HELD: u16 = 1 << 1;
    const JUMP_HELD: u16 = 1 << 2;
    const CROUCH_HELD: u16 = 1 << 3;
    const SCOREBOARD_HELD: u16 = 1 << 4;
    const MENU_PRESSED: u16 = 1 << 5;
    const FIRE_PRESSED: u16 = 1 << 6;
    const JUMP_PRESSED: u16 = 1 << 7;

    const fn insert(&mut self, bit: u16) {
        self.0 |= bit;
    }

    const fn has(self, bit: u16) -> bool {
        (self.0 & bit) != 0
    }
}

/// Per-frame gameplay controls computed from [`GamepadState::update`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GamepadFrameOutput {
    /// Forward/back movement axis in `[-127, 127]` (`+127` = forward).
    pub forward_move: i8,
    /// Left/right strafe axis in `[-127, 127]` (`+127` = right).
    pub right_move: i8,
    /// Yaw look delta in degrees for this frame (positive = left, negative = right).
    pub yaw_delta_deg: f32,
    /// Pitch look delta in degrees for this frame (negative = up, positive = down).
    pub pitch_delta_deg: f32,
    /// Rising-edge weapon cycle from `LB` (prev) or `RB` (next).
    pub weapon_cycle: GamepadWeaponCycle,
    /// Held and rising-edge digital action flags.
    pub actions: GamepadActionFlags,
}

impl GamepadFrameOutput {
    /// Whether `RT` is held past [`TRIGGER_THRESHOLD`] (primary fire).
    pub(crate) const fn fire_held(&self) -> bool {
        self.actions.has(GamepadActionFlags::FIRE_HELD)
    }

    /// Whether `LT` is held past [`TRIGGER_THRESHOLD`] (zoom / alt).
    pub(crate) const fn zoom_held(&self) -> bool {
        self.actions.has(GamepadActionFlags::ZOOM_HELD)
    }

    /// Whether `A` is held (jump).
    pub(crate) const fn jump_held(&self) -> bool {
        self.actions.has(GamepadActionFlags::JUMP_HELD)
    }

    /// Whether `B` is held (crouch).
    pub(crate) const fn crouch_held(&self) -> bool {
        self.actions.has(GamepadActionFlags::CROUCH_HELD)
    }

    /// Whether `Back` is held (scoreboard).
    pub(crate) const fn scoreboard_held(&self) -> bool {
        self.actions.has(GamepadActionFlags::SCOREBOARD_HELD)
    }

    /// Whether `Start` was newly pressed this frame (ESC menu toggle).
    pub(crate) const fn menu_pressed(&self) -> bool {
        self.actions.has(GamepadActionFlags::MENU_PRESSED)
    }

    /// Whether `RT` crossed [`TRIGGER_THRESHOLD`] on a rising edge this frame.
    #[cfg(test)]
    pub(crate) const fn fire_pressed(&self) -> bool {
        self.actions.has(GamepadActionFlags::FIRE_PRESSED)
    }

    /// Whether `A` was newly pressed this frame.
    #[cfg(test)]
    pub(crate) const fn jump_pressed(&self) -> bool {
        self.actions.has(GamepadActionFlags::JUMP_PRESSED)
    }

    /// Compute vertical `UserCmd::up_move` contribution from `A` (jump) and `B` (crouch).
    pub(crate) fn up_move(&self, move_speed: i8) -> i8 {
        let speed = i16::from(move_speed).clamp(0, i16::from(MAX_MOVE_AXIS));
        let delta = i16::from(self.jump_held()) * speed - i16::from(self.crouch_held()) * speed;
        clamp_move_i8(delta)
    }
}

/// Stateful pure gamepad processor tracking previous buttons/triggers for clean edge detection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct GamepadState {
    axes: GamepadAxes,
    buttons: GamepadButtons,
    prev_buttons: GamepadButtons,
    prev_rt_active: bool,
}

impl GamepadState {
    /// Create a zeroed [`GamepadState`].
    pub(crate) const fn new() -> Self {
        Self {
            axes: GamepadAxes {
                left_x: 0.0,
                left_y: 0.0,
                right_x: 0.0,
                right_y: 0.0,
                left_trigger: 0.0,
                right_trigger: 0.0,
            },
            buttons: GamepadButtons::EMPTY,
            prev_buttons: GamepadButtons::EMPTY,
            prev_rt_active: false,
        }
    }

    /// Clear all axis/button history (e.g., on disconnect, disable, or `in_restart`).
    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    /// Step the gamepad state with new axes/buttons and produce this frame's controls.
    pub(crate) fn update(
        &mut self,
        axes: GamepadAxes,
        buttons: GamepadButtons,
        config: &GamepadConfig,
        dt_sec: f32,
    ) -> GamepadFrameOutput {
        if !config.enabled {
            self.reset();
            return GamepadFrameOutput::default();
        }

        let prev_buttons = self.buttons;
        let prev_rt_active = self.prev_rt_active;
        self.prev_buttons = prev_buttons;
        self.buttons = buttons;
        self.axes = axes;

        let threshold = config.effective_threshold();
        let dt = sanitize_finite(dt_sec, 0.0, 0.0, MAX_DT_SEC);

        let (lx, ly) = apply_radial_deadzone(axes.left_x, axes.left_y, threshold);
        let forward_move = normalized_to_move_i8(-ly * config.forward_scale);
        let right_move = normalized_to_move_i8(lx * config.side_scale);

        let (rx, ry) = apply_radial_deadzone(axes.right_x, axes.right_y, threshold);
        let yaw_delta_deg = sanitize_finite(-rx * config.yaw_speed * dt, 0.0, -360.0, 360.0);
        let pitch_delta_deg = sanitize_finite(ry * config.pitch_speed * dt, 0.0, -180.0, 180.0);

        let rt_active = sanitize_trigger(axes.right_trigger) >= TRIGGER_THRESHOLD;
        let lt_active = sanitize_trigger(axes.left_trigger) >= TRIGGER_THRESHOLD;
        self.prev_rt_active = rt_active;

        let lb_pressed = buttons.just_pressed(prev_buttons, GamepadButton::LeftShoulder);
        let rb_pressed = buttons.just_pressed(prev_buttons, GamepadButton::RightShoulder);
        let weapon_cycle = match (lb_pressed, rb_pressed) {
            (false, true) => GamepadWeaponCycle::Next,
            (true, false) => GamepadWeaponCycle::Prev,
            _ => GamepadWeaponCycle::None,
        };

        let mut actions = GamepadActionFlags::default();
        if rt_active {
            actions.insert(GamepadActionFlags::FIRE_HELD);
        }
        if lt_active {
            actions.insert(GamepadActionFlags::ZOOM_HELD);
        }
        if buttons.is_pressed(GamepadButton::A) {
            actions.insert(GamepadActionFlags::JUMP_HELD);
        }
        if buttons.is_pressed(GamepadButton::B) {
            actions.insert(GamepadActionFlags::CROUCH_HELD);
        }
        if buttons.is_pressed(GamepadButton::Back) {
            actions.insert(GamepadActionFlags::SCOREBOARD_HELD);
        }
        if buttons.just_pressed(prev_buttons, GamepadButton::Start) {
            actions.insert(GamepadActionFlags::MENU_PRESSED);
        }
        if rt_active && !prev_rt_active {
            actions.insert(GamepadActionFlags::FIRE_PRESSED);
        }
        if buttons.just_pressed(prev_buttons, GamepadButton::A) {
            actions.insert(GamepadActionFlags::JUMP_PRESSED);
        }

        GamepadFrameOutput {
            forward_move,
            right_move,
            yaw_delta_deg,
            pitch_delta_deg,
            weapon_cycle,
            actions,
        }
    }
}

/// Clamp `joy_threshold` into the safe operating range `[0.05, 0.75]`.
pub(crate) fn clamp_deadzone(threshold: f32) -> f32 {
    if threshold.is_finite() {
        threshold.clamp(MIN_DEADZONE, MAX_DEADZONE)
    } else {
        DEFAULT_DEADZONE
    }
}

/// Apply a single-axis deadzone with smooth linear rescaling from `[threshold, 1.0]` to `[0.0, 1.0]`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "axial deadzone helper provided alongside radial deadzone for single-axis inputs and tests"
    )
)]
pub(crate) fn apply_axial_deadzone(value: f32, threshold: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let t = clamp_deadzone(threshold);
    let mag = value.abs().min(1.0);
    if mag <= t {
        0.0
    } else {
        let scaled = ((mag - t) / (1.0 - t)).clamp(0.0, 1.0);
        scaled.copysign(value)
    }
}

/// Apply a 2D circular radial deadzone with smooth rescaling from `[threshold, 1.0]` to `[0.0, 1.0]`.
pub(crate) fn apply_radial_deadzone(x: f32, y: f32, threshold: f32) -> (f32, f32) {
    if !x.is_finite() || !y.is_finite() {
        return (0.0, 0.0);
    }
    let t = clamp_deadzone(threshold);
    let mag = x.hypot(y);
    if mag <= t {
        return (0.0, 0.0);
    }
    let scaled_mag = ((mag.min(1.0) - t) / (1.0 - t)).clamp(0.0, 1.0);
    let factor = scaled_mag / mag;
    (x * factor, y * factor)
}

/// Normalize a raw SDL2 stick axis (`-32768..=32767`) into `[-1.0, 1.0]`.
pub(crate) fn normalize_stick_axis(raw: i16) -> f32 {
    if raw < 0 {
        (f32::from(raw) / 32_768.0).clamp(-1.0, 0.0)
    } else {
        (f32::from(raw) / 32_767.0).clamp(0.0, 1.0)
    }
}

/// Normalize a raw SDL2 trigger axis (`0..=32767`) into `[0.0, 1.0]`.
pub(crate) fn normalize_trigger_axis(raw: i16) -> f32 {
    (f32::from(raw.max(0)) / 32_767.0).clamp(0.0, 1.0)
}

/// Whether gameplay input is currently free or captured by console/chat/menu/death.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GamepadInputMode {
    Gameplay,
    Captured,
}

/// Merge a frame's [`GamepadFrameOutput`] into an already-built keyboard/mouse [`UserCmd`].
///
/// No-op when `mode` is [`GamepadInputMode::Captured`].
pub(crate) fn merge_into_usercmd(
    cmd: &mut UserCmd,
    output: &GamepadFrameOutput,
    mode: GamepadInputMode,
) {
    if mode == GamepadInputMode::Captured {
        return;
    }
    cmd.forward_move = clamp_move_i8(i16::from(cmd.forward_move) + i16::from(output.forward_move));
    cmd.right_move = clamp_move_i8(i16::from(cmd.right_move) + i16::from(output.right_move));
    cmd.up_move = clamp_move_i8(i16::from(cmd.up_move) + i16::from(output.up_move(MAX_MOVE_AXIS)));
    if output.fire_held() {
        cmd.buttons |= BUTTON_ATTACK;
    }
}

fn sanitize_finite(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn sanitize_trigger(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "value is finite and clamped to -127.0..=127.0 before rounding to i8"
)]
fn normalized_to_move_i8(normalized: f32) -> i8 {
    if !normalized.is_finite() {
        return 0;
    }
    let scaled = (normalized * f32::from(MAX_MOVE_AXIS))
        .clamp(-f32::from(MAX_MOVE_AXIS), f32::from(MAX_MOVE_AXIS));
    scaled.round() as i8
}

fn clamp_move_i8(value: i16) -> i8 {
    let clamped = value.clamp(-i16::from(MAX_MOVE_AXIS), i16::from(MAX_MOVE_AXIS));
    i8::try_from(clamped).unwrap_or(0)
}

/// Live SDL2 `GameController` host managing subsystem init, hotplug, and per-frame polling.
///
/// Must be dropped before `SDL_Quit()` is invoked.
#[derive(Debug)]
pub(crate) struct SdlGamepadHost {
    subsystem_initialized: bool,
    controller: Option<*mut c_void>,
    controller_name: Option<String>,
    state: GamepadState,
}

impl SdlGamepadHost {
    /// Initialize SDL2's game controller subsystem and open `preferred_index` (or the first
    /// available game controller). Never fails on headless Linux or machines without controllers.
    pub(crate) fn init(preferred_index: i32) -> Self {
        // SAFETY: SDL_InitSubSystem takes a bitmask of SDL subsystem flags after SDL_Init.
        let rc = unsafe { SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER) };
        if rc != 0 {
            return Self::inactive();
        }
        let mut host = Self {
            subsystem_initialized: true,
            controller: None,
            controller_name: None,
            state: GamepadState::new(),
        };
        let _ = host.open_preferred_or_first(preferred_index);
        host
    }

    /// Construct an inactive host without touching SDL2 (used on init failure and in unit tests).
    pub(crate) const fn inactive() -> Self {
        Self {
            subsystem_initialized: false,
            controller: None,
            controller_name: None,
            state: GamepadState::new(),
        }
    }

    /// Currently opened game controller name, if any.
    pub(crate) fn controller_name(&self) -> Option<&str> {
        self.controller_name.as_deref()
    }

    /// Close any open controller and scan again for `preferred_index` or the first available pad.
    pub(crate) fn rescan(&mut self, preferred_index: i32) -> Option<&str> {
        self.close_current();
        if !self.subsystem_initialized {
            return None;
        }
        let _ = self.open_preferred_or_first(preferred_index);
        self.controller_name()
    }

    /// Handle an `SDL_CONTROLLERDEVICEADDED` hotplug event for `device_index`.
    ///
    /// Opens the controller if none is currently attached and returns its name on success.
    pub(crate) fn handle_device_added(&mut self, device_index: c_int) -> Option<&str> {
        if !self.subsystem_initialized || self.controller.is_some() {
            return None;
        }
        if self.try_open_index(device_index) {
            self.controller_name()
        } else {
            None
        }
    }

    /// Handle an `SDL_CONTROLLERDEVICEREMOVED` hotplug event.
    ///
    /// Closes the current handle if it is no longer attached and attempts to fall back to another
    /// connected game controller.
    pub(crate) fn handle_device_removed(&mut self, preferred_index: i32) -> bool {
        if !self.subsystem_initialized {
            return false;
        }
        let detached = self.controller.is_some_and(|ptr| !sdl_is_attached(ptr));
        if detached {
            self.close_current();
            let _ = self.open_preferred_or_first(preferred_index);
            return true;
        }
        false
    }

    /// Poll the currently attached controller (if enabled) and compute this frame's controls.
    pub(crate) fn poll(&mut self, config: &GamepadConfig, dt_sec: f32) -> GamepadFrameOutput {
        if !config.enabled || !self.subsystem_initialized {
            self.state.reset();
            return GamepadFrameOutput::default();
        }
        let Some(ptr) = self.controller else {
            self.state.reset();
            return GamepadFrameOutput::default();
        };
        if !sdl_is_attached(ptr) {
            self.close_current();
            return GamepadFrameOutput::default();
        }
        let axes = read_controller_axes(ptr);
        let buttons = read_controller_buttons(ptr);
        self.state.update(axes, buttons, config, dt_sec)
    }

    fn open_preferred_or_first(&mut self, preferred_index: i32) -> bool {
        // SAFETY: SDL_NumJoysticks is valid while SDL_INIT_GAMECONTROLLER is initialized.
        let count = unsafe { SDL_NumJoysticks() };
        if count <= 0 {
            return false;
        }
        if preferred_index >= 0 && preferred_index < count && self.try_open_index(preferred_index) {
            return true;
        }
        for idx in 0..count {
            if self.try_open_index(idx) {
                return true;
            }
        }
        false
    }

    fn try_open_index(&mut self, index: c_int) -> bool {
        if index < 0 {
            return false;
        }
        // SAFETY: SDL_IsGameController checks whether joystick `index` has a controller mapping.
        let is_controller = unsafe { SDL_IsGameController(index) };
        if is_controller == 0 {
            return false;
        }
        // SAFETY: SDL_GameControllerOpen returns either a valid controller pointer or NULL.
        let ptr = unsafe { SDL_GameControllerOpen(index) };
        if ptr.is_null() {
            return false;
        }
        self.controller = Some(ptr);
        self.controller_name = read_controller_name(ptr);
        self.state.reset();
        true
    }

    fn close_current(&mut self) {
        if let Some(ptr) = self.controller.take() {
            // SAFETY: `ptr` was returned by SDL_GameControllerOpen and has not been closed yet.
            unsafe { SDL_GameControllerClose(ptr) };
        }
        self.controller_name = None;
        self.state.reset();
    }
}

impl Drop for SdlGamepadHost {
    fn drop(&mut self) {
        self.close_current();
        if self.subsystem_initialized {
            // SAFETY: balances the successful SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER) call.
            unsafe { SDL_QuitSubSystem(SDL_INIT_GAMECONTROLLER) };
            self.subsystem_initialized = false;
        }
    }
}

fn sdl_is_attached(ptr: *mut c_void) -> bool {
    // SAFETY: `ptr` is a live SDL_GameController handle owned by SdlGamepadHost.
    unsafe { SDL_GameControllerGetAttached(ptr) != 0 }
}

fn sdl_read_axis(ptr: *mut c_void, axis: c_int) -> i16 {
    // SAFETY: `ptr` is a live SDL_GameController handle and `axis` is a valid SDL axis enum.
    unsafe { SDL_GameControllerGetAxis(ptr, axis) }
}

fn sdl_read_button(ptr: *mut c_void, button: c_int) -> bool {
    // SAFETY: `ptr` is a live SDL_GameController handle and `button` is a valid SDL button enum.
    unsafe { SDL_GameControllerGetButton(ptr, button) != 0 }
}

fn read_controller_name(ptr: *mut c_void) -> Option<String> {
    // SAFETY: `ptr` is a live SDL_GameController handle; SDL returns NULL or a NUL-terminated name.
    let name_ptr = unsafe { SDL_GameControllerName(ptr) };
    if name_ptr.is_null() {
        return None;
    }
    // SAFETY: `name_ptr` is non-null and points to a valid NUL-terminated C string managed by SDL.
    let cstr = unsafe { CStr::from_ptr(name_ptr) };
    Some(cstr.to_string_lossy().into_owned())
}

fn read_controller_axes(ptr: *mut c_void) -> GamepadAxes {
    GamepadAxes::from_raw_sdl(
        sdl_read_axis(ptr, SDL_CONTROLLER_AXIS_LEFTX),
        sdl_read_axis(ptr, SDL_CONTROLLER_AXIS_LEFTY),
        sdl_read_axis(ptr, SDL_CONTROLLER_AXIS_RIGHTX),
        sdl_read_axis(ptr, SDL_CONTROLLER_AXIS_RIGHTY),
        sdl_read_axis(ptr, SDL_CONTROLLER_AXIS_TRIGGERLEFT),
        sdl_read_axis(ptr, SDL_CONTROLLER_AXIS_TRIGGERRIGHT),
    )
}

fn read_controller_buttons(ptr: *mut c_void) -> GamepadButtons {
    let mut buttons = GamepadButtons::EMPTY;
    let mappings = [
        (SDL_CONTROLLER_BUTTON_A, GamepadButton::A),
        (SDL_CONTROLLER_BUTTON_B, GamepadButton::B),
        (SDL_CONTROLLER_BUTTON_X, GamepadButton::X),
        (SDL_CONTROLLER_BUTTON_Y, GamepadButton::Y),
        (SDL_CONTROLLER_BUTTON_BACK, GamepadButton::Back),
        (SDL_CONTROLLER_BUTTON_START, GamepadButton::Start),
        (
            SDL_CONTROLLER_BUTTON_LEFTSHOULDER,
            GamepadButton::LeftShoulder,
        ),
        (
            SDL_CONTROLLER_BUTTON_RIGHTSHOULDER,
            GamepadButton::RightShoulder,
        ),
        (SDL_CONTROLLER_BUTTON_DPAD_UP, GamepadButton::DpadUp),
        (SDL_CONTROLLER_BUTTON_DPAD_DOWN, GamepadButton::DpadDown),
        (SDL_CONTROLLER_BUTTON_DPAD_LEFT, GamepadButton::DpadLeft),
        (SDL_CONTROLLER_BUTTON_DPAD_RIGHT, GamepadButton::DpadRight),
    ];
    for (sdl_btn, btn) in mappings {
        if sdl_read_button(ptr, sdl_btn) {
            buttons.press(btn);
        }
    }
    buttons
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled_config() -> GamepadConfig {
        GamepadConfig {
            enabled: true,
            ..GamepadConfig::default()
        }
    }

    #[test]
    fn deadzone_threshold_clamps_to_valid_range_and_handles_non_finite() {
        assert!(
            (clamp_deadzone(0.0) - MIN_DEADZONE).abs() < 1e-6,
            "0.0 must clamp up to MIN_DEADZONE"
        );
        assert!(
            (clamp_deadzone(-0.5) - MIN_DEADZONE).abs() < 1e-6,
            "negative threshold must clamp up to MIN_DEADZONE"
        );
        assert!(
            (clamp_deadzone(0.95) - MAX_DEADZONE).abs() < 1e-6,
            "0.95 must clamp down to MAX_DEADZONE"
        );
        assert!(
            (clamp_deadzone(0.25) - 0.25).abs() < 1e-6,
            "in-range threshold must remain unchanged"
        );
        assert!(
            (clamp_deadzone(f32::NAN) - DEFAULT_DEADZONE).abs() < 1e-6,
            "NaN threshold must fall back to DEFAULT_DEADZONE"
        );
        assert!(
            (clamp_deadzone(f32::INFINITY) - DEFAULT_DEADZONE).abs() < 1e-6,
            "Inf threshold must fall back to DEFAULT_DEADZONE"
        );
    }

    #[test]
    fn axial_deadzone_smoothly_rescales_from_threshold_to_one() {
        let t = 0.20;
        assert_eq!(apply_axial_deadzone(0.0, t), 0.0);
        assert_eq!(apply_axial_deadzone(0.19, t), 0.0);
        assert_eq!(apply_axial_deadzone(-0.20, t), 0.0);

        // Midpoint of [0.20, 1.00] is 0.60 -> should rescale cleanly to 0.50.
        let mid_pos = apply_axial_deadzone(0.60, t);
        let mid_neg = apply_axial_deadzone(-0.60, t);
        assert!(
            (mid_pos - 0.5).abs() < 1e-5,
            "expected 0.5 at midpoint, got {mid_pos}"
        );
        assert!(
            (mid_neg + 0.5).abs() < 1e-5,
            "expected -0.5 at negative midpoint, got {mid_neg}"
        );

        assert!(
            (apply_axial_deadzone(1.0, t) - 1.0).abs() < 1e-6,
            "full positive axis must rescale to +1.0"
        );
        assert!(
            (apply_axial_deadzone(-1.0, t) + 1.0).abs() < 1e-6,
            "full negative axis must rescale to -1.0"
        );
        assert_eq!(apply_axial_deadzone(f32::NAN, t), 0.0);
    }

    #[test]
    fn radial_deadzone_is_circular_continuous_and_clamped_to_unit_circle() {
        let t = 0.20;
        // (0.14, 0.14) has radius ~0.198 <= 0.20 -> zeroed cleanly.
        assert_eq!(apply_radial_deadzone(0.14, 0.14, t), (0.0, 0.0));

        // Cardinal midpoint (0.60, 0.0) -> (0.50, 0.0).
        let (rx, ry) = apply_radial_deadzone(0.60, 0.0, t);
        assert!((rx - 0.5).abs() < 1e-5, "expected rx=0.5, got {rx}");
        assert!(ry.abs() < 1e-6, "expected ry=0.0, got {ry}");

        // Just past threshold produces tiny smooth output (no step jump).
        let (eps_x, _) = apply_radial_deadzone(0.208, 0.0, t);
        assert!(
            (eps_x - 0.01).abs() < 1e-4,
            "expected smooth onset ~0.01, got {eps_x}"
        );

        // Corner (1.0, 1.0) clamps radial magnitude to 1.0 while preserving 45-degree angle.
        let (dx, dy) = apply_radial_deadzone(1.0, 1.0, t);
        let mag = dx.hypot(dy);
        assert!((mag - 1.0).abs() < 1e-5, "expected unit mag, got {mag}");
        assert!((dx - dy).abs() < 1e-5, "expected equal diagonal components");

        assert_eq!(apply_radial_deadzone(f32::NAN, 0.5, t), (0.0, 0.0));
    }

    #[test]
    fn raw_sdl_normalization_maps_full_i16_extents_accurately() {
        let axes = GamepadAxes::from_raw_sdl(-32_768, 32_767, 0, -16_384, -100, 32_767);
        assert!(
            (axes.left_x + 1.0).abs() < 1e-6,
            "-32768 must normalize to -1.0"
        );
        assert!(
            (axes.left_y - 1.0).abs() < 1e-6,
            "32767 must normalize to +1.0"
        );
        assert_eq!(axes.right_x, 0.0);
        assert!(
            (axes.right_y + 0.5).abs() < 1e-6,
            "-16384 must normalize to -0.5"
        );
        assert_eq!(axes.left_trigger, 0.0);
        assert!(
            (axes.right_trigger - 1.0).abs() < 1e-6,
            "32767 trigger must normalize to 1.0"
        );
    }

    #[test]
    fn left_stick_maps_to_usercmd_forward_and_right_axes() {
        let mut state = GamepadState::new();
        let cfg = enabled_config();

        // Pushing left stick UP (negative Y in SDL2) yields +127 forward_move.
        let forward = state.update(
            GamepadAxes {
                left_y: -1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.016,
        );
        assert_eq!(forward.forward_move, 127);
        assert_eq!(forward.right_move, 0);

        // Pushing left stick DOWN yields -127 forward_move; RIGHT yields +127 right_move.
        let back_left = state.update(
            GamepadAxes {
                left_x: -1.0,
                left_y: 0.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.016,
        );
        assert_eq!(back_left.forward_move, 0);
        assert_eq!(back_left.right_move, -127);

        let down = state.update(
            GamepadAxes {
                left_y: 1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.016,
        );
        assert_eq!(down.forward_move, -127);

        // Negative forward_scale inverts forward/back; large scale clamps cleanly to [-127, 127].
        let inverted_cfg = GamepadConfig {
            forward_scale: -2.0,
            side_scale: 0.5,
            ..cfg
        };
        let scaled = state.update(
            GamepadAxes {
                left_x: 1.0,
                left_y: -1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &inverted_cfg,
            0.016,
        );
        assert_eq!(scaled.forward_move, -127);
        assert_eq!(scaled.right_move, 45);
    }

    #[test]
    fn right_stick_look_scales_linearly_with_dt_and_respects_sign_and_inversion() {
        let mut state = GamepadState::new();
        let cfg = GamepadConfig {
            enabled: true,
            threshold: 0.15,
            yaw_speed: 200.0,
            pitch_speed: 100.0,
            ..GamepadConfig::default()
        };

        // Right stick pushed fully RIGHT (+1.0) turns right (negative yaw in Q3A).
        let right_half_sec = state.update(
            GamepadAxes {
                right_x: 1.0,
                right_y: 0.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.1,
        );
        assert!(
            (right_half_sec.yaw_delta_deg + 20.0).abs() < 1e-4,
            "expected -20 deg yaw, got {}",
            right_half_sec.yaw_delta_deg
        );
        assert_eq!(right_half_sec.pitch_delta_deg, 0.0);

        // Right stick pushed fully UP (-1.0) looks up (negative pitch in Q3A).
        let look_up = state.update(
            GamepadAxes {
                right_x: 0.0,
                right_y: -1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.2,
        );
        assert!(
            (look_up.pitch_delta_deg + 20.0).abs() < 1e-4,
            "expected -20 deg pitch, got {}",
            look_up.pitch_delta_deg
        );

        // Negative j_pitch inverts vertical look; zero/NaN dt yields zero look delta.
        let inverted_pitch = GamepadConfig {
            pitch_speed: -100.0,
            ..cfg
        };
        let inv = state.update(
            GamepadAxes {
                right_y: -1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &inverted_pitch,
            0.1,
        );
        assert!(
            (inv.pitch_delta_deg - 10.0).abs() < 1e-4,
            "expected +10 deg inverted pitch, got {}",
            inv.pitch_delta_deg
        );

        let zero_dt = state.update(
            GamepadAxes {
                right_x: 1.0,
                right_y: 1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            f32::NAN,
        );
        assert_eq!(zero_dt.yaw_delta_deg, 0.0);
        assert_eq!(zero_dt.pitch_delta_deg, 0.0);
    }

    #[test]
    fn trigger_thresholds_drive_fire_zoom_and_rising_edge() {
        let mut state = GamepadState::new();
        let cfg = enabled_config();

        // Below threshold -> neither fire nor zoom active.
        let low = state.update(
            GamepadAxes {
                left_trigger: TRIGGER_THRESHOLD - 0.01,
                right_trigger: TRIGGER_THRESHOLD - 0.01,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.016,
        );
        assert!(!low.fire_held(), "RT below threshold must not fire");
        assert!(!low.fire_pressed(), "RT below threshold must not edge-fire");
        assert!(!low.zoom_held(), "LT below threshold must not zoom");

        // Crossing threshold -> fire held + rising edge, zoom held.
        let pulled = state.update(
            GamepadAxes {
                left_trigger: TRIGGER_THRESHOLD,
                right_trigger: 0.8,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.016,
        );
        assert!(pulled.fire_held(), "RT past threshold must fire");
        assert!(
            pulled.fire_pressed(),
            "RT first frame must report rising edge"
        );
        assert!(pulled.zoom_held(), "LT at threshold must zoom");

        // Still held next frame -> fire_held stays true, fire_pressed resets to false.
        let held = state.update(
            GamepadAxes {
                left_trigger: 0.9,
                right_trigger: 0.9,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY,
            &cfg,
            0.016,
        );
        assert!(held.fire_held(), "RT held must remain firing");
        assert!(
            !held.fire_pressed(),
            "RT held on consecutive frame must not re-fire rising edge"
        );
        assert!(held.zoom_held(), "LT held must remain zoomed");
    }

    #[test]
    fn button_edge_detection_and_held_actions_work_cleanly() {
        let mut state = GamepadState::new();
        let cfg = enabled_config();

        // Frame 1: Press Start, RB, A, Back.
        let pressed = GamepadButtons::EMPTY
            .with(GamepadButton::Start)
            .with(GamepadButton::RightShoulder)
            .with(GamepadButton::A)
            .with(GamepadButton::Back);
        let f1 = state.update(GamepadAxes::default(), pressed, &cfg, 0.016);
        assert!(f1.menu_pressed(), "Start press must trigger menu once");
        assert_eq!(f1.weapon_cycle, GamepadWeaponCycle::Next);
        assert!(f1.jump_held(), "A must hold jump");
        assert!(f1.jump_pressed(), "A press must trigger jump rising edge");
        assert!(!f1.crouch_held(), "B not pressed");
        assert!(f1.scoreboard_held(), "Back must hold scoreboard");
        assert_eq!(f1.up_move(127), 127);

        // Frame 2: Hold same buttons -> rising edges must NOT re-trigger.
        let f2 = state.update(GamepadAxes::default(), pressed, &cfg, 0.016);
        assert!(!f2.menu_pressed(), "held Start must not re-trigger menu");
        assert_eq!(f2.weapon_cycle, GamepadWeaponCycle::None);
        assert!(f2.jump_held(), "held A stays held");
        assert!(!f2.jump_pressed(), "held A must not re-trigger jump edge");
        assert!(f2.scoreboard_held(), "held Back stays held");

        // Frame 3: Release A/RB, press LB + B.
        let next_btns = GamepadButtons::EMPTY
            .with(GamepadButton::LeftShoulder)
            .with(GamepadButton::B);
        let f3 = state.update(GamepadAxes::default(), next_btns, &cfg, 0.016);
        assert_eq!(f3.weapon_cycle, GamepadWeaponCycle::Prev);
        assert!(f3.crouch_held(), "B must hold crouch");
        assert_eq!(f3.up_move(127), -127);

        // Frame 4: Simultaneous A+B cancels vertical move, simultaneous LB+RB cancels weapon cycle.
        let both = GamepadButtons::EMPTY
            .with(GamepadButton::A)
            .with(GamepadButton::B)
            .with(GamepadButton::RightShoulder);
        let f4 = state.update(GamepadAxes::default(), both, &cfg, 0.016);
        assert_eq!(f4.up_move(127), 0);
        // LB was already held in f3 while RB is newly pressed -> Next.
        assert_eq!(f4.weapon_cycle, GamepadWeaponCycle::Next);
    }

    #[test]
    fn disabled_config_outputs_idle_and_resets_edge_history() {
        let mut state = GamepadState::new();
        let enabled = enabled_config();
        let disabled = GamepadConfig::default();

        let _ = state.update(
            GamepadAxes {
                left_y: -1.0,
                right_trigger: 1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY.with(GamepadButton::Start),
            &enabled,
            0.016,
        );

        let off = state.update(
            GamepadAxes {
                left_y: -1.0,
                right_trigger: 1.0,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY.with(GamepadButton::Start),
            &disabled,
            0.016,
        );
        assert_eq!(off, GamepadFrameOutput::default());
    }

    #[test]
    fn merge_into_usercmd_combines_axes_clamps_and_respects_capture() {
        let mut state = GamepadState::new();
        let cfg = enabled_config();
        let out = state.update(
            GamepadAxes {
                left_x: 1.0,
                left_y: -1.0,
                right_trigger: 0.9,
                ..GamepadAxes::default()
            },
            GamepadButtons::EMPTY.with(GamepadButton::A),
            &cfg,
            0.016,
        );

        let mut cmd = UserCmd {
            forward_move: 64,
            right_move: -20,
            up_move: 0,
            buttons: 0,
            ..UserCmd::default()
        };
        merge_into_usercmd(&mut cmd, &out, GamepadInputMode::Gameplay);
        assert_eq!(cmd.forward_move, 127);
        assert_eq!(cmd.right_move, 70);
        assert_eq!(cmd.up_move, 127);
        assert_ne!(cmd.buttons & BUTTON_ATTACK, 0);

        // Captured input (console/menu open) leaves UserCmd completely untouched.
        let mut captured_cmd = UserCmd::default();
        merge_into_usercmd(&mut captured_cmd, &out, GamepadInputMode::Captured);
        assert_eq!(captured_cmd, UserCmd::default());
    }

    #[test]
    fn config_from_cvar_values_sanitizes_bounds_and_non_finite_values() {
        let cfg = GamepadConfig::from_cvar_values(1, 0.01, f32::NAN, 10.0, -9999.0, f32::INFINITY);
        assert!(cfg.enabled, "in_joystick=1 must enable gamepad");
        assert!(
            (cfg.threshold - MIN_DEADZONE).abs() < 1e-6,
            "threshold must clamp to MIN_DEADZONE"
        );
        assert!(
            (cfg.forward_scale - DEFAULT_FORWARD_SCALE).abs() < 1e-6,
            "NaN forward_scale must fall back to default"
        );
        assert!(
            (cfg.side_scale - MAX_SCALE_MAGNITUDE).abs() < 1e-6,
            "oversized side_scale must clamp to MAX_SCALE_MAGNITUDE"
        );
        assert!(
            (cfg.yaw_speed + MAX_LOOK_SPEED_DEG_PER_SEC).abs() < 1e-6,
            "negative huge yaw_speed must clamp to -MAX_LOOK_SPEED_DEG_PER_SEC"
        );
        assert!(
            (cfg.pitch_speed - DEFAULT_PITCH_SPEED).abs() < 1e-6,
            "Inf pitch_speed must fall back to default"
        );
    }

    #[test]
    fn console_registers_all_joystick_cvars_with_defaults() {
        let console = crate::console::ConsoleState::new();
        let cfg = GamepadConfig::from_cvar_values(
            console.cvar_int("in_joystick"),
            console.cvar_float("joy_threshold"),
            console.cvar_float("j_forward"),
            console.cvar_float("j_side"),
            console.cvar_float("j_yaw"),
            console.cvar_float("j_pitch"),
        );
        assert!(!cfg.enabled, "in_joystick must default to 0");
        assert!(
            (cfg.threshold - DEFAULT_DEADZONE).abs() < 1e-6,
            "joy_threshold must default to 0.15"
        );
        assert!(
            (cfg.forward_scale - DEFAULT_FORWARD_SCALE).abs() < 1e-6,
            "j_forward must default to 1.0"
        );
        assert!(
            (cfg.side_scale - DEFAULT_SIDE_SCALE).abs() < 1e-6,
            "j_side must default to 1.0"
        );
        assert!(
            (cfg.yaw_speed - DEFAULT_YAW_SPEED).abs() < 1e-6,
            "j_yaw must default to 180.0"
        );
        assert!(
            (cfg.pitch_speed - DEFAULT_PITCH_SPEED).abs() < 1e-6,
            "j_pitch must default to 140.0"
        );
    }

    #[test]
    fn inactive_sdl_gamepad_host_polls_idle_and_drops_safely() {
        let mut host = SdlGamepadHost::inactive();
        assert!(host.controller_name().is_none(), "inactive host has no pad");
        assert_eq!(
            host.poll(&enabled_config(), 0.016),
            GamepadFrameOutput::default()
        );
        assert!(
            host.handle_device_added(0).is_none(),
            "inactive host must ignore device-added events"
        );
        assert!(
            !host.handle_device_removed(0),
            "inactive host must report no device removed"
        );
        assert!(
            host.rescan(0).is_none(),
            "inactive host rescan must remain empty"
        );
    }
}
