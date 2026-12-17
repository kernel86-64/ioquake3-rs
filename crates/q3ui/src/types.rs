//! Shared Q3 UI state, style constants and rendering syscall boundary.

/// RGBA color.
pub type Vec4 = [f32; 4];

pub const UI_LEFT: i32 = 0x0000_0000;
pub const UI_CENTER: i32 = 0x0000_0001;
pub const UI_RIGHT: i32 = 0x0000_0002;
pub const UI_FORMATMASK: i32 = 0x0000_0007;
pub const UI_SMALLFONT: i32 = 0x0000_0010;
pub const UI_BIGFONT: i32 = 0x0000_0020;
pub const UI_GIANTFONT: i32 = 0x0000_0040;
pub const UI_DROPSHADOW: i32 = 0x0000_0800;
pub const UI_BLINK: i32 = 0x0000_1000;
pub const UI_INVERSE: i32 = 0x0000_2000;
pub const UI_PULSE: i32 = 0x0000_4000;

pub const PROP_GAP_WIDTH: i32 = 3;
pub const PROP_SPACE_WIDTH: i32 = 8;
pub const PROP_HEIGHT: i32 = 27;
pub const PROP_SMALL_SIZE_SCALE: f32 = 0.75;
pub const BLINK_DIVISOR: i32 = 200;
pub const PULSE_DIVISOR: f32 = 75.0;

pub const SMALLCHAR_WIDTH: i32 = 8;
pub const SMALLCHAR_HEIGHT: i32 = 16;
pub const BIGCHAR_WIDTH: i32 = 16;
pub const BIGCHAR_HEIGHT: i32 = 16;
pub const GIANTCHAR_WIDTH: i32 = 32;
pub const GIANTCHAR_HEIGHT: i32 = 48;

/// `g_color_table` from `q_math.c`.
pub const COLOR_TABLE: [Vec4; 8] = [
    [0.0, 0.0, 0.0, 1.0],
    [1.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
    [0.0, 1.0, 1.0, 1.0],
    [1.0, 0.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
];

/// `ColorIndex` macro for `^<digit>` color strings.
#[must_use]
pub fn color_index(ch: u8) -> usize {
    usize::from(ch.wrapping_sub(b'0') & 7)
}

/// Subset of C `uiStatic_t` needed by text/menu drawing.
#[derive(Clone, Debug, Default)]
pub struct UiState {
    pub frametime: i32,
    pub realtime: i32,
    pub cursorx: i32,
    pub cursory: i32,
    pub menusp: i32,
    pub debug: bool,
    pub white_shader: i32,
    pub menu_back_shader: i32,
    pub menu_back_no_logo_shader: i32,
    pub charset: i32,
    pub charset_prop: i32,
    pub charset_prop_glow: i32,
    pub charset_prop_b: i32,
    pub cursor: i32,
    pub rb_on: i32,
    pub rb_off: i32,
    pub xscale: f32,
    pub yscale: f32,
    pub bias: f32,
    pub demoversion: bool,
    pub firstdraw: bool,
}

impl UiState {
    /// Default 640x480-ish scale used before `trap_GetGlconfig` is applied.
    #[must_use]
    pub fn new() -> Self {
        Self {
            xscale: 1.0,
            yscale: 1.0,
            ..Self::default()
        }
    }
}

/// Renderer syscalls used by UI text/2D primitives (`trap_R_*`).
pub trait UiRender {
    /// `trap_R_SetColor` (`None` resets to white).
    fn r_set_color(&mut self, color: Option<Vec4>);
    /// `trap_R_DrawStretchPic`.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the 9-argument trap_R_DrawStretchPic syscall"
    )]
    fn r_draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s0: f32,
        t0: f32,
        s1: f32,
        t1: f32,
        shader: i32,
    );
}
