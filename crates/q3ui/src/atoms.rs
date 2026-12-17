//! Port of the non-text support and lifecycle parts of `code/q3_ui/ui_atoms.c`.
//!
//! This module contains the engine syscall boundary (`UiSys`), the 2D drawing
//! primitives, and the menu stack lifecycle helpers. Text drawing lives in
//! `crate::text` and menu widgets/key handling live in `crate::qmenu`.

use crate::qmenu::{
    MAX_MENUDEPTH, MENU_OUT_SOUND, MenuFramework, QMF_GRAYED, QMF_INACTIVE, QMF_MOUSEONLY,
};
use crate::types::{BIGCHAR_HEIGHT, BIGCHAR_WIDTH, UiRender, UiState, Vec4};

/// `EXEC_APPEND` from `q_shared.h`: append to the command buffer.
pub const EXEC_APPEND: i32 = 2;
/// `KEYCATCH_UI` from `q_shared.h`.
pub const KEYCATCH_UI: i32 = 0x0002;
/// `CHAN_LOCAL_SOUND` from `q_shared.h`.
pub const CHAN_LOCAL_SOUND: i32 = 6;
/// `colorBlack` from `q_math.c`.
pub const COLOR_BLACK: Vec4 = [0.0, 0.0, 0.0, 1.0];
/// `colorWhite` from `q_math.c`.
pub const COLOR_WHITE: Vec4 = [1.0, 1.0, 1.0, 1.0];

/// Engine traps used by `ui_atoms.c` and the 2D drawing primitives.
///
/// Extends [`UiRender`] with shader registration, screen presentation, key
/// catcher state, cvar writes, errors, local sounds and command execution.
pub trait UiSys: UiRender {
    /// `trap_R_RegisterShaderNoMip`.
    fn r_register_shader_no_mip(&mut self, name: &str) -> i32;
    /// `trap_UpdateScreen`.
    fn update_screen(&mut self);
    /// `trap_Key_GetCatcher`.
    fn key_get_catcher(&mut self) -> i32;
    /// `trap_Key_SetCatcher`.
    fn key_set_catcher(&mut self, catcher: i32);
    /// `trap_Key_ClearStates`.
    fn key_clear_states(&mut self);
    /// `trap_Cvar_Set`.
    fn cvar_set(&mut self, name: &str, value: &str);
    /// `trap_Error`.
    fn error(&mut self, message: &str);
    /// `trap_S_StartLocalSound`.
    fn s_start_local_sound(&mut self, sound: i32, channel: i32);
    /// `trap_Cmd_ExecuteText`.
    fn cmd_execute_text(&mut self, exec: i32, text: &str);
}

/// `UI_ClampCvar`: clamp `value` to `[min, max]`.
#[must_use]
pub const fn ui_clamp_cvar(min: f32, max: f32, value: f32) -> f32 {
    if value < min {
        return min;
    }
    if value > max {
        return max;
    }
    value
}

/// `UI_StartDemoLoop`: append the demo command to the command buffer.
pub fn ui_start_demo_loop(sys: &mut impl UiSys) {
    sys.cmd_execute_text(EXEC_APPEND, "d1\n");
}

/// Menu stack paired with the shared UI state (`uiStatic_t` stack/menusp).
#[derive(Clone, Debug)]
pub struct MenuStack {
    /// Shared UI state (`uis`).
    pub uis: UiState,
    /// Pushed menus; the last entry is the active menu.
    pub stack: Vec<MenuFramework>,
    /// Delayed enter sound flag (`m_entersound`).
    pub entersound: bool,
}

impl Default for MenuStack {
    fn default() -> Self {
        Self::new()
    }
}

impl MenuStack {
    /// Create an empty stack with default `UiState` scales.
    #[must_use]
    pub fn new() -> Self {
        Self {
            uis: UiState::new(),
            stack: Vec::new(),
            entersound: false,
        }
    }

    /// Currently active menu (`uis.activemenu`).
    #[must_use]
    pub fn active_menu(&self) -> Option<&MenuFramework> {
        self.stack.last()
    }

    /// Mutable access to the currently active menu.
    #[must_use]
    pub fn active_menu_mut(&mut self) -> Option<&mut MenuFramework> {
        self.stack.last_mut()
    }

    /// Number of menus currently on the stack.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// `UI_PushMenu`: reset the menu cursor, focus the first usable item,
    /// catch UI keys and mark the first draw.
    ///
    /// The owning Rust stack cannot identify a re-pushed C menu pointer; each
    /// call pushes the supplied menu value. Overflow records a trap error and
    /// leaves the stack unchanged.
    pub fn push_menu(&mut self, sys: &mut impl UiSys, mut menu: MenuFramework) {
        if self.stack.len() >= MAX_MENUDEPTH {
            sys.error("UI_PushMenu: menu stack overflow");
            return;
        }

        menu.cursor = 0;
        menu.cursor_prev = 0;
        self.stack.push(menu);
        self.uis.menusp = i32::try_from(self.stack.len()).unwrap_or(i32::MAX);
        self.entersound = true;

        sys.key_set_catcher(KEYCATCH_UI);

        if let Some(active) = self.stack.last_mut() {
            focus_first_available(active);
        }

        self.uis.firstdraw = true;
    }

    /// `UI_PopMenu`: play the out sound and return to the previous menu, or
    /// force the menu system off when the stack becomes empty.
    pub fn pop_menu(&mut self, sys: &mut impl UiSys) {
        sys.s_start_local_sound(MENU_OUT_SOUND, CHAN_LOCAL_SOUND);

        self.uis.menusp -= 1;
        if self.uis.menusp < 0 {
            sys.error("UI_PopMenu: menu stack underflow");
            return;
        }

        let depth = usize::try_from(self.uis.menusp).unwrap_or(0);
        self.stack.truncate(depth);

        if depth > 0 {
            self.uis.firstdraw = true;
        } else {
            self.force_menu_off(sys);
        }
    }

    /// `UI_ForceMenuOff`: clear the stack, release the UI key catcher, reset
    /// input state and unpause.
    pub fn force_menu_off(&mut self, sys: &mut impl UiSys) {
        self.uis.menusp = 0;
        self.stack.clear();

        let catcher = sys.key_get_catcher() & !KEYCATCH_UI;
        sys.key_set_catcher(catcher);
        sys.key_clear_states();
        sys.cvar_set("cl_paused", "0");
    }

    /// `UI_IsFullscreen`: true only when a menu is active, the UI catcher is
    /// set and the active menu is fullscreen.
    #[must_use]
    pub fn is_fullscreen(&self, sys: &mut impl UiSys) -> bool {
        let Some(menu) = self.stack.last() else {
            return false;
        };
        if sys.key_get_catcher() & KEYCATCH_UI == 0 {
            return false;
        }
        menu.fullscreen
    }
}

fn focus_first_available(menu: &mut MenuFramework) {
    for index in 0..menu.items.len() {
        let flags = menu.items[index].common.flags;
        if flags & (QMF_GRAYED | QMF_MOUSEONLY | QMF_INACTIVE) == 0 {
            menu.cursor_prev = -1;
            if let Ok(cursor) = i32::try_from(index) {
                let _ = menu.set_cursor(cursor);
            }
            break;
        }
    }
}

/// C-named entry point for [`MenuStack::push_menu`].
pub fn ui_push_menu(stack: &mut MenuStack, sys: &mut impl UiSys, menu: MenuFramework) {
    stack.push_menu(sys, menu);
}

/// C-named entry point for [`MenuStack::pop_menu`].
pub fn ui_pop_menu(stack: &mut MenuStack, sys: &mut impl UiSys) {
    stack.pop_menu(sys);
}

/// C-named entry point for [`MenuStack::force_menu_off`].
pub fn ui_force_menu_off(stack: &mut MenuStack, sys: &mut impl UiSys) {
    stack.force_menu_off(sys);
}

/// C-named entry point for [`MenuStack::is_fullscreen`].
#[must_use]
pub fn ui_is_fullscreen(stack: &MenuStack, sys: &mut impl UiSys) -> bool {
    stack.is_fullscreen(sys)
}

/// `UI_AdjustFrom640`: scale virtual 640x480 coordinates to the render target.
#[must_use]
pub const fn ui_adjust_from640(
    uis: &UiState,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> (f32, f32, f32, f32) {
    (
        x * uis.xscale + uis.bias,
        y * uis.yscale,
        width * uis.xscale,
        height * uis.yscale,
    )
}

/// `UI_DrawNamedPic`: register a shader by name and stretch it over the rect.
pub fn ui_draw_named_pic(
    sys: &mut impl UiSys,
    uis: &UiState,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    picname: &str,
) {
    let shader = sys.r_register_shader_no_mip(picname);
    let (x, y, width, height) = ui_adjust_from640(uis, x, y, width, height);
    sys.r_draw_stretch_pic(x, y, width, height, 0.0, 0.0, 1.0, 1.0, shader);
}

/// `UI_DrawHandlePic`: draw a shader handle, flipping negative dimensions.
pub fn ui_draw_handle_pic(
    render: &mut impl UiRender,
    uis: &UiState,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    shader: i32,
) {
    let (w, s0, s1) = if w < 0.0 {
        (-w, 1.0, 0.0)
    } else {
        (w, 0.0, 1.0)
    };
    let (h, t0, t1) = if h < 0.0 {
        (-h, 1.0, 0.0)
    } else {
        (h, 0.0, 1.0)
    };

    let (x, y, w, h) = ui_adjust_from640(uis, x, y, w, h);
    render.r_draw_stretch_pic(x, y, w, h, s0, t0, s1, t1, shader);
}

/// `UI_FillRect`: fill a 640x480 virtual rect with the white shader.
pub fn ui_fill_rect(
    render: &mut impl UiRender,
    uis: &UiState,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    color: Vec4,
) {
    render.r_set_color(Some(color));
    let (x, y, width, height) = ui_adjust_from640(uis, x, y, width, height);
    render.r_draw_stretch_pic(x, y, width, height, 0.0, 0.0, 0.0, 0.0, uis.white_shader);
    render.r_set_color(None);
}

/// `UI_DrawRect`: draw a one-pixel outlined 640x480 virtual rect.
pub fn ui_draw_rect(
    render: &mut impl UiRender,
    uis: &UiState,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    color: Vec4,
) {
    render.r_set_color(Some(color));
    let (x, y, width, height) = ui_adjust_from640(uis, x, y, width, height);

    render.r_draw_stretch_pic(x, y, width, 1.0, 0.0, 0.0, 0.0, 0.0, uis.white_shader);
    render.r_draw_stretch_pic(x, y, 1.0, height, 0.0, 0.0, 0.0, 0.0, uis.white_shader);
    render.r_draw_stretch_pic(
        x,
        y + height - 1.0,
        width,
        1.0,
        0.0,
        0.0,
        0.0,
        0.0,
        uis.white_shader,
    );
    render.r_draw_stretch_pic(
        x + width - 1.0,
        y,
        1.0,
        height,
        0.0,
        0.0,
        0.0,
        0.0,
        uis.white_shader,
    );

    render.r_set_color(None);
}

/// `UI_SetColor`: set or reset (`None`) the renderer color.
pub fn ui_set_color(render: &mut impl UiRender, rgba: Option<Vec4>) {
    render.r_set_color(rgba);
}

/// `UI_UpdateScreen`: present the current frame.
pub fn ui_update_screen(sys: &mut impl UiSys) {
    sys.update_screen();
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C text box coordinates use integer screen units converted to float"
)]
const fn f32_from_i32(value: i32) -> f32 {
    value as f32
}

/// `UI_DrawTextBox`: fill a black box and outline it in white.
pub fn ui_draw_text_box(
    render: &mut impl UiRender,
    uis: &UiState,
    x: i32,
    y: i32,
    width: i32,
    lines: i32,
) {
    let bx = x + BIGCHAR_WIDTH / 2;
    let by = y + BIGCHAR_HEIGHT / 2;
    let bw = (width + 1) * BIGCHAR_WIDTH;
    let bh = (lines + 1) * BIGCHAR_HEIGHT;

    ui_fill_rect(
        render,
        uis,
        f32_from_i32(bx),
        f32_from_i32(by),
        f32_from_i32(bw),
        f32_from_i32(bh),
        COLOR_BLACK,
    );
    ui_draw_rect(
        render,
        uis,
        f32_from_i32(bx),
        f32_from_i32(by),
        f32_from_i32(bw),
        f32_from_i32(bh),
        COLOR_WHITE,
    );
}

/// `UI_CursorInRect`: inclusive point-in-rect test for the virtual cursor.
#[must_use]
pub const fn ui_cursor_in_rect(uis: &UiState, x: i32, y: i32, width: i32, height: i32) -> bool {
    !(uis.cursorx < x || uis.cursory < y || uis.cursorx > x + width || uis.cursory > y + height)
}
