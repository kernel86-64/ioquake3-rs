//! Port of the menu framework in `code/q3_ui/ui_qmenu.c` (logic layer).
//!
//! Widget initialization, bounds, navigation and key handling are ported
//! faithfully; drawing is layered on top via the text/2D primitives.
#![expect(
    clippy::fn_params_excessive_bools,
    reason = "menu APIs mirror C boolean flags/parameters"
)]

use crate::atoms::{UiSys, ui_draw_handle_pic, ui_fill_rect};
use crate::text::{
    ui_draw_banner_string, ui_draw_char, ui_draw_proportional_string, ui_draw_string,
};
use crate::types::{
    BIGCHAR_HEIGHT, BIGCHAR_WIDTH, PROP_GAP_WIDTH, PROP_HEIGHT, PULSE_DIVISOR, SMALLCHAR_HEIGHT,
    SMALLCHAR_WIDTH, UI_BLINK, UI_CENTER, UI_INVERSE, UI_LEFT, UI_PULSE, UI_RIGHT, UI_SMALLFONT,
    UiRender, UiState, Vec4,
};

pub const MAX_MENUDEPTH: usize = 8;
pub const MAX_MENUITEMS: usize = 64;
pub const SLIDER_RANGE: i32 = 10;
pub const MAX_EDIT_LINE: usize = 256;

pub const MTYPE_NULL: i32 = 0;
pub const MTYPE_SLIDER: i32 = 1;
pub const MTYPE_ACTION: i32 = 2;
pub const MTYPE_SPINCONTROL: i32 = 3;
pub const MTYPE_FIELD: i32 = 4;
pub const MTYPE_RADIOBUTTON: i32 = 5;
pub const MTYPE_BITMAP: i32 = 6;
pub const MTYPE_TEXT: i32 = 7;
pub const MTYPE_SCROLLLIST: i32 = 8;
pub const MTYPE_PTEXT: i32 = 9;
pub const MTYPE_BTEXT: i32 = 10;

pub const QMF_BLINK: u32 = 0x0000_0001;
pub const QMF_SMALLFONT: u32 = 0x0000_0002;
pub const QMF_LEFT_JUSTIFY: u32 = 0x0000_0004;
pub const QMF_CENTER_JUSTIFY: u32 = 0x0000_0008;
pub const QMF_RIGHT_JUSTIFY: u32 = 0x0000_0010;
pub const QMF_NUMBERSONLY: u32 = 0x0000_0020;
pub const QMF_HIGHLIGHT: u32 = 0x0000_0040;
pub const QMF_HIGHLIGHT_IF_FOCUS: u32 = 0x0000_0080;
pub const QMF_PULSEIFFOCUS: u32 = 0x0000_0100;
pub const QMF_HASMOUSEFOCUS: u32 = 0x0000_0200;
pub const QMF_NOONOFFTEXT: u32 = 0x0000_0400;
pub const QMF_MOUSEONLY: u32 = 0x0000_0800;
pub const QMF_HIDDEN: u32 = 0x0000_1000;
pub const QMF_GRAYED: u32 = 0x0000_2000;
pub const QMF_INACTIVE: u32 = 0x0000_4000;
pub const QMF_NODEFAULTINIT: u32 = 0x0000_8000;
pub const QMF_OWNERDRAW: u32 = 0x0001_0000;
pub const QMF_PULSE: u32 = 0x0002_0000;
pub const QMF_LOWERCASE: u32 = 0x0004_0000;
pub const QMF_UPPERCASE: u32 = 0x0008_0000;
pub const QMF_SILENT: u32 = 0x0010_0000;

pub const QM_GOTFOCUS: i32 = 1;
pub const QM_LOSTFOCUS: i32 = 2;
pub const QM_ACTIVATED: i32 = 3;

/// Default placeholder sound handles (real UI maps these through `trap_S_RegisterSound`).
pub const MENU_IN_SOUND: i32 = 1;
pub const MENU_MOVE_SOUND: i32 = 2;
pub const MENU_OUT_SOUND: i32 = 3;
pub const MENU_BUZZ_SOUND: i32 = 4;
pub const MENU_NULL_SOUND: i32 = 5;

/// `menu_text_color` and color palette from `ui_qmenu.c`.
pub const MENU_TEXT_COLOR: Vec4 = [1.0, 1.0, 1.0, 1.0];
pub const MENU_DIM_COLOR: Vec4 = [0.0, 0.0, 0.0, 0.75];
pub const COLOR_BLACK: Vec4 = [0.0, 0.0, 0.0, 1.0];
pub const COLOR_WHITE: Vec4 = [1.0, 1.0, 1.0, 1.0];
pub const COLOR_YELLOW: Vec4 = [1.0, 1.0, 0.0, 1.0];
pub const COLOR_BLUE: Vec4 = [0.0, 0.0, 1.0, 1.0];
pub const COLOR_LIGHT_ORANGE: Vec4 = [1.0, 0.68, 0.0, 1.0];
pub const COLOR_ORANGE: Vec4 = [1.0, 0.43, 0.0, 1.0];
pub const COLOR_RED: Vec4 = [1.0, 0.0, 0.0, 1.0];
pub const COLOR_DIM: Vec4 = [0.0, 0.0, 0.0, 0.25];
pub const COLOR_MD_GREY: Vec4 = [0.5, 0.5, 0.5, 1.0];
pub const PULSE_COLOR: Vec4 = [1.0, 1.0, 1.0, 1.0];
pub const TEXT_COLOR_DISABLED: Vec4 = [0.5, 0.5, 0.5, 1.0];
pub const TEXT_COLOR_NORMAL: Vec4 = [1.0, 0.43, 0.0, 1.0];
pub const TEXT_COLOR_HIGHLIGHT: Vec4 = [1.0, 1.0, 0.0, 1.0];
pub const LISTBAR_COLOR: Vec4 = [1.0, 0.43, 0.0, 0.30];
pub const TEXT_COLOR_STATUS: Vec4 = [1.0, 1.0, 1.0, 1.0];

/// Shader handles used by menu widgets (`sliderBar`/`sliderButton_*`).
#[derive(Clone, Copy, Debug, Default)]
pub struct MenuShaders {
    pub slider_bar: i32,
    pub slider_button_0: i32,
    pub slider_button_1: i32,
}

pub const K_TAB: i32 = 9;
pub const K_ENTER: i32 = 13;
pub const K_ESCAPE: i32 = 27;
pub const K_UPARROW: i32 = 132;
pub const K_DOWNARROW: i32 = 133;
pub const K_LEFTARROW: i32 = 134;
pub const K_RIGHTARROW: i32 = 135;
pub const K_PGDN: i32 = 141;
pub const K_PGUP: i32 = 142;
pub const K_HOME: i32 = 143;
pub const K_END: i32 = 144;
pub const K_F11: i32 = 155;
pub const K_F12: i32 = 156;
pub const K_KP_HOME: i32 = 160;
pub const K_KP_UPARROW: i32 = 161;
pub const K_KP_PGUP: i32 = 162;
pub const K_KP_LEFTARROW: i32 = 163;
pub const K_KP_RIGHTARROW: i32 = 165;
pub const K_KP_END: i32 = 166;
pub const K_KP_DOWNARROW: i32 = 167;
pub const K_KP_PGDN: i32 = 168;
pub const K_KP_ENTER: i32 = 169;
pub const K_CTRL: i32 = 137;
pub const K_SHIFT: i32 = 138;
pub const K_INS: i32 = 139;
pub const K_DEL: i32 = 140;
pub const K_KP_INS: i32 = 170;
pub const K_KP_DEL: i32 = 171;
pub const K_MOUSE1: i32 = 178;
pub const K_MOUSE2: i32 = 179;
pub const K_MOUSE3: i32 = 180;
pub const K_MWHEELDOWN: i32 = 183;
pub const K_MWHEELUP: i32 = 184;
pub const K_JOY1: i32 = 185;
pub const K_JOY2: i32 = 186;
pub const K_JOY3: i32 = 187;
pub const K_JOY4: i32 = 188;
pub const K_AUX1: i32 = 217;
pub const K_AUX16: i32 = 232;

/// Callback invoked with an item and a `QM_*` notification.
pub type MenuCallback = fn(&mut MenuItem, i32);

/// Editable text field state (`mfield_t`).
#[derive(Clone, Debug, Default)]
pub struct MField {
    pub cursor: i32,
    pub scroll: i32,
    pub width_in_chars: i32,
    pub buffer: Vec<u8>,
    pub maxchars: i32,
}

impl MField {
    #[must_use]
    pub fn new(width_in_chars: i32, maxchars: i32) -> Self {
        Self {
            cursor: 0,
            scroll: 0,
            width_in_chars,
            buffer: Vec::with_capacity(MAX_EDIT_LINE),
            maxchars,
        }
    }

    #[must_use]
    pub fn len(&self) -> i32 {
        i32::try_from(self.buffer.len()).unwrap_or(i32::MAX)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    #[must_use]
    pub fn as_str_bytes(&self) -> &[u8] {
        &self.buffer
    }

    /// `MField_Clear`.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
        self.scroll = 0;
    }

    /// `MField_Paste` processing of a clipboard byte slice.
    pub fn paste(&mut self, paste: &[u8], overstrike: bool) {
        for &byte in paste {
            if byte == 0 {
                break;
            }
            self.char_event(i32::from(byte), overstrike, None);
        }
    }

    /// `MField_KeyDownEvent`; `shift_down`/`ctrl_down` mirror `trap_Key_IsDown`.
    pub fn key_down_event(
        &mut self,
        key: i32,
        shift_down: bool,
        ctrl_down: bool,
        overstrike_mode: &mut bool,
        paste: Option<&[u8]>,
    ) {
        if (key == K_INS || key == K_KP_INS) && shift_down {
            if let Some(data) = paste {
                self.paste(data, *overstrike_mode);
            }
            return;
        }
        let len = self.len();
        if key == K_DEL || key == K_KP_DEL {
            if self.cursor < len {
                let idx = usize::try_from(self.cursor).unwrap_or(0);
                if idx < self.buffer.len() {
                    self.buffer.remove(idx);
                }
            }
            return;
        }
        if key == K_RIGHTARROW || key == K_KP_RIGHTARROW {
            if self.cursor < len {
                self.cursor += 1;
            }
            if self.cursor >= self.scroll + self.width_in_chars && self.cursor <= len {
                self.scroll += 1;
            }
            return;
        }
        if key == K_LEFTARROW || key == K_KP_LEFTARROW {
            if self.cursor > 0 {
                self.cursor -= 1;
            }
            if self.cursor < self.scroll {
                self.scroll -= 1;
            }
            return;
        }
        let lower = if (i32::from(b'A')..=i32::from(b'Z')).contains(&key) {
            key + (i32::from(b'a') - i32::from(b'A'))
        } else {
            key
        };
        if key == K_HOME || key == K_KP_HOME || (lower == i32::from(b'a') && ctrl_down) {
            self.cursor = 0;
            self.scroll = 0;
            return;
        }
        if key == K_END || key == K_KP_END || (lower == i32::from(b'e') && ctrl_down) {
            self.cursor = len;
            self.scroll = len - self.width_in_chars + 1;
            if self.scroll < 0 {
                self.scroll = 0;
            }
            return;
        }
        if key == K_INS || key == K_KP_INS {
            *overstrike_mode = !*overstrike_mode;
        }
    }

    /// `MField_CharEvent`.
    pub fn char_event(&mut self, ch: i32, overstrike: bool, paste: Option<&[u8]>) {
        if ch == i32::from(b'v') - i32::from(b'a') + 1 {
            if let Some(data) = paste {
                self.paste(data, overstrike);
            }
            return;
        }
        if ch == i32::from(b'c') - i32::from(b'a') + 1 {
            self.clear();
            return;
        }
        let len = self.len();
        if ch == i32::from(b'h') - i32::from(b'a') + 1 {
            if self.cursor > 0 {
                let idx = usize::try_from(self.cursor - 1).unwrap_or(0);
                if idx < self.buffer.len() {
                    self.buffer.remove(idx);
                }
                self.cursor -= 1;
                if self.cursor < self.scroll {
                    self.scroll -= 1;
                }
            }
            return;
        }
        if ch == i32::from(b'a') - i32::from(b'a') + 1 {
            self.cursor = 0;
            self.scroll = 0;
            return;
        }
        if ch == i32::from(b'e') - i32::from(b'a') + 1 {
            self.cursor = len;
            self.scroll = self.cursor - self.width_in_chars + 1;
            if self.scroll < 0 {
                self.scroll = 0;
            }
            return;
        }
        if ch < 32 {
            return;
        }
        let max_line = i32::try_from(MAX_EDIT_LINE - 1).unwrap_or(255);
        if overstrike {
            if self.cursor == max_line || (self.maxchars != 0 && self.cursor >= self.maxchars) {
                return;
            }
        } else {
            if len == max_line || (self.maxchars != 0 && len >= self.maxchars) {
                return;
            }
            let idx = usize::try_from(self.cursor)
                .unwrap_or(0)
                .min(self.buffer.len());
            self.buffer.insert(idx, 0);
        }
        let cursor_idx = usize::try_from(self.cursor).unwrap_or(0);
        let byte = u8::try_from(ch).unwrap_or(0);
        if cursor_idx < self.buffer.len() {
            self.buffer[cursor_idx] = byte;
        } else {
            self.buffer.push(byte);
        }
        if self.maxchars == 0 || self.cursor < self.maxchars - 1 {
            self.cursor += 1;
        }
        if self.cursor >= self.width_in_chars {
            self.scroll += 1;
        }
        if self.cursor == len + 1 {
            let idx = usize::try_from(self.cursor).unwrap_or(0);
            if idx < self.buffer.len() {
                self.buffer[idx] = 0;
            }
        }
    }
}

/// Shared widget header (`menucommon_s`).
#[derive(Clone, Debug, Default)]
pub struct MenuCommon {
    pub id: i32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub menu_position: i32,
    pub flags: u32,
}

/// Text widget variant (`menutext_s` style).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextKind {
    #[default]
    Text,
    Proportional,
    Banner,
}

/// Bitmap widget data (`menubitmap_s`).
#[derive(Clone, Debug, Default)]
pub struct BitmapData {
    pub focuspic: String,
    pub errorpic: String,
    pub shader: i32,
    pub focus_shader: i32,
    pub width: i32,
    pub height: i32,
    pub focus_color: Option<Vec4>,
}

/// Widget-specific payload.
#[derive(Clone, Debug, Default)]
pub enum MenuKind {
    #[default]
    Null,
    Action,
    Slider {
        minvalue: f32,
        maxvalue: f32,
        curvalue: f32,
        range: f32,
    },
    SpinControl {
        curvalue: i32,
        itemnames: Vec<String>,
    },
    RadioButton {
        curvalue: i32,
    },
    ScrollList {
        oldvalue: i32,
        curvalue: i32,
        top: i32,
        itemnames: Vec<String>,
        width: i32,
        height: i32,
        columns: i32,
        separation: i32,
    },
    Text {
        string: String,
        style: i32,
        color: Vec4,
        text_kind: TextKind,
    },
    Bitmap(BitmapData),
    Field {
        field: MField,
    },
}

/// One menu item (`menucommon_s` + subclass payload).
#[derive(Clone, Debug, Default)]
pub struct MenuItem {
    pub common: MenuCommon,
    pub kind: MenuKind,
    pub callback: Option<MenuCallback>,
    pub statusbar: Option<MenuCallback>,
}

impl MenuItem {
    #[must_use]
    pub fn type_id(&self) -> i32 {
        match self.kind {
            MenuKind::Null => MTYPE_NULL,
            MenuKind::Action => MTYPE_ACTION,
            MenuKind::Slider { .. } => MTYPE_SLIDER,
            MenuKind::SpinControl { .. } => MTYPE_SPINCONTROL,
            MenuKind::RadioButton { .. } => MTYPE_RADIOBUTTON,
            MenuKind::ScrollList { .. } => MTYPE_SCROLLLIST,
            MenuKind::Text {
                text_kind: TextKind::Text,
                ..
            } => MTYPE_TEXT,
            MenuKind::Text {
                text_kind: TextKind::Proportional,
                ..
            } => MTYPE_PTEXT,
            MenuKind::Text {
                text_kind: TextKind::Banner,
                ..
            } => MTYPE_BTEXT,
            MenuKind::Bitmap(_) => MTYPE_BITMAP,
            MenuKind::Field { .. } => MTYPE_FIELD,
        }
    }
}

/// Menu framework (`menuframework_s`).
#[derive(Clone, Debug, Default)]
pub struct MenuFramework {
    pub cursor: i32,
    pub cursor_prev: i32,
    pub items: Vec<MenuItem>,
    pub wrap_around: bool,
    pub fullscreen: bool,
    pub show_logo: bool,
}

/// Errors from menu setup/operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuError {
    /// More than `MAX_MENUITEMS` items.
    TooManyItems,
    /// Cursor index outside item list.
    BadCursor,
    /// Unknown widget type.
    UnknownType(i32),
}
impl std::fmt::Display for MenuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyItems => write!(f, "Menu_AddItem: excessive items"),
            Self::BadCursor => write!(f, "Menu: bad cursor"),
            Self::UnknownType(t) => write!(f, "Menu_Init: unknown type {t}"),
        }
    }
}
impl std::error::Error for MenuError {}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C menu math uses f32 field sizes with truncating int assignments"
)]
fn f32_from_i32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C menu init math assigns float dimensions to int bounds"
)]
fn i32_from_f32(value: f32) -> i32 {
    value as i32
}

fn to_index(value: i32) -> Option<usize> {
    usize::try_from(value).ok()
}

fn is_printable_key(key: i32) -> bool {
    (0x20..=0x7e).contains(&key)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "printable ASCII key converts to byte"
)]
fn key_byte(key: i32) -> u8 {
    key as u8
}

fn cursor_in_rect(uis: &UiState, x: i32, y: i32, width: i32, height: i32) -> bool {
    !(uis.cursorx < x || uis.cursory < y || uis.cursorx > x + width || uis.cursory > y + height)
}

impl MenuFramework {
    /// Create an empty menu.
    #[must_use]
    pub fn new(fullscreen: bool, show_logo: bool, wrap_around: bool) -> Self {
        Self {
            cursor: 0,
            cursor_prev: 0,
            items: Vec::new(),
            wrap_around,
            fullscreen,
            show_logo,
        }
    }

    #[must_use]
    pub fn nitems(&self) -> i32 {
        i32::try_from(self.items.len()).unwrap_or(i32::MAX)
    }

    /// `Menu_AddItem`: append and run default type initialization.
    ///
    /// # Errors
    ///
    /// Returns [`MenuError::TooManyItems`] at capacity or
    /// [`MenuError::UnknownType`] for an unsupported explicit type.
    pub fn add_item(&mut self, mut item: MenuItem) -> Result<(), MenuError> {
        if self.items.len() >= MAX_MENUITEMS {
            return Err(MenuError::TooManyItems);
        }
        let type_id = item.type_id();
        item.common.menu_position = i32::try_from(self.items.len()).unwrap_or(i32::MAX);
        item.common.flags &= !QMF_HASMOUSEFOCUS;
        if item.common.flags & QMF_NODEFAULTINIT == 0 {
            match type_id {
                MTYPE_ACTION => Self::action_init(&mut item),
                MTYPE_SPINCONTROL => Self::spin_control_init(&mut item),
                MTYPE_RADIOBUTTON => Self::radio_button_init(&mut item),
                MTYPE_SLIDER => Self::slider_init(&mut item),
                MTYPE_BITMAP => Self::bitmap_init(&mut item),
                MTYPE_SCROLLLIST => Self::scroll_list_init(&mut item),
                MTYPE_TEXT | MTYPE_BTEXT => item.common.flags |= QMF_INACTIVE,
                MTYPE_PTEXT => Self::ptext_init(&mut item),
                MTYPE_FIELD => {
                    let len = i32::try_from(item.common.name.len()).unwrap_or(0);
                    item.common.left = item.common.x - (len + 1) * SMALLCHAR_WIDTH;
                    item.common.right = item.common.x + 8 * SMALLCHAR_WIDTH;
                    item.common.top = item.common.y;
                    item.common.bottom = item.common.y + SMALLCHAR_HEIGHT;
                }
                _ => return Err(MenuError::UnknownType(type_id)),
            }
        }
        self.items.push(item);
        Ok(())
    }

    fn action_init(item: &mut MenuItem) {
        let len = i32::try_from(item.common.name.len()).unwrap_or(0);
        item.common.left = item.common.x;
        item.common.right = item.common.x + len * BIGCHAR_WIDTH;
        item.common.top = item.common.y;
        item.common.bottom = item.common.y + BIGCHAR_HEIGHT;
    }

    fn radio_button_init(item: &mut MenuItem) {
        let len = i32::try_from(item.common.name.len()).unwrap_or(0);
        item.common.left = item.common.x - (len + 1) * SMALLCHAR_WIDTH;
        item.common.right = item.common.x + 6 * SMALLCHAR_WIDTH;
        item.common.top = item.common.y;
        item.common.bottom = item.common.y + SMALLCHAR_HEIGHT;
    }

    fn slider_init(item: &mut MenuItem) {
        let len = i32::try_from(item.common.name.len()).unwrap_or(0);
        item.common.left = item.common.x - (len + 1) * SMALLCHAR_WIDTH;
        item.common.right = item.common.x + (SLIDER_RANGE + 3) * SMALLCHAR_WIDTH;
        item.common.top = item.common.y;
        item.common.bottom = item.common.y + SMALLCHAR_HEIGHT;
    }

    fn spin_control_init(item: &mut MenuItem) {
        let name_len = i32::try_from(item.common.name.len()).unwrap_or(0);
        item.common.left = item.common.x - SMALLCHAR_WIDTH - name_len * SMALLCHAR_WIDTH;
        if let MenuKind::SpinControl { itemnames, .. } = &item.kind {
            let max_len = itemnames
                .iter()
                .map(|s| i32::try_from(s.len()).unwrap_or(0))
                .max()
                .unwrap_or(0);
            item.common.right = item.common.x + (max_len + 1) * SMALLCHAR_WIDTH;
        }
        item.common.top = item.common.y;
        item.common.bottom = item.common.y + SMALLCHAR_HEIGHT;
    }

    fn scroll_list_init(item: &mut MenuItem) {
        if let MenuKind::ScrollList {
            width,
            height,
            columns,
            separation,
            ..
        } = &mut item.kind
        {
            if *columns == 0 {
                *columns = 1;
                *separation = 0;
            } else if *separation == 0 {
                *separation = 3;
            }
            let w = ((*width + *separation) * *columns - *separation) * SMALLCHAR_WIDTH;
            item.common.left = item.common.x;
            item.common.top = item.common.y;
            item.common.right = item.common.x + w;
            item.common.bottom = item.common.y + *height * SMALLCHAR_HEIGHT;
            if item.common.flags & QMF_CENTER_JUSTIFY != 0 {
                item.common.left -= w / 2;
                item.common.right -= w / 2;
            }
        }
    }

    fn ptext_init(item: &mut MenuItem) {
        if let MenuKind::Text { string, style, .. } = &item.kind {
            let size_scale = crate::text::ui_proportional_size_scale(*style);
            let w = i32_from_f32(
                f32_from_i32(crate::text::ui_proportional_string_width(string.as_bytes()))
                    * size_scale,
            );
            let h = i32_from_f32(f32_from_i32(PROP_HEIGHT) * size_scale);
            let mut x = item.common.x;
            if item.common.flags & QMF_RIGHT_JUSTIFY != 0 {
                x -= w;
            } else if item.common.flags & QMF_CENTER_JUSTIFY != 0 {
                x -= w / 2;
            }
            item.common.left =
                i32_from_f32(f32_from_i32(x) - f32_from_i32(PROP_GAP_WIDTH) * size_scale);
            item.common.right =
                i32_from_f32(f32_from_i32(x + w) + f32_from_i32(PROP_GAP_WIDTH) * size_scale);
            item.common.top = item.common.y;
            item.common.bottom = item.common.y + h;
        }
    }

    fn bitmap_init(item: &mut MenuItem) {
        if let MenuKind::Bitmap(bitmap) = &mut item.kind {
            let mut x = item.common.x;
            let y = item.common.y;
            let w = bitmap.width.abs();
            let h = bitmap.height.abs();
            if item.common.flags & QMF_RIGHT_JUSTIFY != 0 {
                x -= w;
            } else if item.common.flags & QMF_CENTER_JUSTIFY != 0 {
                x -= w / 2;
            }
            item.common.left = x;
            item.common.right = x + w;
            item.common.top = y;
            item.common.bottom = y + h;
            bitmap.shader = 0;
            bitmap.focus_shader = 0;
        }
    }

    /// `Menu_CursorMoved`: notify previous/current items on focus changes.
    pub fn cursor_moved(&mut self) {
        if self.cursor_prev == self.cursor {
            return;
        }
        if let Some(idx) = to_index(self.cursor_prev)
            && idx < self.items.len()
            && let Some(cb) = self.items[idx].callback
        {
            cb(&mut self.items[idx], QM_LOSTFOCUS);
        }
        if let Some(idx) = to_index(self.cursor)
            && idx < self.items.len()
            && let Some(cb) = self.items[idx].callback
        {
            cb(&mut self.items[idx], QM_GOTFOCUS);
        }
    }

    /// `Menu_SetCursor`: ignore grayed/inactive targets.
    ///
    /// # Errors
    ///
    /// Returns [`MenuError::BadCursor`] when the index is out of range.
    pub fn set_cursor(&mut self, cursor: i32) -> Result<(), MenuError> {
        let Some(idx) = to_index(cursor) else {
            return Err(MenuError::BadCursor);
        };
        if idx >= self.items.len() {
            return Err(MenuError::BadCursor);
        }
        if self.items[idx].common.flags & (QMF_GRAYED | QMF_INACTIVE) != 0 {
            return Ok(());
        }
        self.cursor_prev = self.cursor;
        self.cursor = cursor;
        self.cursor_moved();
        Ok(())
    }

    /// `Menu_SetCursorToItem`: focus the item with the matching `id`.
    ///
    /// # Errors
    ///
    /// Returns [`MenuError::BadCursor`] when no item has that id.
    pub fn set_cursor_to_item(&mut self, id: i32) -> Result<(), MenuError> {
        let Some(index) = self.items.iter().position(|item| item.common.id == id) else {
            return Err(MenuError::BadCursor);
        };
        let cursor = i32::try_from(index).unwrap_or(i32::MAX);
        self.set_cursor(cursor)
    }

    /// `Menu_AdjustCursor`: skip inactive/grayed/mouse-only items with optional wrap.
    pub fn adjust_cursor(&mut self, dir: i32) {
        let mut wrapped = false;
        loop {
            while let Some(idx) = to_index(self.cursor)
                && idx < self.items.len()
            {
                let flags = self.items[idx].common.flags;
                if flags & (QMF_GRAYED | QMF_MOUSEONLY | QMF_INACTIVE) != 0 {
                    self.cursor += dir;
                } else {
                    break;
                }
            }
            if dir == 1 {
                if self.cursor >= self.nitems() {
                    if self.wrap_around {
                        if wrapped {
                            self.cursor = self.cursor_prev;
                            return;
                        }
                        self.cursor = 0;
                        wrapped = true;
                        continue;
                    }
                    self.cursor = self.cursor_prev;
                }
            } else if self.cursor < 0 {
                if self.wrap_around {
                    if wrapped {
                        self.cursor = self.cursor_prev;
                        return;
                    }
                    self.cursor = self.nitems() - 1;
                    wrapped = true;
                    continue;
                }
                self.cursor = self.cursor_prev;
            }
            return;
        }
    }

    /// `Menu_ItemAtCursor`.
    #[must_use]
    pub fn item_at_cursor(&self) -> Option<&MenuItem> {
        to_index(self.cursor).and_then(|idx| self.items.get(idx))
    }

    /// `Menu_ActivateItem`: invoke callback with `QM_ACTIVATED` and return sound.
    pub fn activate_item(&mut self, index: i32) -> i32 {
        let Some(item) = usize::try_from(index)
            .ok()
            .and_then(|i| self.items.get_mut(i))
        else {
            return 0;
        };
        if let Some(cb) = item.callback {
            cb(item, QM_ACTIVATED);
            if item.common.flags & QMF_SILENT == 0 {
                return MENU_MOVE_SOUND;
            }
        }
        0
    }

    /// `Menu_DefaultKey`: widget key routing plus cursor navigation/activation.
    /// `K_ESCAPE`/`K_MOUSE2` returns [`MENU_OUT_SOUND`]; caller pops the menu.
    pub fn default_key(&mut self, key: i32, uis: &UiState) -> i32 {
        if key == K_ESCAPE || key == K_MOUSE2 {
            return MENU_OUT_SOUND;
        }
        if self.items.is_empty() {
            return 0;
        }
        let item_index = self.cursor;
        if let Some(idx) = to_index(item_index)
            && idx < self.items.len()
        {
            let flags = self.items[idx].common.flags;
            if flags & (QMF_GRAYED | QMF_INACTIVE) == 0 {
                let sound = match self.items[idx].type_id() {
                    MTYPE_SPINCONTROL => self.spin_control_key(idx, key),
                    MTYPE_RADIOBUTTON => self.radio_button_key(idx, key),
                    MTYPE_SLIDER => self.slider_key(idx, key, uis),
                    MTYPE_SCROLLLIST => self.scroll_list_key(idx, key, uis),
                    _ => 0,
                };
                if sound != 0 {
                    return sound;
                }
            }
        }
        let current_index = to_index(item_index).filter(|&idx| idx < self.items.len());
        let item_is_activatable = current_index.is_some_and(|idx| {
            self.items[idx].common.flags & (QMF_MOUSEONLY | QMF_GRAYED | QMF_INACTIVE) == 0
        });
        let item_has_mouse_focus = item_is_activatable
            && current_index
                .is_some_and(|idx| self.items[idx].common.flags & QMF_HASMOUSEFOCUS != 0);
        match key {
            K_KP_UPARROW | K_UPARROW => {
                let cursor_prev = self.cursor;
                self.cursor_prev = self.cursor;
                self.cursor -= 1;
                self.adjust_cursor(-1);
                if cursor_prev != self.cursor {
                    self.cursor_moved();
                    return MENU_MOVE_SOUND;
                }
            }
            K_TAB | K_KP_DOWNARROW | K_DOWNARROW => {
                let cursor_prev = self.cursor;
                self.cursor_prev = self.cursor;
                self.cursor += 1;
                self.adjust_cursor(1);
                if cursor_prev != self.cursor {
                    self.cursor_moved();
                    return MENU_MOVE_SOUND;
                }
            }
            K_MOUSE1 | K_MOUSE3 => {
                if item_has_mouse_focus {
                    return self.activate_item(item_index);
                }
            }
            K_KP_ENTER | K_ENTER => {
                if item_is_activatable {
                    return self.activate_item(item_index);
                }
            }
            key if ((K_JOY1..=K_JOY4).contains(&key) || (K_AUX1..=K_AUX16).contains(&key))
                && item_is_activatable =>
            {
                return self.activate_item(item_index);
            }
            _ => {}
        }
        0
    }

    fn spin_control_key(&mut self, idx: usize, key: i32) -> i32 {
        let mut sound = 0;
        if let MenuKind::SpinControl {
            curvalue,
            itemnames,
        } = &mut self.items[idx].kind
        {
            let numitems = i32::try_from(itemnames.len()).unwrap_or(0);
            match key {
                K_KP_RIGHTARROW | K_RIGHTARROW | K_MOUSE1 => {
                    *curvalue += 1;
                    if *curvalue >= numitems {
                        *curvalue = 0;
                    }
                    sound = MENU_MOVE_SOUND;
                }
                K_KP_LEFTARROW | K_LEFTARROW => {
                    *curvalue -= 1;
                    if *curvalue < 0 {
                        *curvalue = numitems - 1;
                    }
                    sound = MENU_MOVE_SOUND;
                }
                _ => {}
            }
        }
        if sound != 0
            && let Some(cb) = self.items[idx].callback
        {
            cb(&mut self.items[idx], QM_ACTIVATED);
        }
        sound
    }

    fn radio_button_key(&mut self, idx: usize, key: i32) -> i32 {
        let flags = self.items[idx].common.flags;
        if key == K_MOUSE1 && flags & QMF_HASMOUSEFOCUS == 0 {
            return 0;
        }
        if !matches!(
            key,
            K_MOUSE1
                | K_JOY1
                | K_JOY2
                | K_JOY3
                | K_JOY4
                | K_ENTER
                | K_KP_ENTER
                | K_KP_LEFTARROW
                | K_LEFTARROW
                | K_KP_RIGHTARROW
                | K_RIGHTARROW
        ) {
            return 0;
        }
        if let MenuKind::RadioButton { curvalue } = &mut self.items[idx].kind {
            *curvalue = i32::from(*curvalue == 0);
        }
        if let Some(cb) = self.items[idx].callback {
            cb(&mut self.items[idx], QM_ACTIVATED);
        }
        MENU_MOVE_SOUND
    }

    #[expect(
        clippy::float_cmp,
        reason = "C Slider_Key compares curvalue to oldvalue with exact float equality"
    )]
    fn slider_key(&mut self, idx: usize, key: i32, uis: &UiState) -> i32 {
        let mut sound = 0;
        let item_x = self.items[idx].common.x;
        if let MenuKind::Slider {
            minvalue,
            maxvalue,
            curvalue,
            ..
        } = &mut self.items[idx].kind
        {
            match key {
                K_MOUSE1 => {
                    let x = uis.cursorx - item_x - 2 * SMALLCHAR_WIDTH;
                    let oldvalue = *curvalue;
                    let range = f32_from_i32(SLIDER_RANGE * SMALLCHAR_WIDTH);
                    *curvalue = (f32_from_i32(x) / range) * (*maxvalue - *minvalue) + *minvalue;
                    if *curvalue < *minvalue {
                        *curvalue = *minvalue;
                    } else if *curvalue > *maxvalue {
                        *curvalue = *maxvalue;
                    }
                    sound = if *curvalue == oldvalue {
                        0
                    } else {
                        MENU_MOVE_SOUND
                    };
                }
                K_KP_LEFTARROW | K_LEFTARROW => {
                    if *curvalue > *minvalue {
                        *curvalue -= 1.0;
                        sound = MENU_MOVE_SOUND;
                    } else {
                        sound = MENU_BUZZ_SOUND;
                    }
                }
                K_KP_RIGHTARROW | K_RIGHTARROW => {
                    if *curvalue < *maxvalue {
                        *curvalue += 1.0;
                        sound = MENU_MOVE_SOUND;
                    } else {
                        sound = MENU_BUZZ_SOUND;
                    }
                }
                _ => {}
            }
        }
        if sound != 0
            && let Some(cb) = self.items[idx].callback
        {
            cb(&mut self.items[idx], QM_ACTIVATED);
        }
        sound
    }

    #[expect(
        clippy::too_many_lines,
        reason = "direct port of ScrollList_Key key branches and type-ahead"
    )]
    fn scroll_list_key(&mut self, idx: usize, key: i32, uis: &UiState) -> i32 {
        let item = &mut self.items[idx];
        let flags = item.common.flags;
        let x0 = item.common.x;
        let y0 = item.common.y;
        let has_callback = item.callback.is_some();
        let mut notify = false;
        let sound;
        {
            let MenuKind::ScrollList {
                oldvalue,
                curvalue,
                top,
                itemnames,
                width,
                height,
                columns,
                separation,
            } = &mut item.kind
            else {
                return 0;
            };
            let numitems = i32::try_from(itemnames.len()).unwrap_or(0);
            let mut result = 0_i32;
            match key {
                K_MOUSE1 => {
                    if flags & QMF_HASMOUSEFOCUS != 0 {
                        let w = ((*width + *separation) * *columns - *separation) * SMALLCHAR_WIDTH;
                        let mut x = x0;
                        if flags & QMF_CENTER_JUSTIFY != 0 {
                            x -= w / 2;
                        }
                        if cursor_in_rect(uis, x, y0, w, *height * SMALLCHAR_HEIGHT) {
                            let mouse_col = (uis.cursorx - x) / SMALLCHAR_WIDTH;
                            let column = mouse_col / (*width + *separation);
                            let mouse_row = (uis.cursory - y0) / SMALLCHAR_HEIGHT;
                            let index = column * *height + mouse_row;
                            if *top + index < numitems {
                                let old = *curvalue;
                                *oldvalue = old;
                                *curvalue = *top + index;
                                if *oldvalue != *curvalue && has_callback {
                                    result = MENU_MOVE_SOUND;
                                    notify = true;
                                }
                            }
                        }
                        if result == 0 {
                            result = MENU_NULL_SOUND;
                        }
                    }
                }
                K_KP_HOME | K_HOME => {
                    *oldvalue = *curvalue;
                    *curvalue = 0;
                    *top = 0;
                    if *oldvalue != *curvalue && has_callback {
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    } else {
                        result = MENU_BUZZ_SOUND;
                    }
                }
                K_KP_END | K_END => {
                    *oldvalue = *curvalue;
                    *curvalue = numitems - 1;
                    if *columns > 1 {
                        let c = (*curvalue / *height + 1) * *height;
                        *top = c - *columns * *height;
                    } else {
                        *top = *curvalue - (*height - 1);
                    }
                    if *top < 0 {
                        *top = 0;
                    }
                    if *oldvalue != *curvalue && has_callback {
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    } else {
                        result = MENU_BUZZ_SOUND;
                    }
                }
                K_PGUP | K_KP_PGUP => {
                    if *columns > 1 {
                        result = MENU_NULL_SOUND;
                    } else if *curvalue > 0 {
                        *oldvalue = *curvalue;
                        *curvalue -= *height - 1;
                        if *curvalue < 0 {
                            *curvalue = 0;
                        }
                        *top = *curvalue;
                        if *top < 0 {
                            *top = 0;
                        }
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    } else {
                        result = MENU_BUZZ_SOUND;
                    }
                }
                K_PGDN | K_KP_PGDN => {
                    if *columns > 1 {
                        result = MENU_NULL_SOUND;
                    } else if *curvalue < numitems - 1 {
                        *oldvalue = *curvalue;
                        *curvalue += *height - 1;
                        if *curvalue > numitems - 1 {
                            *curvalue = numitems - 1;
                        }
                        *top = *curvalue - (*height - 1);
                        if *top < 0 {
                            *top = 0;
                        }
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    } else {
                        result = MENU_BUZZ_SOUND;
                    }
                }
                K_MWHEELUP => {
                    if *columns > 1 {
                        result = MENU_NULL_SOUND;
                    } else if *top > 0 {
                        let scroll = if *height < 6 { 1 } else { 3 };
                        *top -= scroll;
                        if *top < 0 {
                            *top = 0;
                        }
                        result = MENU_NULL_SOUND;
                        notify = true;
                    } else {
                        result = MENU_BUZZ_SOUND;
                    }
                }
                K_MWHEELDOWN => {
                    if *columns > 1 {
                        result = MENU_NULL_SOUND;
                    } else if *top < numitems - *height {
                        let scroll = if *height < 6 { 1 } else { 3 };
                        *top += scroll;
                        if *top > numitems - *height {
                            *top = numitems - *height;
                        }
                        result = MENU_NULL_SOUND;
                        notify = true;
                    } else {
                        result = MENU_BUZZ_SOUND;
                    }
                }
                K_KP_UPARROW | K_UPARROW => {
                    if *curvalue == 0 {
                        result = MENU_BUZZ_SOUND;
                    } else {
                        *oldvalue = *curvalue;
                        *curvalue -= 1;
                        if *curvalue < *top {
                            if *columns == 1 {
                                *top -= 1;
                            } else {
                                *top -= *height;
                            }
                        }
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    }
                }
                K_KP_DOWNARROW | K_DOWNARROW => {
                    if *curvalue == numitems - 1 {
                        result = MENU_BUZZ_SOUND;
                    } else {
                        *oldvalue = *curvalue;
                        *curvalue += 1;
                        if *curvalue >= *top + *columns * *height {
                            if *columns == 1 {
                                *top += 1;
                            } else {
                                *top += *height;
                            }
                        }
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    }
                }
                K_KP_LEFTARROW | K_LEFTARROW => {
                    if *columns == 1 {
                        result = MENU_NULL_SOUND;
                    } else if *curvalue < *height {
                        result = MENU_BUZZ_SOUND;
                    } else {
                        *oldvalue = *curvalue;
                        *curvalue -= *height;
                        if *curvalue < *top {
                            *top -= *height;
                        }
                        result = MENU_MOVE_SOUND;
                        notify = true;
                    }
                }
                K_KP_RIGHTARROW | K_RIGHTARROW => {
                    if *columns == 1 {
                        result = MENU_NULL_SOUND;
                    } else {
                        let c = *curvalue + *height;
                        if c >= numitems {
                            result = MENU_BUZZ_SOUND;
                        } else {
                            *oldvalue = *curvalue;
                            *curvalue = c;
                            if *curvalue > *top + *columns * *height - 1 {
                                *top += *height;
                            }
                            result = MENU_MOVE_SOUND;
                            notify = true;
                        }
                    }
                }
                _ => {
                    if is_printable_key(key) {
                        let mut try_key = key;
                        if (i32::from(b'A')..=i32::from(b'Z')).contains(&try_key) {
                            try_key -= i32::from(b'A') - i32::from(b'a');
                        }
                        let needle = key_byte(try_key);
                        for step in 1..=numitems {
                            let j = (*curvalue + step) % numitems.max(1);
                            let Some(name) = itemnames.get(usize::try_from(j).unwrap_or(0)) else {
                                continue;
                            };
                            let Some(&first) = name.as_bytes().first() else {
                                continue;
                            };
                            let c = first.to_ascii_lowercase();
                            if c == needle {
                                if j < *top {
                                    *top = j;
                                } else if j > *top + *height - 1 {
                                    *top = (j + 1) - *height;
                                }
                                if *curvalue == j {
                                    result = MENU_BUZZ_SOUND;
                                } else {
                                    *oldvalue = *curvalue;
                                    *curvalue = j;
                                    result = MENU_MOVE_SOUND;
                                    notify = has_callback;
                                }
                                break;
                            }
                        }
                        if result == 0 {
                            result = MENU_BUZZ_SOUND;
                        }
                    }
                }
            }
            sound = result;
        }
        if notify
            && has_callback
            && let Some(cb) = self.items[idx].callback
        {
            cb(&mut self.items[idx], QM_GOTFOCUS);
        }
        sound
    }
}

impl MenuFramework {
    /// `Menu_Draw`: draw all visible items and the cursor statusbar callback.
    pub fn draw(&mut self, render: &mut impl UiSys, uis: &UiState, shaders: &MenuShaders) {
        let cursor = self.cursor;
        for item in &mut self.items {
            if item.common.flags & QMF_HIDDEN != 0 {
                continue;
            }
            let focus = cursor == item.common.menu_position;
            item.draw(render, uis, focus, shaders);
        }
        if let Some(item) = to_index(cursor).and_then(|idx| self.items.get_mut(idx))
            && let Some(statusbar) = item.statusbar
        {
            statusbar(item, 0);
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "direct port of ui_qmenu.c widget draw routines and C float checks"
)]
impl MenuItem {
    /// Draw one widget according to its `MTYPE_*` payload.
    pub fn draw(
        &mut self,
        render: &mut impl UiSys,
        uis: &UiState,
        focus: bool,
        shaders: &MenuShaders,
    ) {
        // Avoid borrowing `self.kind` and `self.common` simultaneously.
        let flags = self.common.flags;
        let x = self.common.x;
        let y = self.common.y;
        let name = self.common.name.clone();
        let common_left = self.common.left;
        let common_right = self.common.right;
        let common_top = self.common.top;
        let common_bottom = self.common.bottom;
        match &mut self.kind {
            MenuKind::Null => {}
            MenuKind::Action => {
                let mut style = 0;
                let mut color = MENU_TEXT_COLOR;
                if flags & QMF_GRAYED != 0 {
                    color = TEXT_COLOR_DISABLED;
                } else if flags & QMF_PULSEIFFOCUS != 0 && focus {
                    color = TEXT_COLOR_HIGHLIGHT;
                    style = UI_PULSE;
                } else if flags & QMF_HIGHLIGHT_IF_FOCUS != 0 && focus {
                    color = TEXT_COLOR_HIGHLIGHT;
                } else if flags & QMF_BLINK != 0 {
                    style = UI_BLINK;
                    color = TEXT_COLOR_HIGHLIGHT;
                }
                ui_draw_string(render, uis, x, y, name.as_bytes(), UI_LEFT | style, color);
                if focus {
                    ui_draw_char(
                        render,
                        uis,
                        x - BIGCHAR_WIDTH,
                        y,
                        13,
                        UI_LEFT | UI_BLINK,
                        color,
                    );
                }
            }
            MenuKind::RadioButton { curvalue } => {
                let (color, style) = if flags & QMF_GRAYED != 0 {
                    (TEXT_COLOR_DISABLED, UI_LEFT | UI_SMALLFONT)
                } else if focus {
                    (TEXT_COLOR_HIGHLIGHT, UI_LEFT | UI_PULSE | UI_SMALLFONT)
                } else {
                    (TEXT_COLOR_NORMAL, UI_LEFT | UI_SMALLFONT)
                };
                if focus {
                    ui_fill_rect(
                        render,
                        uis,
                        f32_from_i32(common_left),
                        f32_from_i32(common_top),
                        f32_from_i32(common_right - common_left + 1),
                        f32_from_i32(common_bottom - common_top + 1),
                        LISTBAR_COLOR,
                    );
                    ui_draw_char(
                        render,
                        uis,
                        x,
                        y,
                        13,
                        UI_CENTER | UI_BLINK | UI_SMALLFONT,
                        color,
                    );
                }
                if !name.is_empty() {
                    ui_draw_string(
                        render,
                        uis,
                        x - SMALLCHAR_WIDTH,
                        y,
                        name.as_bytes(),
                        UI_RIGHT | UI_SMALLFONT,
                        color,
                    );
                }
                let (shader, label) = if *curvalue == 0 {
                    (uis.rb_off, "off")
                } else {
                    (uis.rb_on, "on")
                };
                ui_draw_handle_pic(
                    render,
                    uis,
                    f32_from_i32(x + SMALLCHAR_WIDTH),
                    f32_from_i32(y + 2),
                    16.0,
                    16.0,
                    shader,
                );
                ui_draw_string(
                    render,
                    uis,
                    x + SMALLCHAR_WIDTH + 16,
                    y,
                    label.as_bytes(),
                    style,
                    color,
                );
            }
            MenuKind::Slider {
                minvalue,
                maxvalue,
                curvalue,
                range,
            } => {
                let (color, style) = if flags & QMF_GRAYED != 0 {
                    (TEXT_COLOR_DISABLED, UI_SMALLFONT)
                } else if focus {
                    (TEXT_COLOR_HIGHLIGHT, UI_SMALLFONT | UI_PULSE)
                } else {
                    (TEXT_COLOR_NORMAL, UI_SMALLFONT)
                };
                ui_draw_string(
                    render,
                    uis,
                    x - SMALLCHAR_WIDTH,
                    y,
                    name.as_bytes(),
                    UI_RIGHT | style,
                    color,
                );
                render.r_set_color(Some(color));
                ui_draw_handle_pic(
                    render,
                    uis,
                    f32_from_i32(x + SMALLCHAR_WIDTH),
                    f32_from_i32(y),
                    96.0,
                    16.0,
                    shaders.slider_bar,
                );
                render.r_set_color(None);
                if *maxvalue > *minvalue {
                    *range = ((*curvalue - *minvalue) / (*maxvalue - *minvalue)).clamp(0.0, 1.0);
                } else {
                    *range = 0.0;
                }
                let button = if style & UI_PULSE != 0 {
                    shaders.slider_button_1
                } else {
                    shaders.slider_button_0
                };
                ui_draw_handle_pic(
                    render,
                    uis,
                    f32_from_i32(
                        x + 2 * SMALLCHAR_WIDTH
                            + i32_from_f32(
                                f32_from_i32((SLIDER_RANGE - 1) * SMALLCHAR_WIDTH) * *range,
                            ),
                    ) - 2.0,
                    f32_from_i32(y - 2),
                    12.0,
                    20.0,
                    button,
                );
            }
            MenuKind::SpinControl {
                curvalue,
                itemnames,
            } => {
                let mut style = UI_SMALLFONT;
                let color = if flags & QMF_GRAYED != 0 {
                    TEXT_COLOR_DISABLED
                } else if focus {
                    style |= UI_PULSE;
                    TEXT_COLOR_HIGHLIGHT
                } else if flags & QMF_BLINK != 0 {
                    style |= UI_BLINK;
                    TEXT_COLOR_HIGHLIGHT
                } else {
                    TEXT_COLOR_NORMAL
                };
                if focus {
                    ui_fill_rect(
                        render,
                        uis,
                        f32_from_i32(common_left),
                        f32_from_i32(common_top),
                        f32_from_i32(common_right - common_left + 1),
                        f32_from_i32(common_bottom - common_top + 1),
                        LISTBAR_COLOR,
                    );
                    ui_draw_char(
                        render,
                        uis,
                        x,
                        y,
                        13,
                        UI_CENTER | UI_BLINK | UI_SMALLFONT,
                        color,
                    );
                }
                ui_draw_string(
                    render,
                    uis,
                    x - SMALLCHAR_WIDTH,
                    y,
                    name.as_bytes(),
                    style | UI_RIGHT,
                    color,
                );
                let text = itemnames
                    .get(usize::try_from(*curvalue).unwrap_or(0))
                    .map_or("", String::as_str);
                ui_draw_string(
                    render,
                    uis,
                    x + SMALLCHAR_WIDTH,
                    y,
                    text.as_bytes(),
                    style | UI_LEFT,
                    color,
                );
            }
            MenuKind::ScrollList {
                curvalue,
                top,
                itemnames,
                width,
                height,
                columns,
                separation,
                ..
            } => {
                let mut cx = x;
                for column in 0..*columns {
                    let mut cy = y;
                    let base = *top + column * *height;
                    for i in base..base + *height {
                        if i >= i32::try_from(itemnames.len()).unwrap_or(i32::MAX) {
                            break;
                        }
                        let (color, mut style) = if i == *curvalue {
                            let mut u = f32_from_i32(x - 2);
                            if flags & QMF_CENTER_JUSTIFY != 0 {
                                u -= f32_from_i32(*width * SMALLCHAR_WIDTH) / 2.0 + 1.0;
                            }
                            ui_fill_rect(
                                render,
                                uis,
                                u,
                                f32_from_i32(cy),
                                f32_from_i32(*width * SMALLCHAR_WIDTH),
                                f32_from_i32(SMALLCHAR_HEIGHT + 2),
                                LISTBAR_COLOR,
                            );
                            if focus {
                                (TEXT_COLOR_HIGHLIGHT, UI_PULSE | UI_LEFT | UI_SMALLFONT)
                            } else {
                                (TEXT_COLOR_HIGHLIGHT, UI_LEFT | UI_SMALLFONT)
                            }
                        } else {
                            (TEXT_COLOR_NORMAL, UI_LEFT | UI_SMALLFONT)
                        };
                        if flags & QMF_CENTER_JUSTIFY != 0 {
                            style |= crate::types::UI_CENTER;
                        }
                        if let Some(text) = itemnames.get(usize::try_from(i).unwrap_or(0)) {
                            ui_draw_string(render, uis, cx, cy, text.as_bytes(), style, color);
                        }
                        cy += SMALLCHAR_HEIGHT;
                    }
                    cx += (*width + *separation) * SMALLCHAR_WIDTH;
                }
            }
            MenuKind::Text {
                string,
                style,
                color,
                text_kind,
            } => {
                let drawcolor = if flags & QMF_GRAYED != 0 {
                    TEXT_COLOR_DISABLED
                } else {
                    *color
                };
                match text_kind {
                    TextKind::Text => {
                        let mut buff = name.clone();
                        buff.push_str(string);
                        ui_draw_string(render, uis, x, y, buff.as_bytes(), *style, drawcolor);
                    }
                    TextKind::Proportional => {
                        let mut drawstyle = *style;
                        if flags & QMF_PULSEIFFOCUS != 0 {
                            if focus {
                                drawstyle |= UI_PULSE;
                            } else {
                                drawstyle |= UI_INVERSE;
                            }
                        }
                        ui_draw_proportional_string(
                            render,
                            uis,
                            x,
                            y,
                            string.as_bytes(),
                            drawstyle,
                            drawcolor,
                        );
                    }
                    TextKind::Banner => {
                        ui_draw_banner_string(
                            render,
                            uis,
                            x,
                            y,
                            string.as_bytes(),
                            *style,
                            drawcolor,
                        );
                    }
                }
            }
            MenuKind::Bitmap(bitmap) => {
                let mut bx = f32_from_i32(x);
                let by = f32_from_i32(y);
                let w = f32_from_i32(bitmap.width);
                let h = f32_from_i32(bitmap.height);
                if flags & QMF_RIGHT_JUSTIFY != 0 {
                    bx -= w;
                } else if flags & QMF_CENTER_JUSTIFY != 0 {
                    bx -= w / 2.0;
                }
                if !name.is_empty() && bitmap.shader == 0 {
                    bitmap.shader = render.r_register_shader_no_mip(&name);
                    if bitmap.shader == 0 && !bitmap.errorpic.is_empty() {
                        bitmap.shader = render.r_register_shader_no_mip(&bitmap.errorpic);
                    }
                }
                if !bitmap.focuspic.is_empty() && bitmap.focus_shader == 0 {
                    bitmap.focus_shader = render.r_register_shader_no_mip(&bitmap.focuspic);
                }
                if flags & QMF_GRAYED != 0 {
                    if bitmap.shader != 0 {
                        render.r_set_color(Some(COLOR_MD_GREY));
                        ui_draw_handle_pic(render, uis, bx, by, w, h, bitmap.shader);
                        render.r_set_color(None);
                    }
                } else {
                    if bitmap.shader != 0 {
                        ui_draw_handle_pic(render, uis, bx, by, w, h, bitmap.shader);
                    }
                    if (flags & (QMF_PULSE | QMF_PULSEIFFOCUS)) != 0 && focus {
                        let mut color = bitmap.focus_color.unwrap_or(PULSE_COLOR);
                        let alpha = 0.5 + 0.5 * (f32_from_i32(uis.realtime) / PULSE_DIVISOR).sin();
                        color[3] = alpha;
                        render.r_set_color(Some(color));
                        ui_draw_handle_pic(render, uis, bx, by, w, h, bitmap.focus_shader);
                        render.r_set_color(None);
                    } else if (flags & QMF_HIGHLIGHT) != 0
                        || ((flags & QMF_HIGHLIGHT_IF_FOCUS) != 0 && focus)
                    {
                        if let Some(color) = bitmap.focus_color {
                            render.r_set_color(Some(color));
                            ui_draw_handle_pic(render, uis, bx, by, w, h, bitmap.focus_shader);
                            render.r_set_color(None);
                        } else {
                            ui_draw_handle_pic(render, uis, bx, by, w, h, bitmap.focus_shader);
                        }
                    }
                }
            }
            MenuKind::Field { field } => {
                let (w, style) = if flags & QMF_SMALLFONT != 0 {
                    (SMALLCHAR_WIDTH, UI_SMALLFONT)
                } else {
                    (BIGCHAR_WIDTH, crate::types::UI_BIGFONT)
                };
                let mut draw_style = style;
                let color = if flags & QMF_GRAYED != 0 {
                    TEXT_COLOR_DISABLED
                } else if focus {
                    draw_style |= UI_PULSE;
                    TEXT_COLOR_HIGHLIGHT
                } else {
                    TEXT_COLOR_NORMAL
                };
                if focus {
                    ui_fill_rect(
                        render,
                        uis,
                        f32_from_i32(common_left),
                        f32_from_i32(common_top),
                        f32_from_i32(common_right - common_left + 1),
                        f32_from_i32(common_bottom - common_top + 1),
                        LISTBAR_COLOR,
                    );
                    ui_draw_char(render, uis, x, y, 13, UI_CENTER | UI_BLINK | style, color);
                }
                if !name.is_empty() {
                    ui_draw_string(
                        render,
                        uis,
                        x - w,
                        y,
                        name.as_bytes(),
                        draw_style | UI_RIGHT,
                        color,
                    );
                }
                field.draw(render, uis, x + w, y, draw_style, color);
            }
        }
    }
}

impl MField {
    /// `MField_Draw`: horizontally scrolling field text plus blinking cursor
    /// (insert-mode cursor glyph 10; overstrike glyph 11 is supplied separately).
    pub fn draw(
        &mut self,
        render: &mut impl UiRender,
        uis: &UiState,
        x: i32,
        y: i32,
        style: i32,
        color: Vec4,
    ) {
        let draw_len = self.width_in_chars;
        let len = self.len() + 1;
        let prestep = if len <= draw_len {
            0
        } else {
            if self.scroll + draw_len > len {
                self.scroll = len - draw_len;
                if self.scroll < 0 {
                    self.scroll = 0;
                }
            }
            self.scroll
        };
        let mut draw_len = draw_len;
        if prestep + draw_len > len {
            draw_len = len - prestep;
        }
        if draw_len >= 1024 {
            return;
        }
        let start = usize::try_from(prestep).unwrap_or(0).min(self.buffer.len());
        let take = usize::try_from(draw_len.max(0))
            .unwrap_or(0)
            .min(self.buffer.len().saturating_sub(start));
        let str_slice = &self.buffer[start..start + take];
        ui_draw_string(render, uis, x, y, str_slice, style, color);
        if style & UI_PULSE == 0 {
            return;
        }
        let mut cursor_style = (style & !UI_PULSE) | UI_BLINK;
        let charw = if style & UI_SMALLFONT != 0 {
            SMALLCHAR_WIDTH
        } else if style & crate::types::UI_GIANTFONT != 0 {
            crate::types::GIANTCHAR_WIDTH
        } else {
            BIGCHAR_WIDTH
        };
        let mut cx = x;
        if style & crate::types::UI_CENTER != 0 {
            let n = i32::try_from(str_slice.len()).unwrap_or(0);
            cx -= n * charw / 2;
        } else if style & UI_RIGHT != 0 {
            let n = i32::try_from(str_slice.len()).unwrap_or(0);
            cx -= n * charw;
        }
        cursor_style &= !(crate::types::UI_CENTER | UI_RIGHT);
        ui_draw_char(
            render,
            uis,
            cx + (self.cursor - prestep) * charw,
            y,
            10,
            cursor_style,
            color,
        );
    }
}
