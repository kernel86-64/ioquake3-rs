//! Port of the non-text support and lifecycle parts of `code/q3_ui/ui_atoms.c`.
//!
//! This module contains the engine syscall boundary (`UiSys`), the 2D drawing
//! primitives, and the menu stack lifecycle helpers. Text drawing lives in
//! `crate::text` and menu widgets/key handling live in `crate::qmenu`.

use crate::qmenu::{
    MAX_MENUDEPTH, MENU_IN_SOUND, MENU_MOVE_SOUND, MENU_NULL_SOUND, MENU_OUT_SOUND, MenuFramework,
    QMF_GRAYED, QMF_HASMOUSEFOCUS, QMF_INACTIVE, QMF_MOUSEONLY, QMF_SILENT,
};
use crate::types::{BIGCHAR_HEIGHT, BIGCHAR_WIDTH, UiRender, UiState, Vec4};

/// `SCREEN_WIDTH` from `ui_local.h`: the virtual 640x480 UI coordinate width.
pub const SCREEN_WIDTH: i32 = 640;
/// `SCREEN_HEIGHT` from `ui_local.h`: the virtual 640x480 UI coordinate height.
pub const SCREEN_HEIGHT: i32 = 480;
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
    /// `trap_Argv`: return command argument `arg` as bytes (NUL-terminated in C).
    fn argv(&mut self, _arg: i32) -> Vec<u8> {
        Vec::new()
    }
    /// `trap_Cvar_VariableStringBuffer`: return cvar `var_name` as bytes.
    fn cvar_variable_string(&mut self, _var_name: &str) -> Vec<u8> {
        Vec::new()
    }
}

/// `UI_Argv`: fetch command argument `arg` through the engine trap.
pub fn ui_argv(sys: &mut impl UiSys, arg: i32) -> Vec<u8> {
    sys.argv(arg)
}

/// `UI_Cvar_VariableString`: fetch the value of cvar `var_name` through the trap.
pub fn ui_cvar_variable_string(sys: &mut impl UiSys, var_name: &str) -> Vec<u8> {
    sys.cvar_variable_string(var_name)
}

/// Canonical console command names dispatched by [`ui_console_command`].
const CONSOLE_COMMANDS: [&str; 8] = [
    "levelselect",
    "postgame",
    "ui_cache",
    "ui_cinematics",
    "ui_teamOrders",
    "iamacheater",
    "iamamonkey",
    "ui_cdkey",
];

/// `UI_ConsoleCommand`: update UI timing and dispatch known console commands.
///
/// The command is trimmed at the first NUL byte (matching the C string
/// boundary) and compared ASCII case-insensitively against the known command
/// names. On a match the canonical name is passed to `handler` and `true` is
/// returned; otherwise `handler` is not called and `false` is returned.
///
/// The C implementation calls `Menu_Cache()` before dispatch; that screen cache
/// is not yet ported, so callers remain responsible for any caching, and the
/// per-command screen callbacks are injected via `handler`. Engine traps are
/// not invoked here, hence the currently unused `_sys`.
pub fn ui_console_command(
    stack: &mut MenuStack,
    _sys: &mut impl UiSys,
    realtime: i32,
    command: &[u8],
    mut handler: impl FnMut(&str),
) -> bool {
    stack.uis.frametime = realtime - stack.uis.realtime;
    stack.uis.realtime = realtime;

    let cmd = match command.iter().position(|&byte| byte == 0) {
        Some(nul) => &command[..nul],
        None => command,
    };

    // TODO(port): call Menu_Cache() here once the menu caches are available.
    if let Some(canonical) = CONSOLE_COMMANDS
        .iter()
        .find(|name| cmd.eq_ignore_ascii_case(name.as_bytes()))
    {
        handler(canonical);
        return true;
    }

    false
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

/// `UI_Shutdown`: no-op in the C implementation.
pub const fn ui_shutdown() {}

/// `UI_Init` scaling math: derive the 640x480 virtual scales and wide-screen bias.
///
/// Mirrors the C integer/float mix: the wide-screen test uses exact integer
/// products, then the horizontal bias is expressed in virtual 640-wide units.
pub fn ui_init_scaling(uis: &mut UiState, vid_width: i32, vid_height: i32) {
    let width = f64::from(vid_width);
    let height = f64::from(vid_height);
    let screen_width = f64::from(SCREEN_WIDTH);
    let screen_height = f64::from(SCREEN_HEIGHT);
    let mut xscale = width * (1.0 / screen_width);
    let yscale = height * (1.0 / screen_height);
    let bias = if i64::from(vid_width) * i64::from(SCREEN_HEIGHT)
        > i64::from(vid_height) * i64::from(SCREEN_WIDTH)
    {
        // wide screen
        xscale = yscale;
        0.5 * (width - (height * (screen_width / screen_height)))
    } else {
        // no wide screen
        0.0
    };
    uis.bias = f32_from_f64(bias);
    uis.xscale = f32_from_f64(xscale);
    uis.yscale = f32_from_f64(yscale);
}

/// `UI_KeyEvent`: route a key press to the active menu and play its sound.
///
/// Key releases and an empty stack are ignored. The menu supplies the sound
/// handle through [`MenuFramework::default_key`]; `MENU_NULL_SOUND` and
/// non-positive results stay silent.
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "C UI_KeyEvent takes a qboolean down parameter"
)]
pub fn ui_key_event(stack: &mut MenuStack, sys: &mut impl UiSys, key: i32, down: bool) {
    if !down {
        return;
    }
    let Some(menu) = stack.stack.last_mut() else {
        return;
    };
    let sound = menu.default_key(key, &stack.uis);
    if sound > 0 && sound != MENU_NULL_SOUND {
        sys.s_start_local_sound(sound, CHAN_LOCAL_SOUND);
    }
}

/// `UI_MouseEvent`: move the virtual cursor and update hovered-item focus.
///
/// The cursor is clamped to `[-bias, SCREEN_WIDTH + bias]` horizontally and
/// `[0, SCREEN_HEIGHT]` vertically, where `bias` is the wide-screen horizontal
/// inset converted back to 640-wide coordinates. Item regions use inclusive
/// bounds and skip `QMF_GRAYED`/`QMF_INACTIVE` entries.
pub fn ui_mouse_event(stack: &mut MenuStack, sys: &mut impl UiSys, dx: i32, dy: i32) {
    let uis = &mut stack.uis;
    let Some(menu) = stack.stack.last_mut() else {
        return;
    };

    // convert X bias to 640 coords
    let bias = i32_from_f32(uis.bias / uis.xscale);

    // update mouse screen position
    uis.cursorx = uis.cursorx.saturating_add(dx);
    let min_x = bias.saturating_neg();
    let max_x = SCREEN_WIDTH.saturating_add(bias);
    if uis.cursorx < min_x {
        uis.cursorx = min_x;
    } else if uis.cursorx > max_x {
        uis.cursorx = max_x;
    }

    uis.cursory = uis.cursory.saturating_add(dy);
    uis.cursory = uis.cursory.clamp(0, SCREEN_HEIGHT);

    // region test the active menu items
    let hit = menu.items.iter().position(|item| {
        let flags = item.common.flags;
        if flags & (QMF_GRAYED | QMF_INACTIVE) != 0 {
            return false;
        }
        !(uis.cursorx < item.common.left
            || uis.cursorx > item.common.right
            || uis.cursory < item.common.top
            || uis.cursory > item.common.bottom)
    });

    let Some(item_index) = hit else {
        // out of any region
        if !menu.items.is_empty()
            && let Some(cur_idx) = usize::try_from(menu.cursor).ok()
            && let Some(cur) = menu.items.get_mut(cur_idx)
        {
            cur.common.flags &= !QMF_HASMOUSEFOCUS;
        }
        return;
    };

    let Ok(cursor) = i32::try_from(item_index) else {
        return;
    };

    // set focus to item at cursor
    if menu.cursor != cursor {
        let _ = menu.set_cursor(cursor);
        if let Some(prev_idx) = usize::try_from(menu.cursor_prev).ok()
            && let Some(prev) = menu.items.get_mut(prev_idx)
        {
            prev.common.flags &= !QMF_HASMOUSEFOCUS;
        }
        if let Some(cur_idx) = usize::try_from(menu.cursor).ok()
            && let Some(cur) = menu.items.get(cur_idx)
            && cur.common.flags & QMF_SILENT == 0
        {
            sys.s_start_local_sound(MENU_MOVE_SOUND, CHAN_LOCAL_SOUND);
        }
    }

    if let Some(cur_idx) = usize::try_from(menu.cursor).ok()
        && let Some(cur) = menu.items.get_mut(cur_idx)
    {
        cur.common.flags |= QMF_HASMOUSEFOCUS;
    }
}

/// `UI_Refresh`: update timing, draw the active menu/background and cursor,
/// and flush the delayed enter sound.
///
/// The `NDEBUG`-gated debug coordinate text draw is text rendering and remains
/// out of scope for this module.
pub fn ui_refresh(
    stack: &mut MenuStack,
    sys: &mut impl UiSys,
    realtime: i32,
    draw_menu: &mut impl FnMut(&mut MenuFramework),
) {
    stack.uis.frametime = realtime - stack.uis.realtime;
    stack.uis.realtime = realtime;

    if sys.key_get_catcher() & KEYCATCH_UI == 0 {
        return;
    }

    // TODO(port): call UI_UpdateCvars() here once the cvar cache is ported.

    let mut handle_firstdraw = false;
    if let Some(menu) = stack.stack.last_mut() {
        if menu.fullscreen {
            // draw the background
            let shader = if menu.show_logo {
                stack.uis.menu_back_shader
            } else {
                stack.uis.menu_back_no_logo_shader
            };
            ui_draw_handle_pic(
                sys,
                &stack.uis,
                0.0,
                0.0,
                f32_from_i32(SCREEN_WIDTH),
                f32_from_i32(SCREEN_HEIGHT),
                shader,
            );
        }

        draw_menu(menu);
        handle_firstdraw = stack.uis.firstdraw;
    }

    if handle_firstdraw {
        ui_mouse_event(stack, sys, 0, 0);
        stack.uis.firstdraw = false;
    }

    // draw cursor
    ui_set_color(sys, None);
    let cursor_x = stack.uis.cursorx.saturating_sub(16);
    let cursor_y = stack.uis.cursory.saturating_sub(16);
    ui_draw_handle_pic(
        sys,
        &stack.uis,
        f32_from_i32(cursor_x),
        f32_from_i32(cursor_y),
        32.0,
        32.0,
        stack.uis.cursor,
    );

    // delay playing the enter sound until after the menu has been drawn, to
    // avoid delay while caching images
    if stack.entersound {
        sys.s_start_local_sound(MENU_IN_SOUND, CHAN_LOCAL_SOUND);
        stack.entersound = false;
    }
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

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C converts the float 640-coordinate mouse bias to int by truncation"
)]
const fn i32_from_f32(value: f32) -> i32 {
    value as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C evaluates UI_Init scaling in double precision then stores to float"
)]
const fn f32_from_f64(value: f64) -> f32 {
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
