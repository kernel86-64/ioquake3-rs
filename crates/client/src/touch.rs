//! Multi-touch input controller and translucent virtual controls overlay for Android / touchscreens.
//!
//! Provides two operating modes:
//! - [`TouchInputMode::MenuUi`]: maps single-finger touch down / drag / release to virtual cursor
//!   coordinates and left-click so `vm/ui.qvm` menus are directly tappable.
//! - [`TouchInputMode::Gameplay`]: 4-finger claw layout for both phones and tablets —
//!   left-index **FIRE** (top-left), right-index **JUMP** & **WEAP** (top-right),
//!   left-thumb virtual movement stick (`x < 0.44`, `y >= 0.40`), unobstructed right-thumb
//!   look zone (`x >= 0.44` outside buttons), and top-center **ESC** / **CON** utility buttons.

use ioq3_game::bg_pmove::BUTTON_ATTACK;
use ioq3_qcommon::msg::UserCmd;
use ioq3_renderer::{QHandle, RefExport};

use crate::console_font::{SMALLCHAR_HEIGHT, SMALLCHAR_WIDTH, glyph_uv};

/// Maximum Quake III `UserCmd` movement axis magnitude (`[-127, 127]`).
const MAX_MOVE_AXIS: f32 = 127.0;
/// Normalized radius of full virtual thumbstick deflection.
const STICK_MAX_RADIUS: f32 = 0.12;
/// Normalized deadzone fraction (`0.0..1.0`) for virtual thumbstick.
const STICK_DEADZONE: f32 = 0.08;
/// Horizontal split between the left movement zone and right look zone.
const MOVE_ZONE_MAX_X: f32 = 0.44;
/// Minimum normalized Y coordinate for the left movement zone (leaves top-left clear for FIRE).
const MOVE_ZONE_MIN_Y: f32 = 0.40;
/// Default resting center for the virtual thumbstick indicator when idle.
const STICK_IDLE_CENTER: (f32, f32) = (0.16, 0.74);
/// Default yaw degrees per full-screen horizontal drag at sensitivity 5.0.
const TOUCH_LOOK_YAW_DEG_PER_SCREEN: f32 = 240.0;
/// Default pitch degrees per full-screen vertical drag at sensitivity 5.0.
const TOUCH_LOOK_PITCH_DEG_PER_SCREEN: f32 = 150.0;

const TOUCH_BTN_FIRE_BIT: u8 = 1 << 0;
const TOUCH_BTN_JUMP_BIT: u8 = 1 << 1;

const TOUCH_EDGE_NEXT_WEAPON_BIT: u8 = 1 << 0;
const TOUCH_EDGE_MENU_BIT: u8 = 1 << 1;
const TOUCH_EDGE_CONSOLE_BIT: u8 = 1 << 2;
const TOUCH_EDGE_GAMEPLAY_TAP_BIT: u8 = 1 << 3;

/// Normalized top-right rectangle for the visible **CLOSE** button drawn over the open console.
pub(crate) const CONSOLE_CLOSE_RECT: TouchRect = TouchRect {
    x: 0.84,
    y: 0.02,
    w: 0.14,
    h: 0.09,
};

/// Normalized screen rectangle (`0.0..=1.0` in both axes, origin at top-left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TouchRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl TouchRect {
    /// Returns `true` when normalized point `(px, py)` lies inside this rectangle.
    #[must_use]
    pub(crate) fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    /// Center point `(cx, cy)` of this normalized rectangle.
    #[must_use]
    pub(crate) fn center(self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// On-screen virtual action buttons active during gameplay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TouchButton {
    Fire,
    Jump,
    NextWeapon,
    Menu,
    Console,
}

/// Target device form factor for virtual touch button placement.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TouchHudLayout {
    /// Tablet layout: FIRE / WEAP / JUMP sit slightly lower (`y = 0.14`) on taller displays.
    #[default]
    Tablet,
    /// Phone layout: FIRE / WEAP / JUMP align flush with ESC / CON along the top edge (`y = 0.02`).
    Phone,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ButtonVisualState {
    Idle,
    Pressed,
}

impl TouchButton {
    /// All touch buttons in hit-test order.
    pub(crate) const ALL: [Self; 5] = [
        Self::Fire,
        Self::Jump,
        Self::NextWeapon,
        Self::Menu,
        Self::Console,
    ];

    /// Normalized screen rectangle for this button (4-finger claw layout for phones and tablets).
    ///
    /// On phones ([`TouchHudLayout::Phone`]), **FIRE**, **WEAP**, and **JUMP** are aligned flush
    /// with the top edge of **ESC** and **CON** (`y = 0.02`) so index fingers sit comfortably
    /// along the top bezel without cramping the smaller screen. On tablets, they sit slightly
    /// lower (`y = 0.14`) for natural ergonomics on taller displays.
    #[must_use]
    pub(crate) const fn rect(self, layout: TouchHudLayout) -> TouchRect {
        let claw_top_y = match layout {
            TouchHudLayout::Phone => 0.02,
            TouchHudLayout::Tablet => 0.14,
        };
        match self {
            // Left index finger: top-left primary fire trigger.
            Self::Fire => TouchRect {
                x: 0.03,
                y: claw_top_y,
                w: 0.16,
                h: 0.22,
            },
            // Right index finger: top-right jump / bunny-hop button, symmetric to FIRE.
            Self::Jump => TouchRect {
                x: 0.81,
                y: claw_top_y,
                w: 0.16,
                h: 0.22,
            },
            // Right index finger: quick weapon switch next to JUMP.
            Self::NextWeapon => TouchRect {
                x: 0.66,
                y: claw_top_y,
                w: 0.13,
                h: 0.15,
            },
            // Top-center utility buttons so index fingers never misfire them during combat.
            Self::Menu => TouchRect {
                x: 0.39,
                y: 0.02,
                w: 0.10,
                h: 0.09,
            },
            Self::Console => TouchRect {
                x: 0.51,
                y: 0.02,
                w: 0.10,
                h: 0.09,
            },
        }
    }

    /// Short uppercase label drawn inside the button on the touch overlay.
    #[must_use]
    const fn label(self) -> &'static str {
        match self {
            Self::Fire => "FIRE",
            Self::Jump => "JUMP",
            Self::NextWeapon => "WEAP",
            Self::Menu => "ESC",
            Self::Console => "CON",
        }
    }

    /// Base RGBA tint for the button fill when idle vs. pressed.
    #[must_use]
    const fn fill_color(self, state: ButtonVisualState) -> [f32; 4] {
        let alpha = match state {
            ButtonVisualState::Pressed => 0.55,
            ButtonVisualState::Idle => 0.24,
        };
        match self {
            Self::Fire => [0.95, 0.28, 0.20, alpha],
            Self::Jump => [0.22, 0.76, 0.92, alpha],
            Self::NextWeapon => [0.95, 0.76, 0.22, alpha],
            Self::Menu | Self::Console => [0.30, 0.34, 0.40, alpha],
        }
    }
}

/// Active input mode routing touch events either to UI menus or to 3D gameplay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TouchInputMode {
    MenuUi,
    Gameplay,
}

/// Synthetic pointer event emitted in [`TouchInputMode::MenuUi`] to drive `vm/ui.qvm`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TouchUiEvent {
    Press { x: f32, y: f32 },
    Move { x: f32, y: f32 },
    Release { x: f32, y: f32 },
}

/// Per-frame gameplay output sampled from [`TouchController`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TouchFrameOutput {
    /// Analog forward/backward movement in `-127..=127`.
    pub forward_move: i8,
    /// Analog right/left strafe movement in `-127..=127`.
    pub right_move: i8,
    /// Accumulated normalized horizontal look drag delta since the previous frame.
    pub look_dx: f32,
    /// Accumulated normalized vertical look drag delta since the previous frame.
    pub look_dy: f32,
    buttons_held: u8,
    edges_pressed: u8,
}

impl TouchFrameOutput {
    /// Returns `true` while a finger is holding the **FIRE** button.
    #[must_use]
    pub(crate) const fn fire_held(&self) -> bool {
        self.buttons_held & TOUCH_BTN_FIRE_BIT != 0
    }

    /// Returns `true` while a finger is holding the **JUMP** button.
    #[must_use]
    pub(crate) const fn jump_held(&self) -> bool {
        self.buttons_held & TOUCH_BTN_JUMP_BIT != 0
    }

    /// Returns `true` on the frame **NEXT WEAPON** was tapped.
    #[must_use]
    pub(crate) const fn next_weapon_pressed(&self) -> bool {
        self.edges_pressed & TOUCH_EDGE_NEXT_WEAPON_BIT != 0
    }

    /// Returns `true` on the frame **MENU/ESC** was tapped.
    #[must_use]
    pub(crate) const fn menu_pressed(&self) -> bool {
        self.edges_pressed & TOUCH_EDGE_MENU_BIT != 0
    }

    /// Returns `true` on the frame **CONSOLE** was tapped.
    #[must_use]
    pub(crate) const fn console_pressed(&self) -> bool {
        self.edges_pressed & TOUCH_EDGE_CONSOLE_BIT != 0
    }

    /// Returns `true` on any frame a finger touched down in gameplay (outside Menu/Console),
    /// even if the tap was released within the same frame (used for responsive tap-to-respawn).
    #[must_use]
    pub(crate) const fn gameplay_tap_pressed(&self) -> bool {
        self.edges_pressed & TOUCH_EDGE_GAMEPLAY_TAP_BIT != 0
    }

    /// Convert normalized look drag deltas into `(yaw_delta_deg, pitch_delta_deg)`.
    #[must_use]
    pub(crate) fn look_deltas_deg(&self, sensitivity: f32) -> (f32, f32) {
        let scale = if sensitivity.is_finite() && sensitivity > 0.0 {
            sensitivity / 5.0
        } else {
            1.0
        };
        let yaw_delta = -self.look_dx * TOUCH_LOOK_YAW_DEG_PER_SCREEN * scale;
        let pitch_delta = self.look_dy * TOUCH_LOOK_PITCH_DEG_PER_SCREEN * scale;
        (yaw_delta, pitch_delta)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FingerRole {
    MenuPointer,
    MoveStick {
        origin_x: f32,
        origin_y: f32,
    },
    Look {
        last_x: f32,
        last_y: f32,
    },
    Button {
        button: TouchButton,
        last_x: f32,
        last_y: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActiveFinger {
    id: i64,
    x: f32,
    y: f32,
    role: FingerRole,
}

/// Pure-Rust multi-touch input state machine.
#[derive(Clone, Debug, Default)]
pub(crate) struct TouchController {
    fingers: Vec<ActiveFinger>,
    ever_used: bool,
    layout: TouchHudLayout,
    pending_look_dx: f32,
    pending_look_dy: f32,
    pending_edges: u8,
}

impl TouchController {
    /// Create a fresh touch controller with no active touches, selecting phone vs. tablet
    /// button placement from `IOQ3_IS_TABLET` (`0` = phone, `1` or unset = tablet).
    #[must_use]
    pub(crate) fn new() -> Self {
        let layout = if std::env::var("IOQ3_IS_TABLET")
            .is_ok_and(|v| v == "0" || v.eq_ignore_ascii_case("false"))
        {
            TouchHudLayout::Phone
        } else {
            TouchHudLayout::Tablet
        };
        Self::with_layout(layout)
    }

    /// Create a fresh touch controller with an explicit phone vs. tablet HUD layout.
    #[must_use]
    pub(crate) fn with_layout(layout: TouchHudLayout) -> Self {
        Self {
            layout,
            ..Self::default()
        }
    }

    /// Active phone vs. tablet HUD button layout.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn layout(&self) -> TouchHudLayout {
        self.layout
    }

    /// Normalized screen rectangle for `button` under the active device layout.
    #[must_use]
    pub(crate) const fn button_rect(&self, button: TouchButton) -> TouchRect {
        button.rect(self.layout)
    }

    /// Returns `true` if touch controls should be drawn on screen.
    #[must_use]
    pub(crate) const fn should_draw_overlay(&self) -> bool {
        self.ever_used || cfg!(any(target_os = "android", target_os = "ios"))
    }

    /// Number of currently tracked active fingers.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn active_finger_count(&self) -> usize {
        self.fingers.len()
    }

    /// Release all tracked gameplay fingers (e.g. when entering menu or console).
    pub(crate) fn clear_gameplay_touches(&mut self) {
        self.fingers
            .retain(|f| matches!(f.role, FingerRole::MenuPointer));
        self.pending_look_dx = 0.0;
        self.pending_look_dy = 0.0;
    }

    /// Handle an `SDL_FINGERDOWN` event with normalized coordinates in `0.0..=1.0`.
    pub(crate) fn on_finger_down(
        &mut self,
        finger_id: i64,
        raw_x: f32,
        raw_y: f32,
        mode: TouchInputMode,
    ) -> Option<TouchUiEvent> {
        self.ever_used = true;
        let x = sanitize_unit(raw_x);
        let y = sanitize_unit(raw_y);
        // Drop any stale entry for the same finger id.
        self.fingers.retain(|f| f.id != finger_id);

        match mode {
            TouchInputMode::MenuUi => {
                if self
                    .fingers
                    .iter()
                    .any(|f| matches!(f.role, FingerRole::MenuPointer))
                {
                    return None;
                }
                self.fingers.push(ActiveFinger {
                    id: finger_id,
                    x,
                    y,
                    role: FingerRole::MenuPointer,
                });
                Some(TouchUiEvent::Press { x, y })
            }
            TouchInputMode::Gameplay => {
                if let Some(button) = hit_test_button(x, y, self.layout) {
                    self.record_button_edge(button);
                    if !matches!(button, TouchButton::Menu | TouchButton::Console) {
                        self.pending_edges |= TOUCH_EDGE_GAMEPLAY_TAP_BIT;
                    }
                    self.fingers.push(ActiveFinger {
                        id: finger_id,
                        x,
                        y,
                        role: FingerRole::Button {
                            button,
                            last_x: x,
                            last_y: y,
                        },
                    });
                    return None;
                }
                self.pending_edges |= TOUCH_EDGE_GAMEPLAY_TAP_BIT;
                if x < MOVE_ZONE_MAX_X
                    && y > MOVE_ZONE_MIN_Y
                    && !self
                        .fingers
                        .iter()
                        .any(|f| matches!(f.role, FingerRole::MoveStick { .. }))
                {
                    self.fingers.push(ActiveFinger {
                        id: finger_id,
                        x,
                        y,
                        role: FingerRole::MoveStick {
                            origin_x: x,
                            origin_y: y,
                        },
                    });
                    return None;
                }
                if x >= MOVE_ZONE_MAX_X
                    && !self
                        .fingers
                        .iter()
                        .any(|f| matches!(f.role, FingerRole::Look { .. }))
                {
                    self.fingers.push(ActiveFinger {
                        id: finger_id,
                        x,
                        y,
                        role: FingerRole::Look {
                            last_x: x,
                            last_y: y,
                        },
                    });
                }
                None
            }
        }
    }

    /// Handle an `SDL_FINGERMOTION` event with normalized coordinates in `0.0..=1.0`.
    pub(crate) fn on_finger_motion(
        &mut self,
        finger_id: i64,
        raw_x: f32,
        raw_y: f32,
    ) -> Option<TouchUiEvent> {
        self.ever_used = true;
        let x = sanitize_unit(raw_x);
        let y = sanitize_unit(raw_y);
        let has_dedicated_look = self
            .fingers
            .iter()
            .any(|f| matches!(f.role, FingerRole::Look { .. }));
        let finger = self.fingers.iter_mut().find(|f| f.id == finger_id)?;
        finger.x = x;
        finger.y = y;
        match &mut finger.role {
            FingerRole::MenuPointer => Some(TouchUiEvent::Move { x, y }),
            FingerRole::Look { last_x, last_y } => {
                self.pending_look_dx += x - *last_x;
                self.pending_look_dy += y - *last_y;
                *last_x = x;
                *last_y = y;
                None
            }
            FingerRole::Button {
                button: TouchButton::Fire,
                last_x,
                last_y,
            } => {
                // Fallback aim-while-firing when no dedicated right-thumb Look finger is active;
                // in 4-finger claw mode, keep left-index jitter from fighting right-thumb aim.
                if !has_dedicated_look {
                    self.pending_look_dx += x - *last_x;
                    self.pending_look_dy += y - *last_y;
                }
                *last_x = x;
                *last_y = y;
                None
            }
            FingerRole::MoveStick { .. } | FingerRole::Button { .. } => None,
        }
    }

    /// Handle an `SDL_FINGERUP` event with normalized coordinates in `0.0..=1.0`.
    pub(crate) fn on_finger_up(
        &mut self,
        finger_id: i64,
        raw_x: f32,
        raw_y: f32,
    ) -> Option<TouchUiEvent> {
        let x = sanitize_unit(raw_x);
        let y = sanitize_unit(raw_y);
        let pos = self.fingers.iter().position(|f| f.id == finger_id)?;
        let removed = self.fingers.swap_remove(pos);
        if matches!(removed.role, FingerRole::MenuPointer) {
            Some(TouchUiEvent::Release { x, y })
        } else {
            None
        }
    }

    /// Sample and drain per-frame gameplay touch outputs (analog stick, look deltas, buttons).
    pub(crate) fn take_frame_output(&mut self) -> TouchFrameOutput {
        let (forward_move, right_move) = self.stick_axes();
        let mut buttons_held = 0_u8;
        for finger in &self.fingers {
            match finger.role {
                FingerRole::Button {
                    button: TouchButton::Fire,
                    ..
                } => buttons_held |= TOUCH_BTN_FIRE_BIT,
                FingerRole::Button {
                    button: TouchButton::Jump,
                    ..
                } => buttons_held |= TOUCH_BTN_JUMP_BIT,
                _ => {}
            }
        }
        let output = TouchFrameOutput {
            forward_move,
            right_move,
            look_dx: self.pending_look_dx,
            look_dy: self.pending_look_dy,
            buttons_held,
            edges_pressed: self.pending_edges,
        };
        self.pending_look_dx = 0.0;
        self.pending_look_dy = 0.0;
        self.pending_edges = 0;
        output
    }

    fn record_button_edge(&mut self, button: TouchButton) {
        match button {
            TouchButton::NextWeapon => self.pending_edges |= TOUCH_EDGE_NEXT_WEAPON_BIT,
            TouchButton::Menu => self.pending_edges |= TOUCH_EDGE_MENU_BIT,
            TouchButton::Console => self.pending_edges |= TOUCH_EDGE_CONSOLE_BIT,
            TouchButton::Fire | TouchButton::Jump => {}
        }
    }

    fn stick_axes(&self) -> (i8, i8) {
        let Some(finger) = self
            .fingers
            .iter()
            .find(|f| matches!(f.role, FingerRole::MoveStick { .. }))
        else {
            return (0, 0);
        };
        let FingerRole::MoveStick { origin_x, origin_y } = finger.role else {
            return (0, 0);
        };
        let norm_x = (finger.x - origin_x) / STICK_MAX_RADIUS;
        let norm_y = (finger.y - origin_y) / STICK_MAX_RADIUS;
        let mag = norm_x.hypot(norm_y);
        if mag <= STICK_DEADZONE || !mag.is_finite() {
            return (0, 0);
        }
        let clamped_mag = mag.min(1.0);
        let scaled = (clamped_mag - STICK_DEADZONE) / (1.0 - STICK_DEADZONE);
        let dir_x = norm_x / mag;
        let dir_y = norm_y / mag;
        let right = f32_to_move_axis(dir_x * scaled * MAX_MOVE_AXIS);
        // Screen Y grows downward; dragging up (negative dy) moves forward (+127).
        let forward = f32_to_move_axis(-dir_y * scaled * MAX_MOVE_AXIS);
        (forward, right)
    }

    fn active_stick_visual(&self) -> ((f32, f32), (f32, f32), bool) {
        for finger in &self.fingers {
            if let FingerRole::MoveStick { origin_x, origin_y } = finger.role {
                let dx = finger.x - origin_x;
                let dy = finger.y - origin_y;
                let dist = dx.hypot(dy);
                let knob = if dist > STICK_MAX_RADIUS {
                    let scale = STICK_MAX_RADIUS / dist;
                    (origin_x + dx * scale, origin_y + dy * scale)
                } else {
                    (finger.x, finger.y)
                };
                return ((origin_x, origin_y), knob, true);
            }
        }
        (STICK_IDLE_CENTER, STICK_IDLE_CENTER, false)
    }

    fn is_button_pressed(&self, button: TouchButton) -> bool {
        self.fingers.iter().any(|f| {
            matches!(
                f.role,
                FingerRole::Button { button: b, .. } if b == button
            )
        })
    }
}

/// Merge analog touch movement, jump, and fire into a Quake III [`UserCmd`].
pub(crate) fn merge_touch_into_usercmd(cmd: &mut UserCmd, touch: &TouchFrameOutput) {
    cmd.forward_move = clamp_move_i8(i16::from(cmd.forward_move) + i16::from(touch.forward_move));
    cmd.right_move = clamp_move_i8(i16::from(cmd.right_move) + i16::from(touch.right_move));
    if touch.jump_held() {
        cmd.up_move = 127;
    }
    if touch.fire_held() {
        cmd.buttons |= BUTTON_ATTACK;
    }
}

/// Draw translucent virtual touch controls over the active 2D HUD.
///
/// Only renders when touch input has been used or on `target_os = "android"`.
pub(crate) fn draw_touch_overlay<R: RefExport>(
    renderer: &mut R,
    controller: &TouchController,
    white_shader: QHandle,
    font_shader: QHandle,
    screen_width: i32,
    screen_height: i32,
) {
    if !controller.should_draw_overlay() || screen_width <= 0 || screen_height <= 0 {
        return;
    }
    let sw = dim_to_f32(screen_width);
    let sh = dim_to_f32(screen_height);
    let ui_scale = (sh / 480.0).clamp(1.0, 3.5);
    let border_thickness = (2.0 * ui_scale).round();

    // 1. Virtual left thumbstick base + knob.
    let (stick_origin, stick_knob, stick_active) = controller.active_stick_visual();
    let base_r = STICK_MAX_RADIUS * sw.min(sh);
    let knob_r = base_r * 0.42;
    let base_center = (stick_origin.0 * sw, stick_origin.1 * sh);
    let knob_center = (stick_knob.0 * sw, stick_knob.1 * sh);

    let base_alpha = if stick_active { 0.28 } else { 0.14 };
    draw_bordered_rect(
        renderer,
        white_shader,
        TouchRect {
            x: base_center.0 - base_r,
            y: base_center.1 - base_r,
            w: base_r * 2.0,
            h: base_r * 2.0,
        },
        [0.85, 0.90, 0.95, base_alpha],
        [1.0, 1.0, 1.0, base_alpha + 0.18],
        border_thickness,
    );
    let knob_alpha = if stick_active { 0.65 } else { 0.30 };
    draw_bordered_rect(
        renderer,
        white_shader,
        TouchRect {
            x: knob_center.0 - knob_r,
            y: knob_center.1 - knob_r,
            w: knob_r * 2.0,
            h: knob_r * 2.0,
        },
        [1.0, 1.0, 1.0, knob_alpha],
        [1.0, 1.0, 1.0, (knob_alpha + 0.20).min(1.0)],
        border_thickness,
    );

    // 2. Action buttons (FIRE, JUMP, WEAP, ESC, CON).
    for button in TouchButton::ALL {
        let rect = controller.button_rect(button);
        let visual = if controller.is_button_pressed(button) {
            ButtonVisualState::Pressed
        } else {
            ButtonVisualState::Idle
        };
        let fill = button.fill_color(visual);
        let (border_alpha, label_alpha) = match visual {
            ButtonVisualState::Pressed => (0.85, 0.98),
            ButtonVisualState::Idle => (0.42, 0.78),
        };
        let border = [1.0, 1.0, 1.0, border_alpha];
        let px_rect = TouchRect {
            x: rect.x * sw,
            y: rect.y * sh,
            w: rect.w * sw,
            h: rect.h * sh,
        };
        draw_bordered_rect(
            renderer,
            white_shader,
            px_rect,
            fill,
            border,
            border_thickness,
        );
        let (cx, cy) = px_rect.center();
        draw_centered_label(
            renderer,
            font_shader,
            button.label(),
            cx,
            cy,
            label_alpha,
            ui_scale,
        );
    }

    renderer.set_color(None);
}

/// Draw a clearly visible **CLOSE** button in the top-right corner when the drop-down console
/// is open on touch devices so users can always dismiss the console even after hiding the soft
/// keyboard.
pub(crate) fn draw_console_close_button<R: RefExport>(
    renderer: &mut R,
    controller: &TouchController,
    white_shader: QHandle,
    font_shader: QHandle,
    screen_width: i32,
    screen_height: i32,
) {
    if !controller.should_draw_overlay() || screen_width <= 0 || screen_height <= 0 {
        return;
    }
    let sw = dim_to_f32(screen_width);
    let sh = dim_to_f32(screen_height);
    let ui_scale = (sh / 480.0).clamp(1.0, 3.5);
    let border_thickness = (2.0 * ui_scale).round();
    let px_rect = TouchRect {
        x: CONSOLE_CLOSE_RECT.x * sw,
        y: CONSOLE_CLOSE_RECT.y * sh,
        w: CONSOLE_CLOSE_RECT.w * sw,
        h: CONSOLE_CLOSE_RECT.h * sh,
    };
    draw_bordered_rect(
        renderer,
        white_shader,
        px_rect,
        [0.85, 0.20, 0.18, 0.78],
        [1.0, 1.0, 1.0, 0.92],
        border_thickness,
    );
    let (cx, cy) = px_rect.center();
    draw_centered_label(renderer, font_shader, "CLOSE", cx, cy, 0.98, ui_scale);
    renderer.set_color(None);
}

/// Smoothed per-frame CPU/GPU timing and renderer draw statistics for `r_perfOverlay 1`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PerfOverlayMetrics {
    pub fps: f32,
    pub frame_ms: f32,
    pub sim_ms: f32,
    pub ui_ms: f32,
    pub sv_ms: f32,
    pub game_ms: f32,
    pub aud_ms: f32,
    pub render_ms: f32,
    pub swap_ms: f32,
    pub draw_calls: usize,
    pub draw_surfs: usize,
    pub triangles: usize,
    pub cmds_2d: usize,
    pub width: i32,
    pub height: i32,
}

impl PerfOverlayMetrics {
    /// Update smoothed timings with exponential moving average (`alpha = 0.15`).
    #[expect(
        clippy::too_many_arguments,
        reason = "perf overlay aggregates per-phase millisecond counters in one EMA update"
    )]
    pub(crate) fn update_ema(
        &mut self,
        fps: f32,
        frame_ms: f32,
        sim_ms: f32,
        ui_ms: f32,
        sv_ms: f32,
        game_ms: f32,
        aud_ms: f32,
        render_ms: f32,
        swap_ms: f32,
    ) {
        const ALPHA: f32 = 0.15;
        if self.frame_ms <= 0.0 {
            self.fps = fps;
            self.frame_ms = frame_ms;
            self.sim_ms = sim_ms;
            self.ui_ms = ui_ms;
            self.sv_ms = sv_ms;
            self.game_ms = game_ms;
            self.aud_ms = aud_ms;
            self.render_ms = render_ms;
            self.swap_ms = swap_ms;
        } else {
            self.fps += (fps - self.fps) * ALPHA;
            self.frame_ms += (frame_ms - self.frame_ms) * ALPHA;
            self.sim_ms += (sim_ms - self.sim_ms) * ALPHA;
            self.ui_ms += (ui_ms - self.ui_ms) * ALPHA;
            self.sv_ms += (sv_ms - self.sv_ms) * ALPHA;
            self.game_ms += (game_ms - self.game_ms) * ALPHA;
            self.aud_ms += (aud_ms - self.aud_ms) * ALPHA;
            self.render_ms += (render_ms - self.render_ms) * ALPHA;
            self.swap_ms += (swap_ms - self.swap_ms) * ALPHA;
        }
    }
}

/// Draw a compact, high-contrast performance diagnostics overlay (`r_perfOverlay 1`).
///
/// Positioned in the top-left corner above the 4-finger claw **FIRE** trigger so it remains
/// unobstructed during live mobile and desktop profiling.
pub(crate) fn draw_perf_overlay<R: RefExport>(
    renderer: &mut R,
    metrics: &PerfOverlayMetrics,
    white_shader: QHandle,
    font_shader: QHandle,
    screen_width: i32,
    screen_height: i32,
) {
    if screen_width <= 0 || screen_height <= 0 {
        return;
    }
    let sw = dim_to_f32(screen_width);
    let sh = dim_to_f32(screen_height);
    let ui_scale = (sh / 640.0).clamp(1.0, 2.5);
    let cw = SMALLCHAR_WIDTH * ui_scale;
    let ch = SMALLCHAR_HEIGHT * ui_scale;
    let pad = 6.0 * ui_scale;
    let line_h = ch + 3.0 * ui_scale;

    let lines = [
        format!("FPS:{:5.1}  FRAME:{:5.1}ms", metrics.fps, metrics.frame_ms),
        format!(
            "SIM:{:4.1}  REND:{:4.1}  SWAP:{:4.1}",
            metrics.sim_ms, metrics.render_ms, metrics.swap_ms
        ),
        format!(
            "UI:{:4.1} SV:{:4.1} GM:{:4.1} AUD:{:4.1}",
            metrics.ui_ms, metrics.sv_ms, metrics.game_ms, metrics.aud_ms
        ),
        format!(
            "DRAW:{:<4} SURF:{:<4} TRI:{}",
            metrics.draw_calls, metrics.draw_surfs, metrics.triangles
        ),
        format!(
            "RES:{}x{}  2D:{}",
            metrics.width, metrics.height, metrics.cmds_2d
        ),
    ];

    let max_cols = lines.iter().map(String::len).max().unwrap_or(20);
    let box_w = f32::from(u16::try_from(max_cols).unwrap_or(20)) * cw + pad * 2.0;
    let box_h = f32::from(u16::try_from(lines.len()).unwrap_or(4)) * line_h + pad * 1.6;
    let origin_x = (sw * 0.015).max(8.0);
    let origin_y = (sh * 0.015).max(8.0);

    draw_bordered_rect(
        renderer,
        white_shader,
        TouchRect {
            x: origin_x,
            y: origin_y,
            w: box_w,
            h: box_h,
        },
        [0.05, 0.07, 0.10, 0.78],
        [0.35, 0.85, 0.55, 0.85],
        (1.5 * ui_scale).round().max(1.0),
    );

    for (row, line) in lines.iter().enumerate() {
        let color = match row {
            0 => {
                if metrics.fps >= 55.0 {
                    [0.35, 1.0, 0.50, 0.98]
                } else if metrics.fps >= 28.0 {
                    [1.0, 0.85, 0.30, 0.98]
                } else {
                    [1.0, 0.38, 0.32, 0.98]
                }
            }
            1 => [0.55, 0.90, 1.0, 0.96],
            _ => [0.92, 0.94, 0.96, 0.92],
        };
        renderer.set_color(Some(color));
        let y = origin_y + pad + f32::from(u16::try_from(row).unwrap_or(0)) * line_h;
        for (col_idx, byte) in line.bytes().enumerate() {
            let x = origin_x + pad + f32::from(u16::try_from(col_idx).unwrap_or(0)) * cw;
            let (s1, t1, s2, t2) = glyph_uv(byte);
            renderer.draw_stretch_pic(x, y, cw, ch, s1, t1, s2, t2, font_shader);
        }
    }
    renderer.set_color(None);
}

fn draw_bordered_rect<R: RefExport>(
    renderer: &mut R,
    white_shader: QHandle,
    rect: TouchRect,
    fill: [f32; 4],
    border: [f32; 4],
    thickness: f32,
) {
    renderer.set_color(Some(fill));
    renderer.draw_stretch_pic(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );
    renderer.set_color(Some(border));
    renderer.draw_stretch_pic(
        rect.x,
        rect.y,
        rect.w,
        thickness,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );
    renderer.draw_stretch_pic(
        rect.x,
        rect.y + rect.h - thickness,
        rect.w,
        thickness,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );
    renderer.draw_stretch_pic(
        rect.x,
        rect.y,
        thickness,
        rect.h,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );
    renderer.draw_stretch_pic(
        rect.x + rect.w - thickness,
        rect.y,
        thickness,
        rect.h,
        0.0,
        0.0,
        1.0,
        1.0,
        white_shader,
    );
}

fn draw_centered_label<R: RefExport>(
    renderer: &mut R,
    font_shader: QHandle,
    label: &str,
    center_x: f32,
    center_y: f32,
    alpha: f32,
    ui_scale: f32,
) {
    let cw = SMALLCHAR_WIDTH * ui_scale;
    let ch = SMALLCHAR_HEIGHT * ui_scale;
    let count = f32::from(u16::try_from(label.len()).unwrap_or(0));
    let start_x = center_x - (count * cw) * 0.5;
    let start_y = center_y - ch * 0.5;
    renderer.set_color(Some([1.0, 1.0, 1.0, alpha]));
    for (idx, byte) in label.bytes().enumerate() {
        let col = f32::from(u16::try_from(idx).unwrap_or(0));
        let (s1, t1, s2, t2) = glyph_uv(byte);
        renderer.draw_stretch_pic(
            start_x + col * cw,
            start_y,
            cw,
            ch,
            s1,
            t1,
            s2,
            t2,
            font_shader,
        );
    }
}

fn hit_test_button(x: f32, y: f32, layout: TouchHudLayout) -> Option<TouchButton> {
    TouchButton::ALL
        .into_iter()
        .find(|btn| btn.rect(layout).contains(x, y))
}

fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn clamp_move_i8(sum: i16) -> i8 {
    i8::try_from(sum.clamp(-127, 127)).unwrap_or(0)
}

fn f32_to_move_axis(val: f32) -> i8 {
    if !val.is_finite() {
        return 0;
    }
    let clamped = val.clamp(-MAX_MOVE_AXIS, MAX_MOVE_AXIS).round();
    let negative = clamped.is_sign_negative();
    let mag = clamped.abs();
    let mut best = 0_i8;
    for candidate in 1_i8..=127_i8 {
        if f32::from(candidate) <= mag + 0.5_f32 {
            best = candidate;
        } else {
            break;
        }
    }
    if negative { -best } else { best }
}

fn dim_to_f32(v: i32) -> f32 {
    if let Ok(narrow) = i16::try_from(v) {
        f32::from(narrow)
    } else if v > 0 {
        f32::from(i16::MAX)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_tap_emits_press_move_and_release() {
        let mut tc = TouchController::new();
        assert_eq!(
            tc.on_finger_down(1, 0.5, 0.4, TouchInputMode::MenuUi),
            Some(TouchUiEvent::Press { x: 0.5, y: 0.4 }),
            "first finger down in MenuUi mode must emit Press"
        );
        // Second simultaneous finger in menu mode is ignored so cursor doesn't jump.
        assert_eq!(
            tc.on_finger_down(2, 0.1, 0.1, TouchInputMode::MenuUi),
            None,
            "second finger in MenuUi mode must be ignored"
        );
        assert_eq!(
            tc.on_finger_motion(1, 0.55, 0.45),
            Some(TouchUiEvent::Move { x: 0.55, y: 0.45 }),
            "moving menu finger must emit Move"
        );
        assert_eq!(
            tc.on_finger_up(1, 0.55, 0.45),
            Some(TouchUiEvent::Release { x: 0.55, y: 0.45 }),
            "lifting menu finger must emit Release"
        );
        assert_eq!(
            tc.active_finger_count(),
            0,
            "all fingers must be cleared after release"
        );
    }

    #[test]
    fn virtual_stick_produces_analog_forward_and_strafe_movement() {
        let mut tc = TouchController::new();
        // Touch down in left movement zone (x < 0.42, y > 0.35).
        assert_eq!(
            tc.on_finger_down(10, 0.20, 0.70, TouchInputMode::Gameplay),
            None,
            "gameplay stick down must not emit UI event"
        );
        // Drag straight up by full radius -> forward_move == +127, right_move == 0.
        let _ = tc.on_finger_motion(10, 0.20, 0.70 - STICK_MAX_RADIUS);
        let out_fwd = tc.take_frame_output();
        assert_eq!(
            out_fwd.forward_move, 127,
            "dragging stick up must produce full +127 forward_move"
        );
        assert_eq!(
            out_fwd.right_move, 0,
            "pure vertical stick drag must produce 0 right_move"
        );

        // Drag straight right -> right_move == +127, forward_move == 0.
        let _ = tc.on_finger_motion(10, 0.20 + STICK_MAX_RADIUS, 0.70);
        let out_right = tc.take_frame_output();
        assert_eq!(
            out_right.forward_move, 0,
            "pure horizontal stick drag must produce 0 forward_move"
        );
        assert_eq!(
            out_right.right_move, 127,
            "dragging stick right must produce full +127 right_move"
        );

        // Release returns to neutral.
        let _ = tc.on_finger_up(10, 0.20 + STICK_MAX_RADIUS, 0.70);
        let out_idle = tc.take_frame_output();
        assert_eq!(
            (out_idle.forward_move, out_idle.right_move),
            (0, 0),
            "releasing stick must return axes to zero"
        );
    }

    #[test]
    fn right_look_zone_accumulates_and_drains_drag_deltas() {
        let mut tc = TouchController::new();
        // x = 0.55, y = 0.50 is inside right look zone and outside all buttons.
        let _ = tc.on_finger_down(20, 0.55, 0.50, TouchInputMode::Gameplay);
        let _ = tc.on_finger_motion(20, 0.65, 0.45);
        let _ = tc.on_finger_motion(20, 0.70, 0.40);
        let frame1 = tc.take_frame_output();
        assert!(
            (frame1.look_dx - 0.15).abs() < 1e-5,
            "look_dx must accumulate horizontal drag delta (got {})",
            frame1.look_dx
        );
        assert!(
            (frame1.look_dy + 0.10).abs() < 1e-5,
            "look_dy must accumulate vertical drag delta (got {})",
            frame1.look_dy
        );

        // Next frame without motion must drain deltas to 0.
        let frame2 = tc.take_frame_output();
        assert!(
            frame2.look_dx.abs() < 1e-6 && frame2.look_dy.abs() < 1e-6,
            "look deltas must drain to zero after take_frame_output"
        );
    }

    #[test]
    fn action_buttons_fire_jump_weapon_esc_and_console_trigger_correctly() {
        let mut tc = TouchController::with_layout(TouchHudLayout::Tablet);
        let (fx, fy) = tc.button_rect(TouchButton::Fire).center();
        let (jx, jy) = tc.button_rect(TouchButton::Jump).center();
        let (wx, wy) = tc.button_rect(TouchButton::NextWeapon).center();
        let (mx, my) = tc.button_rect(TouchButton::Menu).center();
        let (cx, cy) = tc.button_rect(TouchButton::Console).center();

        let _ = tc.on_finger_down(1, fx, fy, TouchInputMode::Gameplay);
        let _ = tc.on_finger_down(2, jx, jy, TouchInputMode::Gameplay);
        let _ = tc.on_finger_down(3, wx, wy, TouchInputMode::Gameplay);
        let _ = tc.on_finger_down(4, mx, my, TouchInputMode::Gameplay);
        let _ = tc.on_finger_down(5, cx, cy, TouchInputMode::Gameplay);

        let frame1 = tc.take_frame_output();
        assert!(frame1.fire_held(), "FIRE button must be held");
        assert!(frame1.jump_held(), "JUMP button must be held");
        assert!(
            frame1.next_weapon_pressed(),
            "NEXT WEAPON must trigger edge on press"
        );
        assert!(frame1.menu_pressed(), "MENU/ESC must trigger edge on press");
        assert!(
            frame1.console_pressed(),
            "CONSOLE must trigger edge on press"
        );

        // Held buttons remain active on next frame, while one-shot edges clear.
        let frame2 = tc.take_frame_output();
        assert!(frame2.fire_held(), "FIRE must stay held while finger down");
        assert!(frame2.jump_held(), "JUMP must stay held while finger down");
        assert!(
            !frame2.next_weapon_pressed() && !frame2.menu_pressed() && !frame2.console_pressed(),
            "edge buttons must not re-fire while held"
        );

        let _ = tc.on_finger_up(1, fx, fy);
        let _ = tc.on_finger_up(2, jx, jy);
        let frame3 = tc.take_frame_output();
        assert!(!frame3.fire_held(), "FIRE must clear on finger up");
        assert!(!frame3.jump_held(), "JUMP must clear on finger up");
    }

    #[test]
    fn multitouch_simultaneous_move_look_and_fire_merge_into_usercmd() {
        let mut tc = TouchController::with_layout(TouchHudLayout::Tablet);
        let (fx, fy) = tc.button_rect(TouchButton::Fire).center();

        // Finger 1: move stick forward-left.
        let _ = tc.on_finger_down(1, 0.20, 0.70, TouchInputMode::Gameplay);
        let _ = tc.on_finger_motion(1, 0.20 - STICK_MAX_RADIUS, 0.70 - STICK_MAX_RADIUS);
        // Finger 2: look right.
        let _ = tc.on_finger_down(2, 0.55, 0.50, TouchInputMode::Gameplay);
        let _ = tc.on_finger_motion(2, 0.65, 0.52);
        // Finger 3: hold FIRE.
        let _ = tc.on_finger_down(3, fx, fy, TouchInputMode::Gameplay);

        let out = tc.take_frame_output();
        assert!(
            out.forward_move > 50,
            "simultaneous stick must move forward (got {})",
            out.forward_move
        );
        assert!(
            out.right_move < -50,
            "simultaneous stick must strafe left (got {})",
            out.right_move
        );
        assert!(
            out.look_dx > 0.09,
            "simultaneous look finger must produce positive look_dx (got {})",
            out.look_dx
        );
        assert!(out.fire_held(), "simultaneous FIRE button must be held");

        let mut cmd = UserCmd::default();
        merge_touch_into_usercmd(&mut cmd, &out);
        assert_eq!(
            cmd.forward_move, out.forward_move,
            "UserCmd forward_move must match touch stick"
        );
        assert_eq!(
            cmd.right_move, out.right_move,
            "UserCmd right_move must match touch stick"
        );
        assert_ne!(
            cmd.buttons & BUTTON_ATTACK,
            0,
            "UserCmd BUTTON_ATTACK must be set while touch FIRE is held"
        );
    }

    #[test]
    fn dragging_fire_button_aims_while_firing() {
        let mut tc = TouchController::with_layout(TouchHudLayout::Tablet);
        let (fx, fy) = tc.button_rect(TouchButton::Fire).center();
        let _ = tc.on_finger_down(7, fx, fy, TouchInputMode::Gameplay);
        let _ = tc.on_finger_motion(7, fx + 0.05, fy - 0.03);
        let out = tc.take_frame_output();
        assert!(out.fire_held(), "FIRE must remain held while dragging");
        assert!(
            (out.look_dx - 0.05).abs() < 1e-5,
            "dragging FIRE must accumulate look_dx (got {})",
            out.look_dx
        );
        assert!(
            (out.look_dy + 0.03).abs() < 1e-5,
            "dragging FIRE must accumulate look_dy (got {})",
            out.look_dy
        );
    }

    #[test]
    fn four_finger_claw_top_left_fire_top_right_jump_and_aim_no_jitter() {
        let mut tc = TouchController::with_layout(TouchHudLayout::Tablet);
        let fire_rect = tc.button_rect(TouchButton::Fire);
        let jump_rect = tc.button_rect(TouchButton::Jump);
        assert!(
            fire_rect.x < 0.25 && fire_rect.y < 0.35,
            "FIRE must sit in the top-left quadrant for left-index claw"
        );
        assert!(
            jump_rect.x > 0.70 && jump_rect.y < 0.35,
            "JUMP must sit in the top-right quadrant for right-index claw"
        );

        let (fx, fy) = fire_rect.center();
        let (jx, jy) = jump_rect.center();

        // 4 simultaneous fingers: left thumb move, right thumb aim, left index fire, right index jump.
        let _ = tc.on_finger_down(1, 0.18, 0.74, TouchInputMode::Gameplay);
        let _ = tc.on_finger_motion(1, 0.18, 0.74 - STICK_MAX_RADIUS);
        let _ = tc.on_finger_down(2, 0.62, 0.65, TouchInputMode::Gameplay);
        let _ = tc.on_finger_down(3, fx, fy, TouchInputMode::Gameplay);
        let _ = tc.on_finger_down(4, jx, jy, TouchInputMode::Gameplay);

        // Right thumb aims +0.08 right; left index jitters +0.04 on FIRE (must NOT add to look).
        let _ = tc.on_finger_motion(2, 0.70, 0.65);
        let _ = tc.on_finger_motion(3, fx + 0.04, fy + 0.02);

        let out = tc.take_frame_output();
        assert_eq!(out.forward_move, 127, "left thumb must move full forward");
        assert!(out.fire_held(), "left index must hold FIRE");
        assert!(out.jump_held(), "right index must hold JUMP");
        assert!(
            (out.look_dx - 0.08).abs() < 1e-5,
            "left-index jitter on FIRE must not fight right-thumb aim (got {})",
            out.look_dx
        );
        assert!(
            out.look_dy.abs() < 1e-5,
            "left-index vertical jitter on FIRE must not move camera pitch (got {})",
            out.look_dy
        );
    }

    #[test]
    fn phone_layout_aligns_fire_weap_and_jump_top_edge_with_esc_and_con() {
        let mut phone = TouchController::with_layout(TouchHudLayout::Phone);
        let tablet = TouchController::with_layout(TouchHudLayout::Tablet);
        assert_eq!(phone.layout(), TouchHudLayout::Phone);
        assert_eq!(tablet.layout(), TouchHudLayout::Tablet);

        let esc_top = phone.button_rect(TouchButton::Menu).y;
        let con_top = phone.button_rect(TouchButton::Console).y;
        assert!((esc_top - con_top).abs() < 1e-6);

        for btn in [TouchButton::Fire, TouchButton::NextWeapon, TouchButton::Jump] {
            let phone_rect = phone.button_rect(btn);
            let tablet_rect = tablet.button_rect(btn);
            assert!(
                (phone_rect.y - esc_top).abs() < 1e-6,
                "phone {:?} top edge ({}) must match ESC/CON ({})",
                btn,
                phone_rect.y,
                esc_top
            );
            assert!(
                tablet_rect.y > esc_top + 0.05,
                "tablet {:?} top edge ({}) must remain lower than ESC/CON ({})",
                btn,
                tablet_rect.y,
                esc_top
            );
        }

        // Verify tapping the raised top strip hits FIRE, WEAP, and JUMP on phones.
        let (fx, fy) = phone.button_rect(TouchButton::Fire).center();
        let (wx, wy) = phone.button_rect(TouchButton::NextWeapon).center();
        let (jx, jy) = phone.button_rect(TouchButton::Jump).center();
        let _ = phone.on_finger_down(1, fx, fy, TouchInputMode::Gameplay);
        let _ = phone.on_finger_down(2, wx, wy, TouchInputMode::Gameplay);
        let _ = phone.on_finger_down(3, jx, jy, TouchInputMode::Gameplay);
        let out = phone.take_frame_output();
        assert!(out.fire_held(), "raised phone FIRE must trigger");
        assert!(out.next_weapon_pressed(), "raised phone WEAP must trigger");
        assert!(out.jump_held(), "raised phone JUMP must trigger");
    }
}
