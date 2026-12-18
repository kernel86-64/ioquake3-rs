//! Quake III: Team Arena `.menu` UI script lexer and AST parser.
//!
//! Safe, idiomatic Rust port of the script-parsing half of `code/ui/ui_shared.c`
//! (`Menu_Parse`, `Item_Parse`, `PC_*_Parse`) and `code/ui/ui_main.c`
//! (`Asset_Parse`, `UI_ParseMenu`).

use std::collections::HashMap;
use std::error::Error;
use std::fmt;

/// Maximum recursive `#include` nesting depth permitted by
/// [`parse_menu_with_includes`].
pub const MAX_INCLUDE_DEPTH: usize = 16;

// --- Window flags (`WINDOW_*` from `code/ui/ui_shared.h`) ---

/// Mouse cursor is currently hovering over the window.
pub const WINDOW_MOUSEOVER: u32 = 0x0000_0001;
/// Window holds exclusive keyboard/cursor focus.
pub const WINDOW_HASFOCUS: u32 = 0x0000_0002;
/// Window is visible and should be painted.
pub const WINDOW_VISIBLE: u32 = 0x0000_0004;
/// Window is visible but rendered greyed-out (inactive).
pub const WINDOW_GREY: u32 = 0x0000_0008;
/// Window is purely decorative and ignores mouse/keyboard input.
pub const WINDOW_DECORATION: u32 = 0x0000_0010;
/// Window is currently fading out.
pub const WINDOW_FADINGOUT: u32 = 0x0000_0020;
/// Window is currently fading in.
pub const WINDOW_FADINGIN: u32 = 0x0000_0040;
/// Mouse cursor is over the window's text bounds.
pub const WINDOW_MOUSEOVERTEXT: u32 = 0x0000_0080;
/// Window is animating a transition.
pub const WINDOW_INTRANSITION: u32 = 0x0000_0100;
/// `forecolor` was explicitly specified in the script.
pub const WINDOW_FORECOLORSET: u32 = 0x0000_0200;
/// Horizontal orientation for listboxes and sliders.
pub const WINDOW_HORIZONTAL: u32 = 0x0000_0400;
/// Listbox left/up scroll arrow hover state.
pub const WINDOW_LB_LEFTARROW: u32 = 0x0000_0800;
/// Listbox right/down scroll arrow hover state.
pub const WINDOW_LB_RIGHTARROW: u32 = 0x0000_1000;
/// Listbox scrollbar thumb hover state.
pub const WINDOW_LB_THUMB: u32 = 0x0000_2000;
/// Listbox page-up track hover state.
pub const WINDOW_LB_PGUP: u32 = 0x0000_4000;
/// Listbox page-down track hover state.
pub const WINDOW_LB_PGDN: u32 = 0x0000_8000;
/// Item is orbiting along a path.
pub const WINDOW_ORBITING: u32 = 0x0001_0000;
/// Close the menu when clicking outside its bounds (`outOfBoundsClick`).
pub const WINDOW_OOB_CLICK: u32 = 0x0002_0000;
/// Manually wrapped text (`wrapped`).
pub const WINDOW_WRAPPED: u32 = 0x0004_0000;
/// Automatically wrapped text (`autowrapped`).
pub const WINDOW_AUTOWRAPPED: u32 = 0x0008_0000;
/// Menu is forced open.
pub const WINDOW_FORCED: u32 = 0x0010_0000;
/// Menu behaves as a modal popup (`popup`).
pub const WINDOW_POPUP: u32 = 0x0020_0000;
/// `backcolor` was explicitly specified in the script.
pub const WINDOW_BACKCOLORSET: u32 = 0x0040_0000;
/// Visibility timing flag (unimplemented in original Q3TA).
pub const WINDOW_TIMEDVISIBLE: u32 = 0x0080_0000;

// --- Window styles (`WINDOW_STYLE_*` from `ui/menudef.h`) ---

/// Empty window background (`WINDOW_STYLE_EMPTY`).
pub const WINDOW_STYLE_EMPTY: i32 = 0;
/// Solid color fill (`WINDOW_STYLE_FILLED`).
pub const WINDOW_STYLE_FILLED: i32 = 1;
/// Gradient bar fill (`WINDOW_STYLE_GRADIENT`).
pub const WINDOW_STYLE_GRADIENT: i32 = 2;
/// Shader-textured background (`WINDOW_STYLE_SHADER`).
pub const WINDOW_STYLE_SHADER: i32 = 3;
/// Team-colored background (`WINDOW_STYLE_TEAMCOLOR`).
pub const WINDOW_STYLE_TEAMCOLOR: i32 = 4;
/// Cinematic playback background (`WINDOW_STYLE_CINEMATIC`).
pub const WINDOW_STYLE_CINEMATIC: i32 = 5;

// --- Window borders (`WINDOW_BORDER_*` from `ui/menudef.h`) ---

/// No border (`WINDOW_BORDER_NONE`).
pub const WINDOW_BORDER_NONE: i32 = 0;
/// Full 4-sided border (`WINDOW_BORDER_FULL`).
pub const WINDOW_BORDER_FULL: i32 = 1;
/// Top and bottom borders only (`WINDOW_BORDER_HORZ`).
pub const WINDOW_BORDER_HORZ: i32 = 2;
/// Left and right borders only (`WINDOW_BORDER_VERT`).
pub const WINDOW_BORDER_VERT: i32 = 3;
/// Horizontal gradient-bar border (`WINDOW_BORDER_KCGRADIENT`).
pub const WINDOW_BORDER_KCGRADIENT: i32 = 4;

// --- Item alignments (`ITEM_ALIGN_*` from `ui/menudef.h`) ---

/// Left-aligned text (`ITEM_ALIGN_LEFT`).
pub const ITEM_ALIGN_LEFT: i32 = 0;
/// Center-aligned text (`ITEM_ALIGN_CENTER`).
pub const ITEM_ALIGN_CENTER: i32 = 1;
/// Right-aligned text (`ITEM_ALIGN_RIGHT`).
pub const ITEM_ALIGN_RIGHT: i32 = 2;

// --- Item text styles (`ITEM_TEXTSTYLE_*` from `ui/menudef.h`) ---

/// Normal unstyled text (`ITEM_TEXTSTYLE_NORMAL`).
pub const ITEM_TEXTSTYLE_NORMAL: i32 = 0;
/// Fast-blinking text (`ITEM_TEXTSTYLE_BLINK`).
pub const ITEM_TEXTSTYLE_BLINK: i32 = 1;
/// Slow-pulsing text (`ITEM_TEXTSTYLE_PULSE`).
pub const ITEM_TEXTSTYLE_PULSE: i32 = 2;
/// Drop-shadowed text (`ITEM_TEXTSTYLE_SHADOWED`).
pub const ITEM_TEXTSTYLE_SHADOWED: i32 = 3;
/// Outlined text (`ITEM_TEXTSTYLE_OUTLINED`).
pub const ITEM_TEXTSTYLE_OUTLINED: i32 = 4;
/// Outlined and drop-shadowed text (`ITEM_TEXTSTYLE_OUTLINESHADOWED`).
pub const ITEM_TEXTSTYLE_OUTLINESHADOWED: i32 = 5;
/// Heavily drop-shadowed text (`ITEM_TEXTSTYLE_SHADOWEDMORE`).
pub const ITEM_TEXTSTYLE_SHADOWEDMORE: i32 = 6;

/// Rectangle in virtual 640x480 Team Arena menu coordinates (`rectDef_t`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TaRect {
    /// Horizontal offset from the parent origin.
    pub x: f32,
    /// Vertical offset from the parent origin.
    pub y: f32,
    /// Width of the rectangle.
    pub w: f32,
    /// Height of the rectangle.
    pub h: f32,
}

impl TaRect {
    /// Creates a new rectangle from `x`, `y`, `w`, and `h`.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// Four-component RGBA color (`vec4_t`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TaColor(pub [f32; 4]);

impl TaColor {
    /// Opaque white (`[1.0, 1.0, 1.0, 1.0]`), the default `forecolor` in `Window_Init`.
    pub const WHITE: Self = Self([1.0, 1.0, 1.0, 1.0]);
    /// Transparent black (`[0.0, 0.0, 0.0, 0.0]`).
    pub const ZERO: Self = Self([0.0, 0.0, 0.0, 0.0]);

    /// Creates a color from red, green, blue, and alpha components.
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self([r, g, b, a])
    }

    /// Returns the red channel.
    pub const fn r(self) -> f32 {
        self.0[0]
    }

    /// Returns the green channel.
    pub const fn g(self) -> f32 {
        self.0[1]
    }

    /// Returns the blue channel.
    pub const fn b(self) -> f32 {
        self.0[2]
    }

    /// Returns the alpha channel.
    pub const fn a(self) -> f32 {
        self.0[3]
    }
}

/// Interactive widget type of a Team Arena `itemDef` (`ITEM_TYPE_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum TaItemType {
    /// Simple text display (`ITEM_TYPE_TEXT = 0`).
    #[default]
    Text = 0,
    /// Clickable button (`ITEM_TYPE_BUTTON = 1`).
    Button = 1,
    /// Grouped toggle radio button (`ITEM_TYPE_RADIOBUTTON = 2`).
    RadioButton = 2,
    /// Boolean check box (`ITEM_TYPE_CHECKBOX = 3`).
    CheckBox = 3,
    /// Editable text input bound to a cvar (`ITEM_TYPE_EDITFIELD = 4`).
    EditField = 4,
    /// Drop-down combo box (`ITEM_TYPE_COMBO = 5`).
    Combo = 5,
    /// Scrollable list box (`ITEM_TYPE_LISTBOX = 6`).
    ListBox = 6,
    /// 3D model display (`ITEM_TYPE_MODEL = 7`).
    Model = 7,
    /// Owner-drawn custom widget (`ITEM_TYPE_OWNERDRAW = 8`).
    OwnerDraw = 8,
    /// Numeric-only editable field (`ITEM_TYPE_NUMERICFIELD = 9`).
    NumericField = 9,
    /// Continuous numeric slider (`ITEM_TYPE_SLIDER = 10`).
    Slider = 10,
    /// Yes/No boolean toggle bound to a cvar (`ITEM_TYPE_YESNO = 11`).
    YesNo = 11,
    /// Enumerated multi-choice cvar selector (`ITEM_TYPE_MULTI = 12`).
    Multi = 12,
    /// Key-binding capture control (`ITEM_TYPE_BIND = 13`).
    Bind = 13,
}

impl From<TaItemType> for i32 {
    fn from(value: TaItemType) -> Self {
        match value {
            TaItemType::Text => 0,
            TaItemType::Button => 1,
            TaItemType::RadioButton => 2,
            TaItemType::CheckBox => 3,
            TaItemType::EditField => 4,
            TaItemType::Combo => 5,
            TaItemType::ListBox => 6,
            TaItemType::Model => 7,
            TaItemType::OwnerDraw => 8,
            TaItemType::NumericField => 9,
            TaItemType::Slider => 10,
            TaItemType::YesNo => 11,
            TaItemType::Multi => 12,
            TaItemType::Bind => 13,
        }
    }
}

impl TryFrom<i32> for TaItemType {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Text),
            1 => Ok(Self::Button),
            2 => Ok(Self::RadioButton),
            3 => Ok(Self::CheckBox),
            4 => Ok(Self::EditField),
            5 => Ok(Self::Combo),
            6 => Ok(Self::ListBox),
            7 => Ok(Self::Model),
            8 => Ok(Self::OwnerDraw),
            9 => Ok(Self::NumericField),
            10 => Ok(Self::Slider),
            11 => Ok(Self::YesNo),
            12 => Ok(Self::Multi),
            13 => Ok(Self::Bind),
            other => Err(other),
        }
    }
}

/// Common geometry, style, color, and visibility attributes shared by menus
/// and items (`windowDef_t`).
#[derive(Debug, Clone, PartialEq)]
pub struct TaWindowDef {
    /// Window identifier (`name`).
    pub name: String,
    /// Bounding rectangle (`rect`).
    pub rect: TaRect,
    /// Background fill style (`style`, `WINDOW_STYLE_*`).
    pub style: i32,
    /// Border style (`border`, `WINDOW_BORDER_*`).
    pub border: i32,
    /// Border thickness in virtual pixels (`borderSize`).
    pub border_size: f32,
    /// Bitmask of `WINDOW_*` flags.
    pub flags: u32,
    /// Foreground / text color (`forecolor`).
    pub forecolor: TaColor,
    /// Background fill color (`backcolor`).
    pub backcolor: TaColor,
    /// Border stroke color (`bordercolor`).
    pub bordercolor: TaColor,
    /// Selection / outline highlight color (`outlinecolor`).
    pub outlinecolor: TaColor,
    /// Background shader path (`background`).
    pub background: Option<String>,
    /// Whether the window starts visible (`visible`).
    pub visible: bool,
    /// Optional visibility/action group name (`group`).
    pub group: Option<String>,
    /// Owner-draw routine identifier (`ownerdraw`).
    pub owner_draw: i32,
    /// Bitmask of owner-draw visibility flags (`ownerdrawFlag`).
    pub owner_draw_flags: u32,
}

impl Default for TaWindowDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            rect: TaRect::default(),
            style: WINDOW_STYLE_EMPTY,
            border: WINDOW_BORDER_NONE,
            border_size: 1.0,
            flags: 0,
            forecolor: TaColor::WHITE,
            backcolor: TaColor::ZERO,
            bordercolor: TaColor::ZERO,
            outlinecolor: TaColor::ZERO,
            background: None,
            visible: false,
            group: None,
            owner_draw: 0,
            owner_draw_flags: 0,
        }
    }
}

/// Parsed `{ ... }` UI action script block (used by `action`, `onOpen`,
/// `onClose`, `onESC`, `mouseEnter`, `mouseExit`, `onFocus`, `leaveFocus`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaScriptBlock {
    /// Normalized raw text inside the outer `{ ... }` braces.
    pub raw: String,
    /// `;`-delimited UI script commands, each represented as a token list.
    pub commands: Vec<Vec<String>>,
}

/// Parsed `itemDef { ... }` node (`itemDef_t`).
#[derive(Debug, Clone, PartialEq)]
pub struct TaItemDef {
    /// Shared window properties (`windowDef_t`).
    pub window: TaWindowDef,
    /// Display label (`text`).
    pub text: Option<String>,
    /// Text scale factor (`textscale`, defaults to `0.55` per `Item_Init`).
    pub text_scale: f32,
    /// Horizontal text alignment (`textalign`, `ITEM_ALIGN_*`).
    pub text_align: i32,
    /// Text horizontal offset inside the item rect (`textalignx`).
    pub text_align_x: f32,
    /// Text vertical offset inside the item rect (`textaligny`).
    pub text_align_y: f32,
    /// Text rendering style (`textstyle`, `ITEM_TEXTSTYLE_*`).
    pub text_style: i32,
    /// Widget type (`type`, `ITEM_TYPE_*`).
    pub item_type: TaItemType,
    /// Associated cvar name (`cvar` or `cvarFloat`).
    pub cvar: Option<String>,
    /// Float slider/edit range `(default, min, max)` from `cvarFloat`.
    pub cvar_float_range: Option<(f32, f32, f32)>,
    /// Alternating label/value list from `cvarStrList { ... }`.
    pub cvar_str_list: Vec<String>,
    /// Listbox data feeder identifier (`feeder`, `FEEDER_*`).
    pub feeder: Option<i32>,
    /// Type-specific numeric parameter (`special`).
    pub special: f32,
    /// Click / activation script (`action`).
    pub action: Option<TaScriptBlock>,
    /// Mouse-enter script (`mouseEnter`).
    pub mouse_enter: Option<TaScriptBlock>,
    /// Mouse-exit script (`mouseExit`).
    pub mouse_exit: Option<TaScriptBlock>,
    /// Focus-gained script (`onFocus`).
    pub on_focus: Option<TaScriptBlock>,
    /// Focus-lost script (`leaveFocus`).
    pub leave_focus: Option<TaScriptBlock>,
    /// Whether the item is non-interactive decoration (`decoration`).
    pub decoration: bool,
}

impl Default for TaItemDef {
    fn default() -> Self {
        Self {
            window: TaWindowDef::default(),
            text: None,
            text_scale: 0.55,
            text_align: ITEM_ALIGN_LEFT,
            text_align_x: 0.0,
            text_align_y: 0.0,
            text_style: ITEM_TEXTSTYLE_NORMAL,
            item_type: TaItemType::Text,
            cvar: None,
            cvar_float_range: None,
            cvar_str_list: Vec::new(),
            feeder: None,
            special: 0.0,
            action: None,
            mouse_enter: None,
            mouse_exit: None,
            on_focus: None,
            leave_focus: None,
            decoration: false,
        }
    }
}

/// Parsed `menuDef { ... }` node (`menuDef_t`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TaMenuDef {
    /// Shared window properties (`windowDef_t`).
    pub window: TaWindowDef,
    /// Whether the menu covers the entire screen (`fullscreen`).
    pub full_screen: bool,
    /// Maximum alpha clamp during fade transitions (`fadeClamp`).
    pub fade_clamp: f32,
    /// Milliseconds per fade step (`fadeCycle`).
    pub fade_cycle: i32,
    /// Alpha delta per fade step (`fadeAmount`).
    pub fade_amount: f32,
    /// Color applied to focused items (`focuscolor`).
    pub focus_color: TaColor,
    /// Color applied to disabled items (`disablecolor`).
    pub disable_color: TaColor,
    /// Looping background sound path (`soundLoop`).
    pub sound_loop: Option<String>,
    /// Script executed when the menu opens (`onOpen`).
    pub on_open: Option<TaScriptBlock>,
    /// Script executed when the menu closes (`onClose`).
    pub on_close: Option<TaScriptBlock>,
    /// Script executed when Escape is pressed (`onESC`).
    pub on_esc: Option<TaScriptBlock>,
    /// Child items declared inside the menu (`itemDef`).
    pub items: Vec<TaItemDef>,
}

/// Parsed `assetGlobalDef { ... }` block (`Asset_Parse` in `ui_main.c`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TaAssetGlobalDef {
    /// Primary UI font `(path, point_size)` from `font`.
    pub font: Option<(String, i32)>,
    /// Small UI font `(path, point_size)` from `smallFont`.
    pub small_font: Option<(String, i32)>,
    /// Large UI font `(path, point_size)` from `bigFont`.
    pub big_font: Option<(String, i32)>,
    /// Cursor shader path (`cursor`).
    pub cursor: Option<String>,
    /// Gradient bar shader path (`gradientBar`).
    pub gradient_bar: Option<String>,
    /// Focus sound path (`itemFocusSound`).
    pub item_focus_sound: Option<String>,
    /// Default menu fade clamp (`fadeClamp`).
    pub fade_clamp: f32,
    /// Default menu fade cycle in milliseconds (`fadeCycle`).
    pub fade_cycle: i32,
    /// Default menu fade amount (`fadeAmount`).
    pub fade_amount: f32,
    /// Drop-shadow horizontal offset (`shadowX`).
    pub shadow_x: f32,
    /// Drop-shadow vertical offset (`shadowY`).
    pub shadow_y: f32,
    /// Drop-shadow RGBA color (`shadowColor`).
    pub shadow_color: TaColor,
}

/// Top-level AST produced by parsing a Team Arena `.menu` script.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TaMenuFile {
    /// Optional global asset block (`assetGlobalDef`).
    pub assets: Option<TaAssetGlobalDef>,
    /// All menu definitions parsed from the script (`menuDef`).
    pub menus: Vec<TaMenuDef>,
    /// All `#include` paths encountered in order.
    pub includes: Vec<String>,
}

/// Parse error with a 1-based source line number and diagnostic message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaParseError {
    /// 1-based line number where the syntax error occurred (or where an
    /// unclosed delimiter/literal began).
    pub line: usize,
    /// Human-readable description of the error.
    pub message: String,
}

impl TaParseError {
    /// Creates a new parse error at `line` with `message`.
    pub fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for TaParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl Error for TaParseError {}

/// Parses a single Team Arena `.menu` script without loading `#include` files.
///
/// `#include` directives are recorded in [`TaMenuFile::includes`], while
/// `#define` directives within `source` are honored for constant lookup.
///
/// # Errors
///
/// Returns [`TaParseError`] with an accurate 1-based line number if `source`
/// contains lexical errors (unterminated strings or block comments), unclosed
/// braces, truncated rects/colors, invalid item types, or unknown keywords.
pub fn parse_menu_script(source: &str) -> Result<TaMenuFile, TaParseError> {
    let raw_tokens = lex_source(source)?;
    let mut tokens = Vec::with_capacity(raw_tokens.len());
    let mut includes = Vec::new();
    let mut defines = HashMap::new();

    for tok in raw_tokens {
        match tok.kind {
            TokenKind::Include(path) => includes.push(path),
            TokenKind::Define { name, value } => {
                defines.insert(name, value);
            }
            _ => tokens.push(tok),
        }
    }

    Parser::new(tokens, defines, includes).parse_file()
}

/// Parses a Team Arena `.menu` script and recursively resolves `#include`
/// directives through `loader`.
///
/// Direct and indirect include cycles are rejected, and nesting beyond
/// [`MAX_INCLUDE_DEPTH`] returns a [`TaParseError`].
///
/// # Errors
///
/// Returns [`TaParseError`] if any included file cannot be loaded, an include
/// cycle or depth limit is exceeded, or any root or included script fails to
/// parse.
pub fn parse_menu_with_includes<F>(
    root_source: &str,
    mut loader: F,
) -> Result<TaMenuFile, TaParseError>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut tokens = Vec::new();
    let mut includes = Vec::new();
    let mut defines = HashMap::new();
    let mut active_stack = Vec::new();

    expand_source(
        root_source,
        &mut loader,
        &mut active_stack,
        &mut includes,
        &mut defines,
        &mut tokens,
    )?;

    Parser::new(tokens, defines, includes).parse_file()
}

fn expand_source<F>(
    source: &str,
    loader: &mut F,
    active_stack: &mut Vec<String>,
    includes: &mut Vec<String>,
    defines: &mut HashMap<String, String>,
    out_tokens: &mut Vec<Token>,
) -> Result<(), TaParseError>
where
    F: FnMut(&str) -> Option<String>,
{
    let raw_tokens = lex_source(source)?;
    for tok in raw_tokens {
        match tok.kind {
            TokenKind::Define { name, value } => {
                defines.insert(name, value);
            }
            TokenKind::Include(path) => {
                if active_stack
                    .iter()
                    .any(|entry| entry.eq_ignore_ascii_case(&path))
                {
                    return Err(TaParseError::new(
                        tok.line,
                        format!("include cycle detected for `{path}`"),
                    ));
                }
                if active_stack.len() >= MAX_INCLUDE_DEPTH {
                    return Err(TaParseError::new(
                        tok.line,
                        format!(
                            "maximum include depth ({MAX_INCLUDE_DEPTH}) exceeded while including `{path}`"
                        ),
                    ));
                }
                includes.push(path.clone());
                let Some(child_source) = loader(&path) else {
                    return Err(TaParseError::new(
                        tok.line,
                        format!("could not load include `{path}`"),
                    ));
                };
                active_stack.push(path);
                expand_source(
                    &child_source,
                    loader,
                    active_stack,
                    includes,
                    defines,
                    out_tokens,
                )?;
                active_stack.pop();
            }
            _ => out_tokens.push(tok),
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    LBrace,
    RBrace,
    Semicolon,
    Comma,
    Pipe,
    Str(String),
    Word(String),
    Include(String),
    Define { name: String, value: String },
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            bytes: source.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos.saturating_add(offset)).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        if byte == b'\n' {
            self.line += 1;
        }
        Some(byte)
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), TaParseError> {
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.advance();
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'/') {
                self.advance();
                self.advance();
                while let Some(b) = self.peek() {
                    if b == b'\n' {
                        break;
                    }
                    self.advance();
                }
                continue;
            }
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'*') {
                let start_line = self.line;
                self.advance();
                self.advance();
                let mut closed = false;
                while let Some(b) = self.advance() {
                    if b == b'*' && self.peek() == Some(b'/') {
                        self.advance();
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(TaParseError::new(start_line, "unterminated block comment"));
                }
                continue;
            }
            break;
        }
        Ok(())
    }

    fn lex_string(&mut self) -> Result<Token, TaParseError> {
        let start_line = self.line;
        self.advance(); // opening '"'
        let mut out = String::new();
        while let Some(b) = self.advance() {
            match b {
                b'"' => {
                    return Ok(Token {
                        kind: TokenKind::Str(out),
                        line: start_line,
                    });
                }
                b'\n' => {
                    return Err(TaParseError::new(start_line, "unterminated string literal"));
                }
                b'\\' => {
                    let Some(esc) = self.advance() else {
                        return Err(TaParseError::new(start_line, "unterminated string escape"));
                    };
                    match esc {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        other => out.push(char::from(other)),
                    }
                }
                other => out.push(char::from(other)),
            }
        }
        Err(TaParseError::new(start_line, "unterminated string literal"))
    }

    fn lex_directive(&mut self) -> Result<Option<Token>, TaParseError> {
        let start_line = self.line;
        self.advance(); // '#'
        self.skip_horiz_ws();
        let directive = self.read_ident_on_line();
        if directive.eq_ignore_ascii_case("include") {
            self.skip_horiz_ws();
            let path = match self.peek() {
                Some(b'"') => self.read_delimited_path(b'"', start_line)?,
                Some(b'<') => self.read_delimited_path(b'>', start_line)?,
                _ => {
                    return Err(TaParseError::new(
                        start_line,
                        "expected quoted or bracketed path after `#include`",
                    ));
                }
            };
            return Ok(Some(Token {
                kind: TokenKind::Include(path),
                line: start_line,
            }));
        }
        if directive.eq_ignore_ascii_case("define") {
            self.skip_horiz_ws();
            let name = self.read_ident_on_line();
            if name.is_empty() {
                return Err(TaParseError::new(
                    start_line,
                    "expected macro name after `#define`",
                ));
            }
            self.skip_horiz_ws();
            let value = self.read_rest_of_directive_line()?;
            return Ok(Some(Token {
                kind: TokenKind::Define { name, value },
                line: start_line,
            }));
        }
        // Skip unrecognized preprocessor directives cleanly through end of line.
        let _ = self.read_rest_of_directive_line()?;
        Ok(None)
    }

    fn skip_horiz_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' || b == b'\r' {
                self.advance();
            } else {
                break;
            }
        }
    }

    fn read_ident_on_line(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.advance();
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn read_delimited_path(
        &mut self,
        closing: u8,
        start_line: usize,
    ) -> Result<String, TaParseError> {
        self.advance(); // opening '"' or '<'
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == closing {
                let path = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
                self.advance();
                if path.is_empty() {
                    return Err(TaParseError::new(start_line, "empty `#include` path"));
                }
                return Ok(path);
            }
            if b == b'\n' {
                break;
            }
            self.advance();
        }
        Err(TaParseError::new(
            start_line,
            "unterminated `#include` path",
        ))
    }

    fn read_rest_of_directive_line(&mut self) -> Result<String, TaParseError> {
        let mut raw = String::new();
        while let Some(b) = self.peek() {
            if b == b'\n' {
                break;
            }
            if b == b'/' && self.peek_at(1) == Some(b'/') {
                while let Some(c) = self.peek() {
                    if c == b'\n' {
                        break;
                    }
                    self.advance();
                }
                break;
            }
            if b == b'/' && self.peek_at(1) == Some(b'*') {
                let comment_line = self.line;
                self.advance();
                self.advance();
                let mut closed = false;
                while let Some(c) = self.advance() {
                    if c == b'*' && self.peek() == Some(b'/') {
                        self.advance();
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(TaParseError::new(
                        comment_line,
                        "unterminated block comment in preprocessor directive",
                    ));
                }
                continue;
            }
            self.advance();
            raw.push(char::from(b));
        }
        Ok(raw.trim().to_owned())
    }

    fn lex_word(&mut self) -> Token {
        let start_line = self.line;
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace()
                || matches!(b, b'{' | b'}' | b';' | b',' | b'|' | b'"')
                || (b == b'/' && matches!(self.peek_at(1), Some(b'/' | b'*')))
            {
                break;
            }
            self.advance();
        }
        let text = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
        Token {
            kind: TokenKind::Word(text),
            line: start_line,
        }
    }
}

fn lex_source(source: &str) -> Result<Vec<Token>, TaParseError> {
    let mut lexer = Lexer::new(source);
    let mut tokens = Vec::new();
    loop {
        lexer.skip_whitespace_and_comments()?;
        let Some(b) = lexer.peek() else {
            break;
        };
        let line = lexer.line;
        match b {
            b'{' => {
                lexer.advance();
                tokens.push(Token {
                    kind: TokenKind::LBrace,
                    line,
                });
            }
            b'}' => {
                lexer.advance();
                tokens.push(Token {
                    kind: TokenKind::RBrace,
                    line,
                });
            }
            b';' => {
                lexer.advance();
                tokens.push(Token {
                    kind: TokenKind::Semicolon,
                    line,
                });
            }
            b',' => {
                lexer.advance();
                tokens.push(Token {
                    kind: TokenKind::Comma,
                    line,
                });
            }
            b'|' => {
                lexer.advance();
                tokens.push(Token {
                    kind: TokenKind::Pipe,
                    line,
                });
            }
            b'"' => {
                tokens.push(lexer.lex_string()?);
            }
            b'#' => {
                if let Some(tok) = lexer.lex_directive()? {
                    tokens.push(tok);
                }
            }
            _ => {
                tokens.push(lexer.lex_word());
            }
        }
    }
    Ok(tokens)
}

// ---------------------------------------------------------------------------
// Built-in `ui/menudef.h` constant lookup
// ---------------------------------------------------------------------------

fn lookup_builtin_constant(name: &str) -> Option<i32> {
    match name {
        "ITEM_TYPE_TEXT"
        | "ITEM_ALIGN_LEFT"
        | "ITEM_TEXTSTYLE_NORMAL"
        | "WINDOW_BORDER_NONE"
        | "WINDOW_STYLE_EMPTY"
        | "MENU_FALSE"
        | "HUD_VERTICAL"
        | "LISTBOX_TEXT"
        | "FEEDER_HEADS" => Some(0),
        "ITEM_TYPE_BUTTON"
        | "ITEM_ALIGN_CENTER"
        | "ITEM_TEXTSTYLE_BLINK"
        | "WINDOW_BORDER_FULL"
        | "WINDOW_STYLE_FILLED"
        | "MENU_TRUE"
        | "HUD_HORIZONTAL"
        | "LISTBOX_IMAGE"
        | "FEEDER_MAPS"
        | "CG_OWNERDRAW_BASE"
        | "CG_PLAYER_ARMOR_ICON"
        | "CG_SHOW_BLUE_TEAM_HAS_REDFLAG"
        | "UI_SHOW_LEADER" => Some(1),
        "ITEM_TYPE_RADIOBUTTON"
        | "ITEM_ALIGN_RIGHT"
        | "ITEM_TEXTSTYLE_PULSE"
        | "WINDOW_BORDER_HORZ"
        | "WINDOW_STYLE_GRADIENT"
        | "FEEDER_SERVERS"
        | "CG_PLAYER_ARMOR_VALUE"
        | "CG_SHOW_RED_TEAM_HAS_BLUEFLAG"
        | "UI_SHOW_NOTLEADER" => Some(2),
        "ITEM_TYPE_CHECKBOX"
        | "ITEM_TEXTSTYLE_SHADOWED"
        | "WINDOW_BORDER_VERT"
        | "WINDOW_STYLE_SHADER"
        | "FEEDER_CLANS"
        | "CG_PLAYER_HEAD" => Some(3),
        "ITEM_TYPE_EDITFIELD"
        | "ITEM_TEXTSTYLE_OUTLINED"
        | "WINDOW_BORDER_KCGRADIENT"
        | "WINDOW_STYLE_TEAMCOLOR"
        | "FEEDER_ALLMAPS"
        | "CG_PLAYER_HEALTH"
        | "CG_SHOW_ANYTEAMGAME"
        | "UI_SHOW_FAVORITESERVERS" => Some(4),
        "ITEM_TYPE_COMBO"
        | "ITEM_TEXTSTYLE_OUTLINESHADOWED"
        | "WINDOW_STYLE_CINEMATIC"
        | "FEEDER_REDTEAM_LIST"
        | "CG_PLAYER_AMMO_ICON" => Some(5),
        "ITEM_TYPE_LISTBOX"
        | "ITEM_TEXTSTYLE_SHADOWEDMORE"
        | "FEEDER_BLUETEAM_LIST"
        | "CG_PLAYER_AMMO_VALUE" => Some(6),
        "ITEM_TYPE_MODEL" | "FEEDER_PLAYER_LIST" => Some(7),
        "ITEM_TYPE_OWNERDRAW"
        | "FEEDER_TEAM_LIST"
        | "CG_SHOW_HARVESTER"
        | "UI_SHOW_ANYNONTEAMGAME" => Some(8),
        "ITEM_TYPE_NUMERICFIELD" | "FEEDER_MODS" => Some(9),
        "ITEM_TYPE_SLIDER" | "FEEDER_DEMOS" => Some(10),
        "ITEM_TYPE_YESNO" | "FEEDER_SCOREBOARD" => Some(11),
        "ITEM_TYPE_MULTI" | "FEEDER_Q3HEADS" => Some(12),
        "ITEM_TYPE_BIND" | "FEEDER_SERVERSTATUS" => Some(13),
        "FEEDER_FINDPLAYER" => Some(14),
        "FEEDER_CINEMATICS" => Some(15),
        "CG_SHOW_ONEFLAG" | "UI_SHOW_ANYTEAMGAME" => Some(0x0000_0010),
        "CG_SHOW_CTF" | "UI_SHOW_NEWHIGHSCORE" => Some(0x0000_0020),
        "CG_SHOW_OBELISK" | "UI_SHOW_DEMOAVAILABLE" => Some(0x0000_0040),
        "CG_SHOW_HEALTHCRITICAL" | "UI_SHOW_NEWBESTTIME" => Some(0x0000_0080),
        "CG_SHOW_SINGLEPLAYER" | "UI_SHOW_FFA" => Some(0x0000_0100),
        "CG_SHOW_TOURNAMENT" | "UI_SHOW_NOTFFA" => Some(0x0000_0200),
        "CG_SHOW_DURINGINCOMINGVOICE" | "UI_SHOW_NETANYNONTEAMGAME" => Some(0x0000_0400),
        "CG_SHOW_IF_PLAYER_HAS_FLAG" | "UI_SHOW_NETANYTEAMGAME" => Some(0x0000_0800),
        "CG_SHOW_LANPLAYONLY" | "UI_SHOW_NOTFAVORITESERVERS" => Some(0x0000_1000),
        "CG_SHOW_MINED" => Some(0x0000_2000),
        "CG_SHOW_HEALTHOK" => Some(0x0000_4000),
        "CG_SHOW_TEAMINFO" => Some(0x0000_8000),
        "CG_SHOW_NOTEAMINFO" => Some(0x0001_0000),
        "CG_SHOW_OTHERTEAMHASFLAG" => Some(0x0002_0000),
        "CG_SHOW_YOURTEAMHASENEMYFLAG" => Some(0x0004_0000),
        "CG_SHOW_ANYNONTEAMGAME" => Some(0x0008_0000),
        "CG_SHOW_2DONLY" => Some(0x1000_0000),
        _ => lookup_ui_ownerdraw_constant(name),
    }
}

fn lookup_ui_ownerdraw_constant(name: &str) -> Option<i32> {
    match name {
        "UI_OWNERDRAW_BASE" | "UI_HANDICAP" => Some(200),
        "UI_EFFECTS" => Some(201),
        "UI_PLAYERMODEL" => Some(202),
        "UI_CLANNAME" => Some(203),
        "UI_CLANLOGO" => Some(204),
        "UI_GAMETYPE" => Some(205),
        "UI_MAPPREVIEW" => Some(206),
        "UI_SKILL" => Some(207),
        "UI_BLUETEAMNAME" => Some(208),
        "UI_REDTEAMNAME" => Some(209),
        "UI_BLUETEAM1" => Some(210),
        "UI_BLUETEAM2" => Some(211),
        "UI_BLUETEAM3" => Some(212),
        "UI_BLUETEAM4" => Some(213),
        "UI_BLUETEAM5" => Some(214),
        "UI_REDTEAM1" => Some(215),
        "UI_REDTEAM2" => Some(216),
        "UI_REDTEAM3" => Some(217),
        "UI_REDTEAM4" => Some(218),
        "UI_REDTEAM5" => Some(219),
        "UI_NETSOURCE" => Some(220),
        "UI_NETMAPPREVIEW" => Some(221),
        "UI_NETFILTER" => Some(222),
        "UI_TIER" => Some(223),
        "UI_OPPONENTMODEL" => Some(224),
        "UI_TIERMAP1" => Some(225),
        "UI_TIERMAP2" => Some(226),
        "UI_TIERMAP3" => Some(227),
        "UI_PLAYERLOGO" => Some(228),
        "UI_OPPONENTLOGO" => Some(229),
        "UI_PLAYERLOGO_METAL" => Some(230),
        "UI_OPPONENTLOGO_METAL" => Some(231),
        "UI_PLAYERLOGO_NAME" => Some(232),
        "UI_OPPONENTLOGO_NAME" => Some(233),
        "UI_TIER_MAPNAME" => Some(234),
        "UI_TIER_GAMETYPE" => Some(235),
        "UI_ALLMAPS_SELECTION" => Some(236),
        "UI_OPPONENT_NAME" => Some(237),
        "UI_VOTE_KICK" => Some(238),
        "UI_BOTNAME" => Some(239),
        "UI_BOTSKILL" => Some(240),
        "UI_REDBLUE" => Some(241),
        "UI_CROSSHAIR" => Some(242),
        "UI_SELECTEDPLAYER" => Some(243),
        "UI_MAPCINEMATIC" => Some(244),
        "UI_NETGAMETYPE" => Some(245),
        "UI_NETMAPCINEMATIC" => Some(246),
        "UI_SERVERREFRESHDATE" => Some(247),
        "UI_SERVERMOTD" => Some(248),
        "UI_GLINFO" => Some(249),
        "UI_KEYBINDSTATUS" => Some(250),
        "UI_CLANCINEMATIC" => Some(251),
        "UI_MAP_TIMETOBEAT" => Some(252),
        "UI_JOINGAMETYPE" => Some(253),
        "UI_PREVIEWCINEMATIC" => Some(254),
        "UI_STARTMAPCINEMATIC" => Some(255),
        "UI_MAPS_SELECTION" => Some(256),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Recursive-descent parser
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum TopLevelMode {
    Root,
    Braced { open_line: usize },
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    last_line: usize,
    defines: HashMap<String, String>,
    includes: Vec<String>,
}

impl Parser {
    fn new(tokens: Vec<Token>, defines: HashMap<String, String>, includes: Vec<String>) -> Self {
        Self {
            tokens,
            pos: 0,
            last_line: 1,
            defines,
            includes,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next_token(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned()?;
        self.pos += 1;
        self.last_line = tok.line;
        Some(tok)
    }

    fn current_line(&self) -> usize {
        self.peek().map_or(self.last_line, |t| t.line)
    }

    fn expect_lbrace(&mut self, context: &str) -> Result<usize, TaParseError> {
        let Some(tok) = self.next_token() else {
            return Err(TaParseError::new(
                self.last_line,
                format!("expected `{{` to open `{context}`, reached end of file"),
            ));
        };
        if tok.kind == TokenKind::LBrace {
            Ok(tok.line)
        } else {
            Err(TaParseError::new(
                tok.line,
                format!(
                    "expected `{{` to open `{context}`, found {}",
                    describe_token(&tok.kind)
                ),
            ))
        }
    }

    fn parse_file(mut self) -> Result<TaMenuFile, TaParseError> {
        let mut file = TaMenuFile {
            assets: None,
            menus: Vec::new(),
            includes: std::mem::take(&mut self.includes),
        };
        self.parse_top_level(&mut file, TopLevelMode::Root)?;
        Ok(file)
    }

    fn parse_top_level(
        &mut self,
        file: &mut TaMenuFile,
        mode: TopLevelMode,
    ) -> Result<(), TaParseError> {
        while let Some(tok) = self.next_token() {
            match tok.kind {
                TokenKind::LBrace => {
                    self.parse_top_level(
                        file,
                        TopLevelMode::Braced {
                            open_line: tok.line,
                        },
                    )?;
                }
                TokenKind::RBrace => match mode {
                    TopLevelMode::Braced { .. } => return Ok(()),
                    TopLevelMode::Root => {
                        return Err(TaParseError::new(
                            tok.line,
                            "unexpected closing `}` at top level",
                        ));
                    }
                },
                TokenKind::Word(ref word) if word.eq_ignore_ascii_case("assetGlobalDef") => {
                    let assets = self.parse_asset_global_def()?;
                    file.assets = Some(assets);
                }
                TokenKind::Word(ref word) if word.eq_ignore_ascii_case("menuDef") => {
                    let menu = self.parse_menu_def()?;
                    file.menus.push(menu);
                }
                other => {
                    return Err(TaParseError::new(
                        tok.line,
                        format!(
                            "unexpected top-level token {} (expected `assetGlobalDef` or `menuDef`)",
                            describe_token(&other)
                        ),
                    ));
                }
            }
        }
        if let TopLevelMode::Braced { open_line } = mode {
            return Err(TaParseError::new(
                open_line,
                format!(
                    "unclosed top-level `{{` (opened on line {open_line}): reached end of file"
                ),
            ));
        }
        Ok(())
    }

    fn parse_asset_global_def(&mut self) -> Result<TaAssetGlobalDef, TaParseError> {
        let open_line = self.expect_lbrace("assetGlobalDef")?;
        let mut assets = TaAssetGlobalDef::default();

        loop {
            let Some(tok) = self.next_token() else {
                return Err(TaParseError::new(
                    open_line,
                    format!(
                        "unclosed `assetGlobalDef` block (opened on line {open_line}): reached end of file"
                    ),
                ));
            };
            match tok.kind {
                TokenKind::RBrace => return Ok(assets),
                TokenKind::Word(kw) => self.parse_asset_keyword(&mut assets, &kw, tok.line)?,
                other => {
                    return Err(TaParseError::new(
                        tok.line,
                        format!(
                            "expected `assetGlobalDef` keyword, found {}",
                            describe_token(&other)
                        ),
                    ));
                }
            }
        }
    }

    fn parse_asset_keyword(
        &mut self,
        assets: &mut TaAssetGlobalDef,
        kw: &str,
        line: usize,
    ) -> Result<(), TaParseError> {
        match kw.to_ascii_lowercase().as_str() {
            "font" => {
                let path = self.parse_string("font")?;
                let size = self.parse_i32("font point size")?;
                assets.font = Some((path, size));
            }
            "smallfont" => {
                let path = self.parse_string("smallFont")?;
                let size = self.parse_i32("smallFont point size")?;
                assets.small_font = Some((path, size));
            }
            "bigfont" => {
                let path = self.parse_string("bigFont")?;
                let size = self.parse_i32("bigFont point size")?;
                assets.big_font = Some((path, size));
            }
            "cursor" => assets.cursor = Some(self.parse_string("cursor")?),
            "gradientbar" => assets.gradient_bar = Some(self.parse_string("gradientBar")?),
            "itemfocussound" => {
                assets.item_focus_sound = Some(self.parse_string("itemFocusSound")?);
            }
            "menuentersound" | "menuexitsound" | "menubuzzsound" => {
                let _ = self.parse_string(kw)?;
            }
            "fadeclamp" => assets.fade_clamp = self.parse_f32("fadeClamp")?,
            "fadecycle" => assets.fade_cycle = self.parse_i32("fadeCycle")?,
            "fadeamount" => assets.fade_amount = self.parse_f32("fadeAmount")?,
            "shadowx" => assets.shadow_x = self.parse_f32("shadowX")?,
            "shadowy" => assets.shadow_y = self.parse_f32("shadowY")?,
            "shadowcolor" => assets.shadow_color = self.parse_color("shadowColor")?,
            _ => {
                return Err(TaParseError::new(
                    line,
                    format!("unknown `assetGlobalDef` keyword `{kw}`"),
                ));
            }
        }
        Ok(())
    }

    fn parse_menu_def(&mut self) -> Result<TaMenuDef, TaParseError> {
        let open_line = self.expect_lbrace("menuDef")?;
        let mut menu = TaMenuDef::default();

        loop {
            let Some(tok) = self.next_token() else {
                return Err(TaParseError::new(
                    open_line,
                    format!(
                        "unclosed `menuDef` block (opened on line {open_line}): reached end of file"
                    ),
                ));
            };
            match tok.kind {
                TokenKind::RBrace => return Ok(menu),
                TokenKind::Word(kw) => self.parse_menu_keyword(&mut menu, &kw, tok.line)?,
                other => {
                    return Err(TaParseError::new(
                        tok.line,
                        format!(
                            "expected `menuDef` keyword, found {}",
                            describe_token(&other)
                        ),
                    ));
                }
            }
        }
    }

    fn parse_menu_keyword(
        &mut self,
        menu: &mut TaMenuDef,
        kw: &str,
        line: usize,
    ) -> Result<(), TaParseError> {
        let lower = kw.to_ascii_lowercase();
        if self.try_parse_window_keyword(&mut menu.window, &lower)? {
            return Ok(());
        }
        match lower.as_str() {
            "fullscreen" => {
                menu.full_screen = self.parse_i32("fullscreen")? != 0;
            }
            "fadeclamp" => menu.fade_clamp = self.parse_f32("fadeClamp")?,
            "fadecycle" => menu.fade_cycle = self.parse_i32("fadeCycle")?,
            "fadeamount" => menu.fade_amount = self.parse_f32("fadeAmount")?,
            "focuscolor" => menu.focus_color = self.parse_color("focuscolor")?,
            "disablecolor" => menu.disable_color = self.parse_color("disablecolor")?,
            "soundloop" => menu.sound_loop = Some(self.parse_string("soundLoop")?),
            "onopen" => menu.on_open = Some(self.parse_script_block("onOpen")?),
            "onclose" => menu.on_close = Some(self.parse_script_block("onClose")?),
            "onesc" => menu.on_esc = Some(self.parse_script_block("onESC")?),
            "ownerdraw" => menu.window.owner_draw = self.parse_i32("ownerdraw")?,
            "outofboundsclick" => menu.window.flags |= WINDOW_OOB_CLICK,
            "popup" => menu.window.flags |= WINDOW_POPUP,
            "font" | "cinematic" => {
                let _ = self.parse_string(kw)?;
            }
            "itemdef" => {
                let item = self.parse_item_def()?;
                menu.items.push(item);
            }
            _ => {
                return Err(TaParseError::new(
                    line,
                    format!("unknown `menuDef` keyword `{kw}`"),
                ));
            }
        }
        Ok(())
    }

    fn parse_item_def(&mut self) -> Result<TaItemDef, TaParseError> {
        let open_line = self.expect_lbrace("itemDef")?;
        let mut item = TaItemDef::default();

        loop {
            let Some(tok) = self.next_token() else {
                return Err(TaParseError::new(
                    open_line,
                    format!(
                        "unclosed `itemDef` block (opened on line {open_line}): reached end of file"
                    ),
                ));
            };
            match tok.kind {
                TokenKind::RBrace => return Ok(item),
                TokenKind::Word(kw) => self.parse_item_keyword(&mut item, &kw, tok.line)?,
                other => {
                    return Err(TaParseError::new(
                        tok.line,
                        format!(
                            "expected `itemDef` keyword, found {}",
                            describe_token(&other)
                        ),
                    ));
                }
            }
        }
    }

    fn parse_item_keyword(
        &mut self,
        item: &mut TaItemDef,
        kw: &str,
        line: usize,
    ) -> Result<(), TaParseError> {
        let lower = kw.to_ascii_lowercase();
        if self.try_parse_window_keyword(&mut item.window, &lower)?
            || self.try_parse_item_text_or_type(item, &lower)?
            || self.try_parse_item_script_or_cvar(item, &lower)?
            || self.try_parse_item_secondary_keyword(item, &lower)?
        {
            return Ok(());
        }
        Err(TaParseError::new(
            line,
            format!("unknown `itemDef` keyword `{kw}`"),
        ))
    }

    fn try_parse_window_keyword(
        &mut self,
        window: &mut TaWindowDef,
        lower: &str,
    ) -> Result<bool, TaParseError> {
        match lower {
            "name" => window.name = self.parse_string("name")?,
            "group" => window.group = Some(self.parse_string("group")?),
            "rect" => window.rect = self.parse_rect()?,
            "style" => window.style = self.parse_i32("style")?,
            "border" => window.border = self.parse_i32("border")?,
            "bordersize" => window.border_size = self.parse_f32("borderSize")?,
            "visible" => {
                let vis = self.parse_i32("visible")? != 0;
                window.visible = vis;
                if vis {
                    window.flags |= WINDOW_VISIBLE;
                } else {
                    window.flags &= !WINDOW_VISIBLE;
                }
            }
            "forecolor" => {
                window.forecolor = self.parse_color("forecolor")?;
                window.flags |= WINDOW_FORECOLORSET;
            }
            "backcolor" => {
                window.backcolor = self.parse_color("backcolor")?;
                window.flags |= WINDOW_BACKCOLORSET;
            }
            "bordercolor" => window.bordercolor = self.parse_color("bordercolor")?,
            "outlinecolor" => window.outlinecolor = self.parse_color("outlinecolor")?,
            "background" => window.background = Some(self.parse_string("background")?),
            "ownerdrawflag" => {
                let bits = self.parse_i32("ownerdrawFlag")?.cast_unsigned();
                window.owner_draw_flags |= bits;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn try_parse_item_text_or_type(
        &mut self,
        item: &mut TaItemDef,
        lower: &str,
    ) -> Result<bool, TaParseError> {
        match lower {
            "text" => item.text = Some(self.parse_string("text")?),
            "textscale" => item.text_scale = self.parse_f32("textscale")?,
            "textalign" => item.text_align = self.parse_i32("textalign")?,
            "textalignx" => item.text_align_x = self.parse_f32("textalignx")?,
            "textaligny" => item.text_align_y = self.parse_f32("textaligny")?,
            "textstyle" => item.text_style = self.parse_i32("textstyle")?,
            "type" => {
                let val_line = self.current_line();
                let raw = self.parse_i32("type")?;
                item.item_type = TaItemType::try_from(raw).map_err(|invalid| {
                    TaParseError::new(
                        val_line,
                        format!("invalid item type `{invalid}` (expected 0..=13)"),
                    )
                })?;
            }
            "ownerdraw" => {
                item.window.owner_draw = self.parse_i32("ownerdraw")?;
                item.item_type = TaItemType::OwnerDraw;
            }
            "feeder" => item.feeder = Some(self.parse_i32("feeder")?),
            "special" => item.special = self.parse_f32("special")?,
            "decoration" => {
                item.decoration = true;
                item.window.flags |= WINDOW_DECORATION;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn try_parse_item_script_or_cvar(
        &mut self,
        item: &mut TaItemDef,
        lower: &str,
    ) -> Result<bool, TaParseError> {
        match lower {
            "action" => item.action = Some(self.parse_script_block("action")?),
            "mouseenter" => item.mouse_enter = Some(self.parse_script_block("mouseEnter")?),
            "mouseexit" => item.mouse_exit = Some(self.parse_script_block("mouseExit")?),
            "onfocus" => item.on_focus = Some(self.parse_script_block("onFocus")?),
            "leavefocus" => item.leave_focus = Some(self.parse_script_block("leaveFocus")?),
            "cvar" => item.cvar = Some(self.parse_string("cvar")?),
            "cvarfloat" => {
                let name = self.parse_string("cvarFloat cvar name")?;
                let def_val = self.parse_f32("cvarFloat default")?;
                let min_val = self.parse_f32("cvarFloat min")?;
                let max_val = self.parse_f32("cvarFloat max")?;
                item.cvar = Some(name);
                item.cvar_float_range = Some((def_val, min_val, max_val));
            }
            "cvarstrlist" => item.cvar_str_list = self.parse_string_list("cvarStrList")?,
            "cvarfloatlist" => {
                self.parse_float_list("cvarFloatList")?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn try_parse_item_secondary_keyword(
        &mut self,
        item: &mut TaItemDef,
        lower: &str,
    ) -> Result<bool, TaParseError> {
        match lower {
            "wrapped" => item.window.flags |= WINDOW_WRAPPED,
            "autowrapped" => item.window.flags |= WINDOW_AUTOWRAPPED,
            "horizontalscroll" => item.window.flags |= WINDOW_HORIZONTAL,
            "notselectable" => {}
            "align" | "elementtype" | "maxchars" | "maxpaintchars" | "model_rotation"
            | "model_angle" => {
                let _ = self.parse_i32(lower)?;
            }
            "elementwidth" | "elementheight" | "model_fovx" | "model_fovy" => {
                let _ = self.parse_f32(lower)?;
            }
            "focussound" | "cvartest" | "cinematic" | "asset_model" | "asset_shader" => {
                let _ = self.parse_string(lower)?;
            }
            "mouseentertext" | "mouseexittext" | "doubleclick" | "enablecvar" | "disablecvar"
            | "showcvar" | "hidecvar" => {
                let _ = self.parse_script_block(lower)?;
            }
            "model_origin" => {
                let _ = self.parse_f32("model_origin x")?;
                let _ = self.parse_f32("model_origin y")?;
                let _ = self.parse_f32("model_origin z")?;
            }
            "addcolorrange" => {
                let _ = self.parse_f32("addColorRange low")?;
                let _ = self.parse_f32("addColorRange high")?;
                let _ = self.parse_color("addColorRange color")?;
            }
            "columns" => {
                let count_line = self.current_line();
                let count = self.parse_i32("columns count")?;
                if count < 0 {
                    return Err(TaParseError::new(
                        count_line,
                        format!("negative column count `{count}`"),
                    ));
                }
                for _ in 0..count {
                    let _ = self.parse_i32("column pos")?;
                    let _ = self.parse_i32("column width")?;
                    let _ = self.parse_i32("column maxChars")?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    // --- Primitive parsers ---

    fn parse_string(&mut self, context: &str) -> Result<String, TaParseError> {
        let Some(tok) = self.next_token() else {
            return Err(TaParseError::new(
                self.last_line,
                format!("expected string for `{context}`, reached end of file"),
            ));
        };
        match tok.kind {
            TokenKind::Str(s) | TokenKind::Word(s) => Ok(s),
            other => Err(TaParseError::new(
                tok.line,
                format!(
                    "expected string for `{context}`, found {}",
                    describe_token(&other)
                ),
            )),
        }
    }

    fn parse_i32(&mut self, context: &str) -> Result<i32, TaParseError> {
        let mut acc = self.parse_single_i32(context)?;
        while matches!(
            self.peek(),
            Some(Token {
                kind: TokenKind::Pipe,
                ..
            })
        ) {
            self.next_token();
            let rhs = self.parse_single_i32(context)?;
            acc |= rhs;
        }
        Ok(acc)
    }

    fn parse_single_i32(&mut self, context: &str) -> Result<i32, TaParseError> {
        let Some(tok) = self.next_token() else {
            return Err(TaParseError::new(
                self.last_line,
                format!("expected integer for `{context}`, reached end of file"),
            ));
        };
        let (raw, line, negated) = match tok.kind {
            TokenKind::Word(ref w) if w == "-" => {
                let Some(next) = self.next_token() else {
                    return Err(TaParseError::new(
                        tok.line,
                        format!("expected integer after `-` for `{context}`"),
                    ));
                };
                match next.kind {
                    TokenKind::Word(num) => (num, next.line, true),
                    other => {
                        return Err(TaParseError::new(
                            next.line,
                            format!(
                                "expected integer after `-` for `{context}`, found {}",
                                describe_token(&other)
                            ),
                        ));
                    }
                }
            }
            TokenKind::Word(w) => (w, tok.line, false),
            other => {
                return Err(TaParseError::new(
                    tok.line,
                    format!(
                        "expected integer for `{context}`, found {}",
                        describe_token(&other)
                    ),
                ));
            }
        };

        let resolved = self.defines.get(&raw).map_or(raw.as_str(), String::as_str);
        let value = parse_int_literal_or_const(resolved).ok_or_else(|| {
            TaParseError::new(
                line,
                format!("expected integer for `{context}`, found `{raw}`"),
            )
        })?;
        if negated {
            value.checked_neg().ok_or_else(|| {
                TaParseError::new(line, format!("integer overflow negating `{raw}`"))
            })
        } else {
            Ok(value)
        }
    }

    fn parse_f32(&mut self, context: &str) -> Result<f32, TaParseError> {
        let Some(tok) = self.next_token() else {
            return Err(TaParseError::new(
                self.last_line,
                format!("expected number for `{context}`, reached end of file"),
            ));
        };
        let (raw, line, negated) = match tok.kind {
            TokenKind::Word(ref w) if w == "-" => {
                let Some(next) = self.next_token() else {
                    return Err(TaParseError::new(
                        tok.line,
                        format!("expected number after `-` for `{context}`"),
                    ));
                };
                match next.kind {
                    TokenKind::Word(num) => (num, next.line, true),
                    other => {
                        return Err(TaParseError::new(
                            next.line,
                            format!(
                                "expected number after `-` for `{context}`, found {}",
                                describe_token(&other)
                            ),
                        ));
                    }
                }
            }
            TokenKind::Word(w) => (w, tok.line, false),
            other => {
                return Err(TaParseError::new(
                    tok.line,
                    format!(
                        "expected number for `{context}`, found {}",
                        describe_token(&other)
                    ),
                ));
            }
        };

        let resolved = self.defines.get(&raw).map_or(raw.as_str(), String::as_str);
        let value = parse_float_literal_or_const(resolved).ok_or_else(|| {
            TaParseError::new(
                line,
                format!("expected number for `{context}`, found `{raw}`"),
            )
        })?;
        Ok(if negated { -value } else { value })
    }

    fn parse_rect(&mut self) -> Result<TaRect, TaParseError> {
        let x = self.parse_f32("rect x")?;
        let y = self.parse_f32("rect y")?;
        let w = self.parse_f32("rect w")?;
        let h = self.parse_f32("rect h")?;
        Ok(TaRect::new(x, y, w, h))
    }

    fn parse_color(&mut self, context: &str) -> Result<TaColor, TaParseError> {
        let r = self.parse_f32(&format!("{context} r"))?;
        let g = self.parse_f32(&format!("{context} g"))?;
        let b = self.parse_f32(&format!("{context} b"))?;
        let a = self.parse_f32(&format!("{context} a"))?;
        Ok(TaColor::new(r, g, b, a))
    }

    fn parse_script_block(&mut self, context: &str) -> Result<TaScriptBlock, TaParseError> {
        let open_line = self.expect_lbrace(context)?;
        let mut depth: usize = 1;
        let mut raw_parts = Vec::new();
        let mut commands = Vec::new();
        let mut current_cmd = Vec::new();

        loop {
            let Some(tok) = self.next_token() else {
                return Err(TaParseError::new(
                    open_line,
                    format!(
                        "unclosed `{context}` script block (opened on line {open_line}): reached end of file"
                    ),
                ));
            };
            match tok.kind {
                TokenKind::LBrace => {
                    depth += 1;
                    raw_parts.push("{".to_owned());
                    current_cmd.push("{".to_owned());
                }
                TokenKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        if !current_cmd.is_empty() {
                            commands.push(current_cmd);
                        }
                        return Ok(TaScriptBlock {
                            raw: raw_parts.join(" "),
                            commands,
                        });
                    }
                    raw_parts.push("}".to_owned());
                    current_cmd.push("}".to_owned());
                }
                TokenKind::Semicolon => {
                    raw_parts.push(";".to_owned());
                    if depth == 1 {
                        if !current_cmd.is_empty() {
                            commands.push(std::mem::take(&mut current_cmd));
                        }
                    } else {
                        current_cmd.push(";".to_owned());
                    }
                }
                TokenKind::Comma => {
                    raw_parts.push(",".to_owned());
                    current_cmd.push(",".to_owned());
                }
                TokenKind::Pipe => {
                    raw_parts.push("|".to_owned());
                    current_cmd.push("|".to_owned());
                }
                TokenKind::Str(s) => {
                    raw_parts.push(format!("\"{s}\""));
                    current_cmd.push(s);
                }
                TokenKind::Word(w) => {
                    raw_parts.push(w.clone());
                    current_cmd.push(w);
                }
                TokenKind::Include(_) | TokenKind::Define { .. } => {}
            }
        }
    }

    fn parse_string_list(&mut self, context: &str) -> Result<Vec<String>, TaParseError> {
        let open_line = self.expect_lbrace(context)?;
        let mut entries = Vec::new();
        loop {
            let Some(tok) = self.next_token() else {
                return Err(TaParseError::new(
                    open_line,
                    format!(
                        "unclosed `{context}` block (opened on line {open_line}): reached end of file"
                    ),
                ));
            };
            match tok.kind {
                TokenKind::RBrace => return Ok(entries),
                TokenKind::Comma | TokenKind::Semicolon => {}
                TokenKind::Str(s) | TokenKind::Word(s) => entries.push(s),
                other => {
                    return Err(TaParseError::new(
                        tok.line,
                        format!("unexpected {} inside `{context}`", describe_token(&other)),
                    ));
                }
            }
        }
    }

    fn parse_float_list(&mut self, context: &str) -> Result<Vec<(String, f32)>, TaParseError> {
        let open_line = self.expect_lbrace(context)?;
        let mut entries = Vec::new();
        loop {
            let Some(tok) = self.next_token() else {
                return Err(TaParseError::new(
                    open_line,
                    format!(
                        "unclosed `{context}` block (opened on line {open_line}): reached end of file"
                    ),
                ));
            };
            match tok.kind {
                TokenKind::RBrace => return Ok(entries),
                TokenKind::Comma | TokenKind::Semicolon => {}
                TokenKind::Str(label) | TokenKind::Word(label) => {
                    let val = self.parse_f32(&format!("{context} value"))?;
                    entries.push((label, val));
                }
                other => {
                    return Err(TaParseError::new(
                        tok.line,
                        format!("unexpected {} inside `{context}`", describe_token(&other)),
                    ));
                }
            }
        }
    }
}

fn parse_int_literal_or_const(s: &str) -> Option<i32> {
    if let Some(val) = lookup_builtin_constant(s) {
        return Some(val);
    }
    let trimmed = s.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16).ok().map(u32::cast_signed);
    }
    trimmed.parse::<i32>().ok()
}

fn parse_float_literal_or_const(s: &str) -> Option<f32> {
    if let Some(int_val) = parse_int_literal_or_const(s) {
        return int_val.to_string().parse::<f32>().ok();
    }
    let trimmed = s.trim();
    let stripped = trimmed
        .strip_suffix('f')
        .or_else(|| trimmed.strip_suffix('F'))
        .unwrap_or(trimmed);
    let parsed = stripped.parse::<f32>().ok()?;
    parsed.is_finite().then_some(parsed)
}

fn describe_token(kind: &TokenKind) -> String {
    match kind {
        TokenKind::LBrace => "`{`".to_owned(),
        TokenKind::RBrace => "`}`".to_owned(),
        TokenKind::Semicolon => "`;`".to_owned(),
        TokenKind::Comma => "`,`".to_owned(),
        TokenKind::Pipe => "`|`".to_owned(),
        TokenKind::Str(s) => format!("string `\"{s}\"`"),
        TokenKind::Word(w) => format!("`{w}`"),
        TokenKind::Include(p) => format!("`#include \"{p}\"`"),
        TokenKind::Define { name, .. } => format!("`#define {name}`"),
    }
}
