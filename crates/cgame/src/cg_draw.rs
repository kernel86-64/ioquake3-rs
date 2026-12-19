//! Native Quake III Arena 2D HUD, draw tools, and scoreboard
//! (`code/cgame/cg_drawtools.c`, `code/cgame/cg_draw.c`, `code/cgame/cg_scoreboard.c`).
//!
//! All coordinates are expressed in Quake III's virtual 640x480 screen space and
//! projected onto the physical framebuffer via [`ScreenScale::adjust_from_640`].
//! Every draw operation issues calls exclusively through [`RefExport`], leaving
//! rendering backend details completely decoupled from HUD layout logic.

use std::cmp::Ordering;

use ioq3_qcommon::q_shared::q_is_color_string;
use ioq3_renderer::types::{QHandle, RefExport};

/// Virtual HUD coordinate width (`SCREEN_WIDTH`).
pub const SCREEN_WIDTH: f32 = 640.0;

/// Virtual HUD coordinate height (`SCREEN_HEIGHT`).
pub const SCREEN_HEIGHT: f32 = 480.0;

/// Width of a tiny bitmap glyph in virtual coordinates (`TINYCHAR_WIDTH`).
pub const TINYCHAR_WIDTH: i32 = 8;

/// Height of a tiny bitmap glyph in virtual coordinates (`TINYCHAR_HEIGHT`).
pub const TINYCHAR_HEIGHT: i32 = 8;

/// Width of a small bitmap glyph in virtual coordinates (`SMALLCHAR_WIDTH`).
pub const SMALLCHAR_WIDTH: i32 = 8;

/// Height of a small bitmap glyph in virtual coordinates (`SMALLCHAR_HEIGHT`).
pub const SMALLCHAR_HEIGHT: i32 = 16;

/// Width of a standard HUD bitmap glyph in virtual coordinates (`BIGCHAR_WIDTH`).
pub const BIGCHAR_WIDTH: i32 = 16;

/// Height of a standard HUD bitmap glyph in virtual coordinates (`BIGCHAR_HEIGHT`).
pub const BIGCHAR_HEIGHT: i32 = 16;

/// Width of a giant bitmap glyph in virtual coordinates (`GIANTCHAR_WIDTH`).
pub const GIANTCHAR_WIDTH: i32 = 32;

/// Height of a giant bitmap glyph in virtual coordinates (`GIANTCHAR_HEIGHT`).
pub const GIANTCHAR_HEIGHT: i32 = 48;

/// Width of a big status-bar number digit (`CHAR_WIDTH` in `cg_local.h`).
pub const CHAR_WIDTH: i32 = 32;

/// Height of a big status-bar number digit (`CHAR_HEIGHT` in `cg_local.h`).
pub const CHAR_HEIGHT: i32 = 48;

/// Standard 2D HUD icon size in virtual coordinates (`ICON_SIZE`).
pub const ICON_SIZE: f32 = 48.0;

/// Horizontal spacing between status-bar numbers and their icon (`TEXT_ICON_SPACE`).
pub const TEXT_ICON_SPACE: f32 = 4.0;

/// Index of the minus sign shader in [`CgHudMedia::numbers`] (`STAT_MINUS`).
pub const STAT_MINUS: usize = 10;

/// Number of built-in Quake III crosshair shaders (`NUM_CROSSHAIRS`).
pub const NUM_CROSSHAIRS: usize = 10;

/// Number of weapon icon slots (`WP_NONE` at index 0 plus weapons `1..=9`).
pub const NUM_WEAPON_ICONS: usize = 10;

/// Number of indexed timed powerup icon slots (`0` unused, `1..=6` = Quad..Flight).
pub const NUM_POWERUP_ICONS: usize = 7;

/// Number of 1-second blink intervals before a powerup expires (`POWERUP_BLINKS`).
const POWERUP_BLINKS: i32 = 5;

/// Duration of one powerup blink interval in milliseconds (`POWERUP_BLINK_TIME`).
const POWERUP_BLINK_TIME_MS: i32 = 1_000;

const POWERUP_ICON_PATHS: [Option<&str>; NUM_POWERUP_ICONS] = [
    None,
    Some("icons/quad"),
    Some("icons/envirosuit"),
    Some("icons/haste"),
    Some("icons/invis"),
    Some("icons/regen"),
    Some("icons/flight"),
];

/// Fade-out ramp duration in milliseconds (`FADE_TIME`).
pub const FADE_TIME: i32 = 200;

/// Total visibility duration for item pickup banners in milliseconds (`CG_DrawPickupItem`).
pub const PICKUP_DISPLAY_TIME: i32 = 3000;

/// Total visibility duration for the weapon selection bar in milliseconds (`WEAPON_SELECT_TIME`).
pub const WEAPON_SELECT_TIME: i32 = 1400;

/// Duration for displaying the last attacker banner in milliseconds (`ATTACKER_HEAD_TIME`).
pub const ATTACKER_HEAD_TIME: i32 = 10_000;

/// Default center-print display duration in milliseconds (`cg_centertime = 3`).
pub const DEFAULT_CENTER_PRINT_TIME: i32 = 3000;

/// Duration of the status-bar damage reaction animation in milliseconds (`DAMAGE_TIME`).
pub const DAMAGE_TIME: i32 = 500;

/// Duration of the crosshair pickup pulse in milliseconds (`ITEM_BLOB_TIME`).
pub const ITEM_BLOB_TIME: i32 = 200;

/// Sentinel score indicating no runner-up player is present (`SCORE_NOT_PRESENT`).
pub const SCORE_NOT_PRESENT: i32 = -9999;

/// Fraction of incoming damage absorbed by armor (`ARMOR_PROTECTION` in `bg_public.h`).
pub const ARMOR_PROTECTION: f64 = 0.66;

/// UV size of a single cell in the 16x16 `gfx/2d/bigchars` glyph atlas (`1.0 / 16.0`).
pub const GLYPH_CELL_UV: f32 = 0.0625;

/// Scoreboard header row Y coordinate (`SB_HEADER`).
pub const SB_HEADER: i32 = 86;

/// Top Y coordinate for scoreboard entries (`SB_TOP`).
pub const SB_TOP: i32 = SB_HEADER + 32;

/// Y coordinate where the bottom status bar begins (`SB_STATUSBAR`).
pub const SB_STATUSBAR: i32 = 420;

/// Row height for the normal-density scoreboard (`SB_NORMAL_HEIGHT`).
pub const SB_NORMAL_HEIGHT: i32 = 40;

/// Row height for the compact/interleaved scoreboard (`SB_INTER_HEIGHT`).
pub const SB_INTER_HEIGHT: i32 = 16;

/// Maximum rows shown in normal scoreboard format (`SB_MAXCLIENTS_NORMAL`).
pub const SB_MAXCLIENTS_NORMAL: usize = 7;

/// Maximum rows shown in compact/interleaved scoreboard format (`SB_MAXCLIENTS_INTER`).
pub const SB_MAXCLIENTS_INTER: usize = 17;

/// Base X coordinate for FFA scoreboard lines (`SB_SCORELINE_X`).
pub const SB_SCORELINE_X: i32 = 112;

/// Rating column offset width (`SB_RATING_WIDTH = 6 * BIGCHAR_WIDTH`).
pub const SB_RATING_WIDTH: i32 = 6 * BIGCHAR_WIDTH;

/// Classic Quake III 8-entry color escape palette (`g_color_table` in `q_math.c`).
///
/// Indexed by `^0` (black) through `^7` (white).
pub const Q3_COLORS: [[f32; 4]; 8] = [
    [0.0, 0.0, 0.0, 1.0], // ^0 black
    [1.0, 0.0, 0.0, 1.0], // ^1 red
    [0.0, 1.0, 0.0, 1.0], // ^2 green
    [1.0, 1.0, 0.0, 1.0], // ^3 yellow
    [0.0, 0.0, 1.0, 1.0], // ^4 blue
    [0.0, 1.0, 1.0, 1.0], // ^5 cyan
    [1.0, 0.0, 1.0, 1.0], // ^6 magenta
    [1.0, 1.0, 1.0, 1.0], // ^7 white
];

/// Display names for base Quake III weapons indexed by `weapon_t` (`0..10`).
pub const WEAPON_NAMES: [&str; NUM_WEAPON_ICONS] = [
    "",
    "Gauntlet",
    "Machinegun",
    "Shotgun",
    "Grenade Launcher",
    "Rocket Launcher",
    "Lightning Gun",
    "Railgun",
    "Plasma Gun",
    "BFG10K",
];

/// Status-bar normal amber color (`CG_DrawStatusBar` `colors[0]`).
const STATUS_COLOR_NORMAL: [f32; 4] = [1.0, 0.69, 0.0, 1.0];

/// Status-bar low-health red color (`CG_DrawStatusBar` `colors[1]`).
const STATUS_COLOR_LOW: [f32; 4] = [1.0, 0.2, 0.2, 1.0];

/// Status-bar over-100 health white color (`CG_DrawStatusBar` `colors[3]`).
const STATUS_COLOR_OVER_100: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

const NUMBER_SHADER_PATHS: [&str; 11] = [
    "gfx/2d/numbers/zero_32b",
    "gfx/2d/numbers/one_32b",
    "gfx/2d/numbers/two_32b",
    "gfx/2d/numbers/three_32b",
    "gfx/2d/numbers/four_32b",
    "gfx/2d/numbers/five_32b",
    "gfx/2d/numbers/six_32b",
    "gfx/2d/numbers/seven_32b",
    "gfx/2d/numbers/eight_32b",
    "gfx/2d/numbers/nine_32b",
    "gfx/2d/numbers/minus_32b",
];

const CROSSHAIR_SHADER_PATHS: [&str; NUM_CROSSHAIRS] = [
    "gfx/2d/crosshaira",
    "gfx/2d/crosshairb",
    "gfx/2d/crosshairc",
    "gfx/2d/crosshaird",
    "gfx/2d/crosshaire",
    "gfx/2d/crosshairf",
    "gfx/2d/crosshairg",
    "gfx/2d/crosshairh",
    "gfx/2d/crosshairi",
    "gfx/2d/crosshairj",
];

const WEAPON_ICON_PATHS: [Option<&str>; NUM_WEAPON_ICONS] = [
    None,
    Some("icons/iconw_gauntlet"),
    Some("icons/iconw_machinegun"),
    Some("icons/iconw_shotgun"),
    Some("icons/iconw_grenade"),
    Some("icons/iconw_rocket"),
    Some("icons/iconw_lightning"),
    Some("icons/iconw_railgun"),
    Some("icons/iconw_plasma"),
    Some("icons/iconw_bfg"),
];

const CENTER_PRINT_MAX_LINE_CHARS: usize = 50;
const BIGCHAR_WIDTH_USIZE: usize = 16;
const CENTER_PRINT_CHAR_HEIGHT: i32 = 24;

/// Projection mode used by [`ScreenScale`] when mapping 640x480 virtual coordinates
/// onto the physical viewport.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AspectMode {
    /// Classic Quake III full-viewport stretch (`x_bias = 0`).
    #[default]
    Stretch,
    /// Aspect-preserving 4:3 projection centered horizontally on widescreen displays.
    PreserveAspect,
}

/// Virtual 640x480 to physical screen scaling factors (`cgs.screenXScale`,
/// `cgs.screenYScale`, `cgs.screenXBias`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenScale {
    /// Physical framebuffer width in pixels.
    pub width: f32,
    /// Physical framebuffer height in pixels.
    pub height: f32,
    /// Horizontal multiplier from virtual 640-pixel coordinates.
    pub x_scale: f32,
    /// Vertical multiplier from virtual 480-pixel coordinates.
    pub y_scale: f32,
    /// Horizontal pixel offset applied for widescreen pillarbox centering.
    pub x_bias: f32,
}

impl Default for ScreenScale {
    fn default() -> Self {
        Self::stretch(SCREEN_WIDTH, SCREEN_HEIGHT)
    }
}

impl ScreenScale {
    /// Constructs a [`ScreenScale`] for a physical viewport using the requested
    /// [`AspectMode`].
    pub fn new(width: f32, height: f32, mode: AspectMode) -> Self {
        match mode {
            AspectMode::Stretch => Self::stretch(width, height),
            AspectMode::PreserveAspect => Self::aspect_preserving(width, height),
        }
    }

    /// Constructs a classic Quake III stretch projection (`x_bias = 0.0`).
    pub fn stretch(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            x_scale: width / SCREEN_WIDTH,
            y_scale: height / SCREEN_HEIGHT,
            x_bias: 0.0,
        }
    }

    /// Constructs an aspect-preserving projection that pillarboxes a 4:3 virtual
    /// canvas centered inside wider viewports.
    pub fn aspect_preserving(width: f32, height: f32) -> Self {
        let y_scale = height / SCREEN_HEIGHT;
        if width * SCREEN_HEIGHT > height * SCREEN_WIDTH {
            let virtual_width_px = height * (SCREEN_WIDTH / SCREEN_HEIGHT);
            let x_bias = 0.5 * (width - virtual_width_px);
            Self {
                width,
                height,
                x_scale: y_scale,
                y_scale,
                x_bias,
            }
        } else {
            Self {
                width,
                height,
                x_scale: width / SCREEN_WIDTH,
                y_scale,
                x_bias: 0.0,
            }
        }
    }

    /// Projects a virtual 640x480 rectangle `(x, y, w, h)` to physical framebuffer
    /// pixel coordinates (`CG_AdjustFrom640`).
    pub fn adjust_from_640(&self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        (
            x * self.x_scale + self.x_bias,
            y * self.y_scale,
            w * self.x_scale,
            h * self.y_scale,
        )
    }
}

/// Rectangle in 640x480 virtual screen coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge X coordinate.
    pub x: f32,
    /// Top edge Y coordinate.
    pub y: f32,
    /// Width in virtual pixels.
    pub w: f32,
    /// Height in virtual pixels.
    pub h: f32,
}

impl Rect {
    /// Creates a virtual-space rectangle at `(x, y)` with size `(w, h)`.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// Controls how [`draw_string_ext`] treats embedded Quake III `^0`..`^7` color escapes.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ColorMode {
    /// Switch active RGBA color whenever a valid `^<alnum>` sequence appears.
    #[default]
    AllowColorEscapes,
    /// Strip color escape sequences while keeping the base color fixed (`forceColor = qtrue`).
    ForceBaseColor,
}

/// Controls whether [`draw_string_ext`] renders a black drop shadow beneath glyphs.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TextShadow {
    /// Render foreground glyphs only.
    #[default]
    None,
    /// Render a black shadow offset by `(2, 2)` virtual pixels before foreground glyphs.
    DropShadow,
}

/// Text styling parameters passed to [`draw_string_ext`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawStringStyle {
    /// Base RGBA color for foreground text (and alpha for drop shadows and escapes).
    pub color: [f32; 4],
    /// Whether `^0`..`^7` escapes override the base color.
    pub color_mode: ColorMode,
    /// Whether to draw a 2-pixel drop shadow.
    pub shadow: TextShadow,
    /// Glyph width in virtual coordinates.
    pub char_width: i32,
    /// Glyph height in virtual coordinates.
    pub char_height: i32,
    /// Optional cap on visible (non-escape) characters rendered.
    pub max_chars: Option<usize>,
}

impl Default for DrawStringStyle {
    fn default() -> Self {
        Self::big(1.0)
    }
}

impl DrawStringStyle {
    /// Style matching `CG_DrawBigString` (white with `alpha`, color escapes enabled, shadowed).
    pub const fn big(alpha: f32) -> Self {
        Self {
            color: [1.0, 1.0, 1.0, alpha],
            color_mode: ColorMode::AllowColorEscapes,
            shadow: TextShadow::DropShadow,
            char_width: BIGCHAR_WIDTH,
            char_height: BIGCHAR_HEIGHT,
            max_chars: None,
        }
    }

    /// Style matching `CG_DrawBigStringColor` (forced `color`, shadowed).
    pub const fn big_color(color: [f32; 4]) -> Self {
        Self {
            color,
            color_mode: ColorMode::ForceBaseColor,
            shadow: TextShadow::DropShadow,
            char_width: BIGCHAR_WIDTH,
            char_height: BIGCHAR_HEIGHT,
            max_chars: None,
        }
    }

    /// Style matching `CG_DrawSmallString` (white with `alpha`, color escapes enabled, unshadowed).
    pub const fn small(alpha: f32) -> Self {
        Self {
            color: [1.0, 1.0, 1.0, alpha],
            color_mode: ColorMode::AllowColorEscapes,
            shadow: TextShadow::None,
            char_width: SMALLCHAR_WIDTH,
            char_height: SMALLCHAR_HEIGHT,
            max_chars: None,
        }
    }

    /// Style matching `CG_DrawSmallStringColor` (forced `color`, unshadowed).
    pub const fn small_color(color: [f32; 4]) -> Self {
        Self {
            color,
            color_mode: ColorMode::ForceBaseColor,
            shadow: TextShadow::None,
            char_width: SMALLCHAR_WIDTH,
            char_height: SMALLCHAR_HEIGHT,
            max_chars: None,
        }
    }

    /// Style matching giant centered lines (`GIANTCHAR_WIDTH` x `GIANTCHAR_HEIGHT`, shadowed).
    pub const fn giant(color: [f32; 4]) -> Self {
        Self {
            color,
            color_mode: ColorMode::ForceBaseColor,
            shadow: TextShadow::DropShadow,
            char_width: GIANTCHAR_WIDTH,
            char_height: GIANTCHAR_HEIGHT,
            max_chars: None,
        }
    }
}

/// Enable/disable switch for individual HUD elements.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HudToggle {
    /// Element is hidden and emits no renderer calls.
    Disabled,
    /// Element is active and rendered normally.
    #[default]
    Enabled,
}

/// Crosshair color selection policy (`cg_crosshairHealth`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CrosshairColorMode {
    /// Render the crosshair in unmodulated white.
    FixedWhite,
    /// Tint the crosshair according to [`color_for_health`].
    #[default]
    HealthBased,
}

/// Quake III match gametype (`gametype_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum GameType {
    /// Free For All (`GT_FFA`).
    #[default]
    Ffa = 0,
    /// 1v1 Tournament (`GT_TOURNAMENT`).
    Tournament = 1,
    /// Single Player Arena (`GT_SINGLE_PLAYER`).
    SinglePlayer = 2,
    /// Team Deathmatch (`GT_TEAM`).
    Team = 3,
    /// Capture the Flag (`GT_CTF`).
    Ctf = 4,
}

impl GameType {
    /// Returns whether this gametype uses team-based scoring (`cgs.gametype >= GT_TEAM`).
    pub const fn is_team_game(self) -> bool {
        matches!(self, Self::Team | Self::Ctf)
    }
}

/// Quake III player team assignment (`team_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum Team {
    /// Non-team free-for-all participant (`TEAM_FREE`).
    #[default]
    Free = 0,
    /// Red team (`TEAM_RED`).
    Red = 1,
    /// Blue team (`TEAM_BLUE`).
    Blue = 2,
    /// Spectator (`TEAM_SPECTATOR`).
    Spectator = 3,
}

/// Indicates whether a player's rank is tied with at least one other player (`RANK_TIED_FLAG`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum RankTie {
    /// Unique holder of this rank.
    #[default]
    Untied,
    /// Tied with another player at the same score.
    Tied,
}

/// Award medal shader handles (`cgs.media.medal*`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MedalIcons {
    /// Impressive medal (`medal_impressive`).
    pub impressive: QHandle,
    /// Excellent medal (`medal_excellent`).
    pub excellent: QHandle,
    /// Gauntlet humiliation medal (`medal_gauntlet`).
    pub gauntlet: QHandle,
    /// Flag/base defense medal (`medal_defend`).
    pub defend: QHandle,
    /// Assist medal (`medal_assist`).
    pub assist: QHandle,
    /// Flag capture medal (`medal_capture`).
    pub capture: QHandle,
}

/// CTF flag status shader handles (`cgs.media.redFlagShader`, `blueFlagShader`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FlagIcons {
    /// Red flag status shaders (`[at_base, taken, dropped]`).
    pub red: [QHandle; 3],
    /// Blue flag status shaders (`[at_base, taken, dropped]`).
    pub blue: [QHandle; 3],
}

/// Shader handles registered for 2D HUD and scoreboard rendering (`cgMedia_t`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CgHudMedia {
    /// Big HUD digit shaders (`0`..`9` and `-` at index [`STAT_MINUS`]).
    pub numbers: [QHandle; 11],
    /// 16x16 ASCII glyph atlas shader (`gfx/2d/bigchars`).
    pub charset: QHandle,
    /// Solid white fill shader (`white`).
    pub white: QHandle,
    /// Crosshair shaders (`gfx/2d/crosshaira`..`gfx/2d/crosshairj`).
    pub crosshairs: [QHandle; NUM_CROSSHAIRS],
    /// 2D health icon shader (`icons/iconh_yellow`).
    pub health_icon: QHandle,
    /// 2D armor icon shader (`icons/iconr_yellow`).
    pub armor_icon: QHandle,
    /// 2D ammo icon shader (`icons/icona_machinegun`).
    pub ammo_icon: QHandle,
    /// Weapon icon shaders indexed by `weapon_t` (`0` unused, `1..=9` weapons).
    pub weapon_icons: [QHandle; NUM_WEAPON_ICONS],
    /// Timed powerup icon shaders indexed by `PW_*` (`1..=6`: quad, envirosuit, haste, invis, regen, flight).
    pub powerup_icons: [QHandle; NUM_POWERUP_ICONS],
    /// Weapon/score selection highlight frame (`gfx/2d/select`).
    pub select_shader: QHandle,
    /// Award medal icon shaders.
    pub medal_icons: MedalIcons,
    /// CTF flag status icon shaders.
    pub flag_icons: FlagIcons,
    /// Team status bar background gradient (`gfx/2d/colorbar.tga`).
    pub team_status_bar: QHandle,
    /// No-ammo overlay cross (`icons/noammo`).
    pub noammo_shader: QHandle,
    /// Lagometer background frame (`lagometer`).
    pub lagometer_shader: QHandle,
    /// Scoreboard `NAME` column header tab (`menu/tab/name.tga`).
    pub scoreboard_name: QHandle,
    /// Scoreboard `PING` column header tab (`menu/tab/ping.tga`).
    pub scoreboard_ping: QHandle,
    /// Scoreboard `SCORE` column header tab (`menu/tab/score.tga`).
    pub scoreboard_score: QHandle,
    /// Scoreboard `TIME` column header tab (`menu/tab/time.tga`).
    pub scoreboard_time: QHandle,
}

impl CgHudMedia {
    /// Registers all 2D HUD and scoreboard shaders through `renderer` (`CG_Init` / `CG_RegisterGraphics`).
    pub fn register(renderer: &mut impl RefExport) -> Self {
        let numbers = std::array::from_fn(|i| renderer.register_shader(NUMBER_SHADER_PATHS[i]));
        let charset = renderer.register_shader("gfx/2d/bigchars");
        let white = renderer.register_shader("white");
        let crosshairs =
            std::array::from_fn(|i| renderer.register_shader(CROSSHAIR_SHADER_PATHS[i]));
        let health_icon = renderer.register_shader_no_mip("icons/iconh_yellow");
        let armor_icon = renderer.register_shader_no_mip("icons/iconr_yellow");
        let ammo_icon = renderer.register_shader_no_mip("icons/icona_machinegun");
        let weapon_icons = std::array::from_fn(|i| {
            WEAPON_ICON_PATHS[i].map_or(QHandle::INVALID, |path| {
                renderer.register_shader_no_mip(path)
            })
        });
        let powerup_icons = std::array::from_fn(|i| {
            POWERUP_ICON_PATHS[i].map_or(QHandle::INVALID, |path| {
                renderer.register_shader_no_mip(path)
            })
        });
        let select_shader = renderer.register_shader("gfx/2d/select");
        let medal_icons = MedalIcons {
            impressive: renderer.register_shader_no_mip("medal_impressive"),
            excellent: renderer.register_shader_no_mip("medal_excellent"),
            gauntlet: renderer.register_shader_no_mip("medal_gauntlet"),
            defend: renderer.register_shader_no_mip("medal_defend"),
            assist: renderer.register_shader_no_mip("medal_assist"),
            capture: renderer.register_shader_no_mip("medal_capture"),
        };
        let flag_icons = FlagIcons {
            red: [
                renderer.register_shader_no_mip("icons/iconf_red1"),
                renderer.register_shader_no_mip("icons/iconf_red2"),
                renderer.register_shader_no_mip("icons/iconf_red3"),
            ],
            blue: [
                renderer.register_shader_no_mip("icons/iconf_blu1"),
                renderer.register_shader_no_mip("icons/iconf_blu2"),
                renderer.register_shader_no_mip("icons/iconf_blu3"),
            ],
        };
        let team_status_bar = renderer.register_shader("gfx/2d/colorbar.tga");
        let noammo_shader = renderer.register_shader("icons/noammo");
        let lagometer_shader = renderer.register_shader("lagometer");
        let scoreboard_name = renderer.register_shader_no_mip("menu/tab/name.tga");
        let scoreboard_ping = renderer.register_shader_no_mip("menu/tab/ping.tga");
        let scoreboard_score = renderer.register_shader_no_mip("menu/tab/score.tga");
        let scoreboard_time = renderer.register_shader_no_mip("menu/tab/time.tga");

        Self {
            numbers,
            charset,
            white,
            crosshairs,
            health_icon,
            armor_icon,
            ammo_icon,
            weapon_icons,
            powerup_icons,
            select_shader,
            medal_icons,
            flag_icons,
            team_status_bar,
            noammo_shader,
            lagometer_shader,
            scoreboard_name,
            scoreboard_ping,
            scoreboard_score,
            scoreboard_time,
        }
    }
}

/// Configuration controlling which 2D HUD panels are rendered (`cg_draw*` cvars).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudDrawConfig {
    /// Master switch for 2D HUD rendering (`cg_draw2D`).
    pub draw_2d: HudToggle,
    /// Bottom status bar visibility (`cg_drawStatus`).
    pub draw_status: HudToggle,
    /// Upper-right FPS readout visibility (`cg_drawFPS`).
    pub draw_fps: HudToggle,
    /// Upper-right match timer visibility (`cg_drawTimer`).
    pub draw_timer: HudToggle,
    /// Center crosshair visibility (`cg_drawCrosshair`).
    pub draw_crosshair: HudToggle,
    /// Crosshair size in 640x480 virtual pixels (`cg_crosshairSize`).
    pub crosshair_size: f32,
    /// Crosshair tinting mode (`cg_crosshairHealth`).
    pub crosshair_health: CrosshairColorMode,
    /// Selected crosshair index wrapped modulo [`NUM_CROSSHAIRS`].
    pub crosshair_index: usize,
    /// Lower-right lagometer visibility (`cg_lagometer`).
    pub lagometer: HudToggle,
}

impl Default for HudDrawConfig {
    fn default() -> Self {
        Self {
            draw_2d: HudToggle::Enabled,
            draw_status: HudToggle::Enabled,
            draw_fps: HudToggle::Disabled,
            draw_timer: HudToggle::Disabled,
            draw_crosshair: HudToggle::Enabled,
            crosshair_size: 24.0,
            crosshair_health: CrosshairColorMode::HealthBased,
            crosshair_index: 4,
            lagometer: HudToggle::Disabled,
        }
    }
}

/// Player and match state consumed by the 2D HUD pass (`cg_draw.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerHudData {
    /// Current health (`STAT_HEALTH`); `<= 0` means the player is dead.
    pub health: i32,
    /// Current armor (`STAT_ARMOR`).
    pub armor: i32,
    /// Ammo for the active weapon (`-1` hides the ammo field).
    pub ammo: i32,
    /// Active weapon slot (`0..10`).
    pub weapon: usize,
    /// Bitmask of owned weapons (`1 << slot`).
    pub weapons_mask: u32,
    /// Primary score (local/first score in FFA; Red team score in team modes).
    pub score: i32,
    /// Secondary score (runner-up score or [`SCORE_NOT_PRESENT`] in FFA; Blue score in team modes).
    pub score2: i32,
    /// Zero-based FFA rank (`PERS_RANK & ~RANK_TIED_FLAG`).
    pub rank: i32,
    /// Whether the player's rank is tied (`RANK_TIED_FLAG`).
    pub is_tied: bool,
    /// Current client time in milliseconds (`cg.time`).
    pub time_ms: i32,
    /// Level start time in milliseconds (`cgs.levelStartTime`).
    pub level_start_time_ms: i32,
    /// Smoothed frames per second.
    pub fps: i32,
    /// Display name of the last picked-up item.
    pub pickup_name: String,
    /// Shader handle for the last picked-up item icon.
    pub pickup_icon: QHandle,
    /// Timestamp when the pickup occurred (`0` = inactive).
    pub pickup_time_ms: i32,
    /// Display name of the most recent attacker.
    pub attacker_name: String,
    /// Timestamp when damage was received from the attacker (`0` = inactive).
    pub attacker_time_ms: i32,
    /// Multi-line center-printed notification text.
    pub center_print: String,
    /// Timestamp when the center-print began (`0` = inactive).
    pub center_print_time_ms: i32,
    /// Weapon index currently highlighted in the weapon selection bar.
    pub weapon_select: usize,
    /// Timestamp when weapon selection opened (`0` = inactive).
    pub weapon_select_time_ms: i32,
    /// Timestamp of the last damage taken (`0` = none).
    pub damage_time_ms: i32,
    /// Amount of damage taken at [`Self::damage_time_ms`].
    pub damage_value: i32,
    /// Active match gametype.
    pub gametype: GameType,
    /// Active powerup expiration timestamps in milliseconds indexed by `PW_*` (`ps.powerups`).
    pub powerups: [i32; 16],
}

impl Default for PlayerHudData {
    fn default() -> Self {
        Self {
            health: 100,
            armor: 0,
            ammo: -1,
            weapon: 0,
            weapons_mask: 0,
            score: 0,
            score2: SCORE_NOT_PRESENT,
            rank: 0,
            is_tied: false,
            time_ms: 0,
            level_start_time_ms: 0,
            fps: 0,
            pickup_name: String::new(),
            pickup_icon: QHandle::INVALID,
            pickup_time_ms: 0,
            attacker_name: String::new(),
            attacker_time_ms: 0,
            center_print: String::new(),
            center_print_time_ms: 0,
            weapon_select: 0,
            weapon_select_time_ms: 0,
            damage_time_ms: 0,
            damage_value: 0,
            gametype: GameType::Ffa,
            powerups: [0; 16],
        }
    }
}

/// Counts of 2D renderer quads emitted during a HUD or scoreboard draw pass.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct HudDrawStats {
    /// Number of non-glyph pictures and filled rectangles emitted.
    pub pics: usize,
    /// Number of bitmap character glyph quads emitted (including shadow passes).
    pub chars: usize,
}

impl HudDrawStats {
    /// Returns the total number of `draw_stretch_pic` calls recorded (`pics + chars`).
    pub const fn total(self) -> usize {
        self.pics + self.chars
    }

    /// Adds another section's draw counts into `self`.
    pub fn accumulate(&mut self, other: Self) {
        self.pics += other.pics;
        self.chars += other.chars;
    }
}

/// Scoreboard entry representing a single connected client (`score_t` + `clientInfo_t`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScoreEntry {
    /// Client slot number (`0..MAX_CLIENTS`).
    pub client_num: usize,
    /// Player display name (may contain `^0`..`^7` Q3 color escapes).
    pub name: String,
    /// Current frag or point total.
    pub score: i32,
    /// Network ping in milliseconds (`-1` means connecting).
    pub ping: i32,
    /// Minutes connected in the match.
    pub time_min: i32,
    /// Assigned player team.
    pub team: Team,
    /// True when this row belongs to the local player.
    pub is_local_player: bool,
    /// True when the player is marked ready during intermission.
    pub is_ready: bool,
    /// True when the player is spectating.
    pub is_spectator: bool,
}

impl ScoreEntry {
    /// Returns whether this entry should be treated as a spectator on the scoreboard.
    pub const fn effective_spectator(&self) -> bool {
        self.is_spectator || matches!(self.team, Team::Spectator)
    }
}

/// Full match state rendered by [`draw_scoreboard`] (`cg_scoreboard.c`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScoreboardData {
    /// Active match gametype.
    pub gametype: GameType,
    /// Team scores `[red, blue]`.
    pub team_scores: [i32; 2],
    /// Player score rows.
    pub entries: Vec<ScoreEntry>,
    /// Match frag limit (`0` = no limit).
    pub frag_limit: i32,
    /// Match CTF capture limit (`0` = no limit).
    pub capture_limit: i32,
    /// Match time limit in minutes (`0` = no limit).
    pub time_limit: i32,
    /// Current client time in milliseconds.
    pub now_ms: i32,
}

/// Maps a Quake III color escape character (`'0'`..`'7'`, or any ASCII alnum)
/// into a [`Q3_COLORS`] palette index (`ColorIndex` in `q_shared.h`).
pub fn color_index(ch: u8) -> usize {
    usize::from(ch.wrapping_sub(b'0') & 0x07)
}

/// Computes the HUD health indicator RGBA color (`CG_GetColorForHealth` in `cg_drawtools.c`).
///
/// Accounts for effective damage capacity contributed by `armor` up to the
/// [`ARMOR_PROTECTION`] cap. Dead players (`health <= 0`) map to black; low health
/// maps to red, mid health transitions through orange and yellow, and `>= 100`
/// effective health maps to white.
pub fn color_for_health(health: i32, armor: i32) -> [f32; 4] {
    if health <= 0 {
        return [0.0, 0.0, 0.0, 1.0];
    }

    let max_armor =
        f64_to_i32_trunc(f64::from(health) * ARMOR_PROTECTION / (1.0 - ARMOR_PROTECTION));
    let effective_armor = armor.min(max_armor);
    let total = health.saturating_add(effective_armor);

    let blue = if total >= 100 {
        1.0
    } else if total < 66 {
        0.0
    } else {
        i32_to_f32(total - 66) / 33.0
    };

    let green = if total > 60 {
        1.0
    } else if total < 30 {
        0.0
    } else {
        i32_to_f32(total - 30) / 30.0
    };

    [1.0, green, blue, 1.0]
}

/// Computes a white RGBA color that fades out over the final [`FADE_TIME`] ms of an
/// event (`CG_FadeColor` in `cg_drawtools.c`).
///
/// Returns `None` when `start_msec == 0`, `total_msec <= 0`, `now_ms < start_msec`,
/// or `now_ms - start_msec >= total_msec`.
pub fn fade_color(start_msec: i32, total_msec: i32, now_ms: i32) -> Option<[f32; 4]> {
    if start_msec == 0 || total_msec <= 0 {
        return None;
    }

    let elapsed = now_ms.saturating_sub(start_msec);
    if elapsed < 0 || elapsed >= total_msec {
        return None;
    }

    let remaining = total_msec - elapsed;
    let alpha = if remaining < FADE_TIME {
        i32_to_f32(remaining) / i32_to_f32(FADE_TIME)
    } else {
        1.0
    };

    Some([1.0, 1.0, 1.0, alpha])
}

/// Returns the standard Quake III HUD tint color for `team` (`CG_TeamColor`).
pub const fn team_color(team: Team) -> [f32; 4] {
    match team {
        Team::Red => [1.0, 0.2, 0.2, 1.0],
        Team::Blue => [0.2, 0.2, 1.0, 1.0],
        Team::Spectator => [0.7, 0.7, 0.7, 1.0],
        Team::Free => [1.0, 1.0, 1.0, 1.0],
    }
}

/// Counts visible characters in `text`, skipping valid Quake III `^<alnum>` color
/// escape sequences (`CG_DrawStrlen` in `cg_drawtools.c`).
pub fn draw_strlen(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut count = 0;

    while i < bytes.len() {
        if q_is_color_string(Some(&bytes[i..])) {
            i += 2;
        } else {
            count += 1;
            i += 1;
        }
    }

    count
}

/// Formats an ordinal placement string (`CG_PlaceString` in `cg_event.c`),
/// coloring 1st (blue), 2nd (red), and 3rd (yellow) and prefixing `"Tied for "`
/// when `tie == RankTie::Tied`.
pub fn place_string(rank_one_based: i32, tie: RankTie) -> String {
    let prefix = match tie {
        RankTie::Tied => "Tied for ",
        RankTie::Untied => "",
    };

    match rank_one_based {
        1 => format!("{prefix}^41st^7"),
        2 => format!("{prefix}^12nd^7"),
        3 => format!("{prefix}^33rd^7"),
        11 => format!("{prefix}11th"),
        12 => format!("{prefix}12th"),
        13 => format!("{prefix}13th"),
        n if n.rem_euclid(10) == 1 => format!("{prefix}{n}st"),
        n if n.rem_euclid(10) == 2 => format!("{prefix}{n}nd"),
        n if n.rem_euclid(10) == 3 => format!("{prefix}{n}rd"),
        n => format!("{prefix}{n}th"),
    }
}

/// Draws a textured quad specified in 640x480 virtual coordinates (`CG_DrawPic`).
pub fn draw_pic(renderer: &mut impl RefExport, scale: &ScreenScale, rect: Rect, shader: QHandle) {
    let (ax, ay, aw, ah) = scale.adjust_from_640(rect.x, rect.y, rect.w, rect.h);
    renderer.draw_stretch_pic(ax, ay, aw, ah, 0.0, 0.0, 1.0, 1.0, shader);
}

/// Draws a solid colored rectangle in 640x480 virtual coordinates (`CG_FillRect`).
pub fn fill_rect(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    white_shader: QHandle,
    rect: Rect,
    color: [f32; 4],
) {
    renderer.set_color(Some(color));
    let (ax, ay, aw, ah) = scale.adjust_from_640(rect.x, rect.y, rect.w, rect.h);
    renderer.draw_stretch_pic(ax, ay, aw, ah, 0.0, 0.0, 0.0, 0.0, white_shader);
    renderer.set_color(None);
}

/// Draws the left and right vertical borders of `rect` with width `border_size`
/// (`CG_DrawSides`).
pub fn draw_sides(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    white_shader: QHandle,
    rect: Rect,
    border_size: f32,
) {
    let (ax, ay, aw, ah) = scale.adjust_from_640(rect.x, rect.y, rect.w, rect.h);
    let scaled_size = border_size * scale.x_scale;
    renderer.draw_stretch_pic(ax, ay, scaled_size, ah, 0.0, 0.0, 0.0, 0.0, white_shader);
    renderer.draw_stretch_pic(
        ax + aw - scaled_size,
        ay,
        scaled_size,
        ah,
        0.0,
        0.0,
        0.0,
        0.0,
        white_shader,
    );
}

/// Draws the top and bottom horizontal borders of `rect` with height `border_size`
/// (`CG_DrawTopBottom`).
pub fn draw_top_bottom(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    white_shader: QHandle,
    rect: Rect,
    border_size: f32,
) {
    let (ax, ay, aw, ah) = scale.adjust_from_640(rect.x, rect.y, rect.w, rect.h);
    let scaled_size = border_size * scale.y_scale;
    renderer.draw_stretch_pic(ax, ay, aw, scaled_size, 0.0, 0.0, 0.0, 0.0, white_shader);
    renderer.draw_stretch_pic(
        ax,
        ay + ah - scaled_size,
        aw,
        scaled_size,
        0.0,
        0.0,
        0.0,
        0.0,
        white_shader,
    );
}

/// Draws an outlined rectangle of border thickness `border_size` in `color` (`CG_DrawRect`).
pub fn draw_rect(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    white_shader: QHandle,
    rect: Rect,
    border_size: f32,
    color: [f32; 4],
) {
    renderer.set_color(Some(color));
    draw_top_bottom(renderer, scale, white_shader, rect, border_size);
    draw_sides(
        renderer,
        scale,
        white_shader,
        Rect::new(
            rect.x,
            rect.y + border_size,
            rect.w,
            rect.h - border_size * 2.0,
        ),
        border_size,
    );
    renderer.set_color(None);
}

/// Draws a single glyph from the 16x16 `gfx/2d/bigchars` atlas (`CG_DrawChar`).
///
/// Space characters (`b' '`) are skipped without emitting a draw call. Returns `1`
/// when a glyph quad was emitted or `0` when skipped.
pub fn draw_char(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    charset: QHandle,
    rect: Rect,
    ch: u8,
) -> usize {
    if ch == b' ' {
        return 0;
    }

    let (ax, ay, aw, ah) = scale.adjust_from_640(rect.x, rect.y, rect.w, rect.h);
    let row = ch >> 4;
    let col = ch & 0x0f;
    let frow = f32::from(row) * GLYPH_CELL_UV;
    let fcol = f32::from(col) * GLYPH_CELL_UV;

    renderer.draw_stretch_pic(
        ax,
        ay,
        aw,
        ah,
        fcol,
        frow,
        fcol + GLYPH_CELL_UV,
        frow + GLYPH_CELL_UV,
        charset,
    );
    1
}

/// Draws a string with optional Q3 `^0`..`^7` color escape parsing, drop shadow,
/// and character cap (`CG_DrawStringExt`).
///
/// Returns the total number of glyph quads emitted (including shadow glyphs when
/// [`TextShadow::DropShadow`] is active).
pub fn draw_string_ext(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    charset: QHandle,
    x: f32,
    y: f32,
    text: &str,
    style: &DrawStringStyle,
) -> usize {
    let limit = style.max_chars.unwrap_or(usize::MAX);
    if text.is_empty() || limit == 0 {
        return 0;
    }

    let bytes = text.as_bytes();
    let char_w = i32_to_f32(style.char_width);
    let char_h = i32_to_f32(style.char_height);
    let mut emitted = 0_usize;

    if style.shadow == TextShadow::DropShadow {
        renderer.set_color(Some([0.0, 0.0, 0.0, style.color[3]]));
        let mut i = 0;
        let mut xx = x;
        let mut count = 0;
        while i < bytes.len() && count < limit {
            if q_is_color_string(Some(&bytes[i..])) {
                i += 2;
                continue;
            }
            emitted += draw_char(
                renderer,
                scale,
                charset,
                Rect::new(xx + 2.0, y + 2.0, char_w, char_h),
                bytes[i],
            );
            xx += char_w;
            count += 1;
            i += 1;
        }
    }

    renderer.set_color(Some(style.color));
    let mut i = 0;
    let mut xx = x;
    let mut count = 0;
    while i < bytes.len() && count < limit {
        if q_is_color_string(Some(&bytes[i..])) {
            if style.color_mode == ColorMode::AllowColorEscapes {
                let mut color = Q3_COLORS[color_index(bytes[i + 1])];
                color[3] = style.color[3];
                renderer.set_color(Some(color));
            }
            i += 2;
            continue;
        }
        emitted += draw_char(
            renderer,
            scale,
            charset,
            Rect::new(xx, y, char_w, char_h),
            bytes[i],
        );
        xx += char_w;
        count += 1;
        i += 1;
    }
    renderer.set_color(None);

    emitted
}

/// Draws a right-aligned big HUD integer using the `gfx/2d/numbers/*` shaders (`CG_DrawField`).
///
/// Field `width` is clamped to `1..=5` (width `0` draws nothing), and `value` is
/// clamped to the representable range for widths `1..=4` exactly as in `cg_draw.c`.
/// Returns the number of digit quads drawn.
pub fn draw_field(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    numbers: &[QHandle; 11],
    x: f32,
    y: f32,
    width: usize,
    value: i32,
) -> usize {
    if width == 0 {
        return 0;
    }

    let clamped_width = width.min(5);
    let clamped_value = match clamped_width {
        1 => value.clamp(0, 9),
        2 => value.clamp(-9, 99),
        3 => value.clamp(-99, 999),
        4 => value.clamp(-999, 9999),
        _ => value,
    };

    let formatted = format!("{clamped_value}");
    let bytes = formatted.as_bytes();
    let len = bytes.len().min(clamped_width);
    let digit_w = i32_to_f32(CHAR_WIDTH);
    let digit_h = i32_to_f32(CHAR_HEIGHT);
    let mut cur_x = x + 2.0 + usize_to_f32(clamped_width - len) * digit_w;
    let mut drawn = 0;

    for &byte in &bytes[..len] {
        let frame = if byte == b'-' {
            STAT_MINUS
        } else if byte.is_ascii_digit() {
            usize::from(byte - b'0')
        } else {
            continue;
        };
        draw_pic(
            renderer,
            scale,
            Rect::new(cur_x, y, digit_w, digit_h),
            numbers[frame],
        );
        cur_x += digit_w;
        drawn += 1;
    }

    drawn
}

/// Draws the bottom status bar with ammo, health, and armor fields plus 2D icons
/// (`CG_DrawStatusBar` in `cg_draw.c`).
pub fn draw_status_bar(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &PlayerHudData,
) -> HudDrawStats {
    let mut stats = HudDrawStats::default();
    let icon_offset_x = i32_to_f32(CHAR_WIDTH) * 3.0 + TEXT_ICON_SPACE;

    // Ammo block (left).
    if data.weapon > 0 && data.ammo > -1 {
        renderer.set_color(Some(STATUS_COLOR_NORMAL));
        stats.pics += draw_field(renderer, scale, &media.numbers, 0.0, 432.0, 3, data.ammo);
        renderer.set_color(None);

        let ammo_icon = if media.ammo_icon.is_valid() {
            media.ammo_icon
        } else {
            media
                .weapon_icons
                .get(data.weapon)
                .copied()
                .unwrap_or(QHandle::INVALID)
        };
        if ammo_icon.is_valid() {
            draw_pic(
                renderer,
                scale,
                Rect::new(icon_offset_x, 432.0, ICON_SIZE, ICON_SIZE),
                ammo_icon,
            );
            stats.pics += 1;
        }
    }

    // Health block (center).
    let health_digit_color = if data.health > 100 {
        STATUS_COLOR_OVER_100
    } else if data.health > 25 {
        STATUS_COLOR_NORMAL
    } else if data.health > 0 {
        if ((data.time_ms >> 8) & 1) == 0 {
            STATUS_COLOR_NORMAL
        } else {
            STATUS_COLOR_LOW
        }
    } else {
        STATUS_COLOR_LOW
    };

    renderer.set_color(Some(health_digit_color));
    stats.pics += draw_field(
        renderer,
        scale,
        &media.numbers,
        185.0,
        432.0,
        3,
        data.health,
    );

    let health_tint = color_for_health(data.health, data.armor);
    renderer.set_color(Some(health_tint));
    if media.health_icon.is_valid() {
        let icon_size = damage_pulse_icon_size(data);
        draw_pic(
            renderer,
            scale,
            Rect::new(
                185.0 + icon_offset_x,
                SCREEN_HEIGHT - icon_size,
                icon_size,
                icon_size,
            ),
            media.health_icon,
        );
        stats.pics += 1;
    }
    renderer.set_color(None);

    // Armor block (right).
    if data.armor > 0 {
        renderer.set_color(Some(STATUS_COLOR_NORMAL));
        stats.pics += draw_field(renderer, scale, &media.numbers, 370.0, 432.0, 3, data.armor);
        renderer.set_color(None);

        if media.armor_icon.is_valid() {
            draw_pic(
                renderer,
                scale,
                Rect::new(370.0 + icon_offset_x, 432.0, ICON_SIZE, ICON_SIZE),
                media.armor_icon,
            );
            stats.pics += 1;
        }
    }

    stats
}

fn damage_pulse_icon_size(data: &PlayerHudData) -> f32 {
    if data.damage_time_ms > 0 && data.damage_value > 0 {
        let elapsed = data.time_ms.saturating_sub(data.damage_time_ms);
        if (0..DAMAGE_TIME).contains(&elapsed) {
            let frac = i32_to_f32(elapsed) / i32_to_f32(DAMAGE_TIME);
            return ICON_SIZE * (1.0 + 0.25 * (1.0 - frac));
        }
    }
    ICON_SIZE
}

/// Draws the upper-right HUD elements: FPS readout, `M:SS` match timer, FFA/Team
/// score boxes, and last attacker banner (`CG_DrawUpperRight` + `CG_DrawScores`).
pub fn draw_upper_right(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    config: &HudDrawConfig,
    data: &PlayerHudData,
) -> HudDrawStats {
    let mut stats = HudDrawStats::default();
    let mut y = 0.0_f32;
    let big_style = DrawStringStyle::big(1.0);
    let line_step = i32_to_f32(BIGCHAR_HEIGHT) + 4.0;

    if config.draw_fps == HudToggle::Enabled {
        let text = format!("{}fps", data.fps);
        let w = usize_to_f32(draw_strlen(&text) * BIGCHAR_WIDTH_USIZE);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            635.0 - w,
            y + 2.0,
            &text,
            &big_style,
        );
        y += line_step;
    }

    if config.draw_timer == HudToggle::Enabled {
        let msec = data.time_ms.saturating_sub(data.level_start_time_ms).max(0);
        let total_secs = msec / 1000;
        let mins = total_secs / 60;
        let rem_secs = total_secs - mins * 60;
        let tens = rem_secs / 10;
        let ones = rem_secs - tens * 10;
        let text = format!("{mins}:{tens}{ones}");
        let w = usize_to_f32(draw_strlen(&text) * BIGCHAR_WIDTH_USIZE);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            635.0 - w,
            y + 2.0,
            &text,
            &big_style,
        );
        y += line_step;
    }

    // Score boxes (Team red/blue or FFA primary/secondary).
    let (score_y, score_stats) = draw_compact_scores(renderer, scale, media, data, y + 4.0);
    stats.accumulate(score_stats);
    y = score_y;

    // Last attacker banner.
    if data.health > 0 && data.attacker_time_ms > 0 && !data.attacker_name.is_empty() {
        let elapsed = data.time_ms.saturating_sub(data.attacker_time_ms);
        if (0..=ATTACKER_HEAD_TIME).contains(&elapsed) {
            let w = usize_to_f32(draw_strlen(&data.attacker_name) * BIGCHAR_WIDTH_USIZE);
            let attacker_style = DrawStringStyle::big(0.5);
            stats.chars += draw_string_ext(
                renderer,
                scale,
                media.charset,
                SCREEN_WIDTH - w,
                y,
                &data.attacker_name,
                &attacker_style,
            );
        }
    }

    stats
}

#[derive(Clone, Copy)]
struct ScoreBoxSpec {
    y: f32,
    height: f32,
    value: i32,
    bg_color: [f32; 4],
    highlight: QHandle,
}

fn draw_score_box(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    right_x: f32,
    spec: ScoreBoxSpec,
    stats: &mut HudDrawStats,
) -> f32 {
    let label = format!("{:2}", spec.value);
    let width = usize_to_f32(draw_strlen(&label) * BIGCHAR_WIDTH_USIZE) + 8.0;
    let x = right_x - width;
    let rect = Rect::new(x, spec.y - 4.0, width, spec.height);

    fill_rect(renderer, scale, media.white, rect, spec.bg_color);
    stats.pics += 1;

    if spec.highlight.is_valid() {
        draw_pic(renderer, scale, rect, spec.highlight);
        stats.pics += 1;
    }

    let big_style = DrawStringStyle::big(1.0);
    stats.chars += draw_string_ext(
        renderer,
        scale,
        media.charset,
        x + 4.0,
        spec.y,
        &label,
        &big_style,
    );
    x
}

fn draw_compact_scores(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &PlayerHudData,
    y: f32,
) -> (f32, HudDrawStats) {
    let mut stats = HudDrawStats::default();
    let box_h = i32_to_f32(BIGCHAR_HEIGHT) + 8.0;
    let mut x = SCREEN_WIDTH;

    if data.gametype.is_team_game() {
        x = draw_score_box(
            renderer,
            scale,
            media,
            x,
            ScoreBoxSpec {
                y,
                height: box_h,
                value: data.score2,
                bg_color: [0.0, 0.0, 1.0, 0.33],
                highlight: QHandle::INVALID,
            },
            &mut stats,
        );
        let _ = draw_score_box(
            renderer,
            scale,
            media,
            x,
            ScoreBoxSpec {
                y,
                height: box_h,
                value: data.score,
                bg_color: [1.0, 0.0, 0.0, 0.33],
                highlight: QHandle::INVALID,
            },
            &mut stats,
        );
    } else {
        if data.score2 != SCORE_NOT_PRESENT {
            x = draw_score_box(
                renderer,
                scale,
                media,
                x,
                ScoreBoxSpec {
                    y,
                    height: box_h,
                    value: data.score2,
                    bg_color: [0.5, 0.5, 0.5, 0.33],
                    highlight: QHandle::INVALID,
                },
                &mut stats,
            );
        }
        let (bg_color, highlight) = if data.rank == 0 {
            ([0.0, 0.0, 1.0, 0.33], media.select_shader)
        } else {
            ([0.5, 0.5, 0.5, 0.33], QHandle::INVALID)
        };
        let _ = draw_score_box(
            renderer,
            scale,
            media,
            x,
            ScoreBoxSpec {
                y,
                height: box_h,
                value: data.score,
                bg_color,
                highlight,
            },
            &mut stats,
        );
    }

    (y + box_h + 4.0, stats)
}

/// Draws the centered crosshair with optional health-based coloring and pickup pulse
/// (`CG_DrawCrosshair` in `cg_draw.c`).
pub fn draw_crosshair(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    config: &HudDrawConfig,
    data: &PlayerHudData,
) -> HudDrawStats {
    if config.draw_crosshair == HudToggle::Disabled || config.crosshair_size <= 0.0 {
        return HudDrawStats::default();
    }

    match config.crosshair_health {
        CrosshairColorMode::HealthBased => {
            renderer.set_color(Some(color_for_health(data.health, data.armor)));
        }
        CrosshairColorMode::FixedWhite => {
            renderer.set_color(None);
        }
    }

    let mut size = config.crosshair_size;
    if data.pickup_time_ms > 0 {
        let elapsed = data.time_ms.saturating_sub(data.pickup_time_ms);
        if elapsed > 0 && elapsed < ITEM_BLOB_TIME {
            let frac = i32_to_f32(elapsed) / i32_to_f32(ITEM_BLOB_TIME);
            size *= 1.0 + frac;
        }
    }

    let shader = media.crosshairs[config.crosshair_index % NUM_CROSSHAIRS];
    let rect = Rect::new(
        (SCREEN_WIDTH - size) * 0.5,
        (SCREEN_HEIGHT - size) * 0.5,
        size,
        size,
    );
    draw_pic(renderer, scale, rect, shader);
    renderer.set_color(None);

    HudDrawStats { pics: 1, chars: 0 }
}

/// Draws the lower-left item pickup banner fading out over [`PICKUP_DISPLAY_TIME`] (3000 ms)
/// (`CG_DrawPickupItem` in `cg_draw.c`).
pub fn draw_pickup_item(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &PlayerHudData,
) -> HudDrawStats {
    if data.health <= 0 || data.pickup_time_ms == 0 || data.pickup_name.is_empty() {
        return HudDrawStats::default();
    }

    let Some(fade) = fade_color(data.pickup_time_ms, PICKUP_DISPLAY_TIME, data.time_ms) else {
        return HudDrawStats::default();
    };

    let mut stats = HudDrawStats::default();
    let y = SCREEN_HEIGHT - ICON_SIZE * 2.0;

    renderer.set_color(Some(fade));
    if data.pickup_icon.is_valid() {
        draw_pic(
            renderer,
            scale,
            Rect::new(8.0, y, ICON_SIZE, ICON_SIZE),
            data.pickup_icon,
        );
        stats.pics += 1;
    }

    let text_y = y + (ICON_SIZE - i32_to_f32(BIGCHAR_HEIGHT)) * 0.5;
    let style = DrawStringStyle::big(fade[3]);
    stats.chars += draw_string_ext(
        renderer,
        scale,
        media.charset,
        ICON_SIZE + 16.0,
        text_y,
        &data.pickup_name,
        &style,
    );
    renderer.set_color(None);

    stats
}

/// Draws a multi-line centered notification string with alpha fade-out
/// (`CG_DrawCenterString` in `cg_draw.c`).
pub fn draw_center_string(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &PlayerHudData,
) -> HudDrawStats {
    if data.center_print_time_ms == 0 || data.center_print.is_empty() {
        return HudDrawStats::default();
    }

    let Some(color) = fade_color(
        data.center_print_time_ms,
        DEFAULT_CENTER_PRINT_TIME,
        data.time_ms,
    ) else {
        return HudDrawStats::default();
    };

    let lines: Vec<&str> = data.center_print.split('\n').collect();
    let mut y = SCREEN_HEIGHT * 0.30 - usize_to_f32(lines.len()) * i32_to_f32(BIGCHAR_HEIGHT) * 0.5;
    let line_advance = i32_to_f32(CENTER_PRINT_CHAR_HEIGHT);
    let style = DrawStringStyle {
        color,
        color_mode: ColorMode::AllowColorEscapes,
        shadow: TextShadow::DropShadow,
        char_width: BIGCHAR_WIDTH,
        char_height: CENTER_PRINT_CHAR_HEIGHT,
        max_chars: Some(CENTER_PRINT_MAX_LINE_CHARS),
    };

    let mut stats = HudDrawStats::default();
    for line in lines {
        let visible_chars = draw_strlen(line).min(CENTER_PRINT_MAX_LINE_CHARS);
        let w = usize_to_f32(visible_chars * BIGCHAR_WIDTH_USIZE);
        let x = (SCREEN_WIDTH - w) * 0.5;
        stats.chars += draw_string_ext(renderer, scale, media.charset, x, y, line, &style);
        y += line_advance;
    }

    stats
}

/// Draws the horizontal `1..=9` weapon selection bar with selection highlight and
/// centered active weapon name (`CG_DrawWeaponSelect` in `cg_weapons.c`).
pub fn draw_weapon_select(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &PlayerHudData,
) -> HudDrawStats {
    if data.health <= 0 || data.weapon_select_time_ms == 0 {
        return HudDrawStats::default();
    }

    let Some(color) = fade_color(data.weapon_select_time_ms, WEAPON_SELECT_TIME, data.time_ms)
    else {
        return HudDrawStats::default();
    };

    let count = (1..NUM_WEAPON_ICONS)
        .filter(|&slot| (data.weapons_mask & (1_u32 << slot)) != 0)
        .count();
    if count == 0 {
        return HudDrawStats::default();
    }

    let mut stats = HudDrawStats::default();
    renderer.set_color(Some(color));

    let mut x = 320.0 - usize_to_f32(count) * 20.0;
    let y = 380.0;

    for slot in 1..NUM_WEAPON_ICONS {
        if (data.weapons_mask & (1_u32 << slot)) == 0 {
            continue;
        }
        draw_pic(
            renderer,
            scale,
            Rect::new(x, y, 32.0, 32.0),
            media.weapon_icons[slot],
        );
        stats.pics += 1;

        if slot == data.weapon_select {
            draw_pic(
                renderer,
                scale,
                Rect::new(x - 4.0, y - 4.0, 40.0, 40.0),
                media.select_shader,
            );
            stats.pics += 1;
        }
        x += 40.0;
    }

    if let Some(&name) = WEAPON_NAMES.get(data.weapon_select)
        && !name.is_empty()
    {
        let w = usize_to_f32(draw_strlen(name) * BIGCHAR_WIDTH_USIZE);
        let text_x = (SCREEN_WIDTH - w) * 0.5;
        let style = DrawStringStyle::big_color(color);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            text_x,
            y - 22.0,
            name,
            &style,
        );
    }

    renderer.set_color(None);
    stats
}

/// Draws active timed powerup icons and countdown timers stacked upward on the right side
/// of the screen (`CG_DrawPowerups` in `code/cgame/cg_draw.c`).
pub fn draw_powerups(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &PlayerHudData,
) -> HudDrawStats {
    let mut stats = HudDrawStats::default();
    if data.health <= 0 {
        return stats;
    }

    let mut active: [(usize, i32); NUM_POWERUP_ICONS] = [(0, 0); NUM_POWERUP_ICONS];
    let mut count = 0_usize;
    for slot in 1..NUM_POWERUP_ICONS {
        let until = data.powerups[slot];
        if until <= 0 || until == i32::MAX {
            continue;
        }
        let remaining_ms = until.saturating_sub(data.time_ms);
        if remaining_ms <= 0 || !media.powerup_icons[slot].is_valid() {
            continue;
        }
        active[count] = (slot, remaining_ms);
        count += 1;
    }
    if count == 0 {
        return stats;
    }

    let active_slice = &mut active[..count];
    active_slice.sort_by_key(|&(_, rem)| rem);

    let mut y = SCREEN_HEIGHT - ICON_SIZE - i32_to_f32(BIGCHAR_HEIGHT + 8) - 8.0; // 400.0
    let digit_x = SCREEN_WIDTH - ICON_SIZE - i32_to_f32(CHAR_WIDTH * 2); // 528.0
    let blink_window = POWERUP_BLINKS * POWERUP_BLINK_TIME_MS;

    for &(slot, remaining_ms) in active_slice.iter() {
        y -= ICON_SIZE;
        renderer.set_color(Some(STATUS_COLOR_LOW));
        stats.pics += draw_field(
            renderer,
            scale,
            &media.numbers,
            digit_x,
            y,
            2,
            remaining_ms / 1_000,
        );

        if remaining_ms >= blink_window {
            renderer.set_color(None);
        } else {
            let frac = (i32_to_f32(remaining_ms) / i32_to_f32(POWERUP_BLINK_TIME_MS)).fract();
            renderer.set_color(Some([frac, frac, frac, frac]));
        }
        draw_pic(
            renderer,
            scale,
            Rect::new(SCREEN_WIDTH - ICON_SIZE, y, ICON_SIZE, ICON_SIZE),
            media.powerup_icons[slot],
        );
        stats.pics += 1;
    }
    renderer.set_color(None);
    stats
}

/// Executes the top-level 2D HUD pass across all active sections (`CG_Draw2D`),
/// returning aggregate picture and character counts emitted to `renderer`.
pub fn draw_2d(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    config: &HudDrawConfig,
    data: &PlayerHudData,
) -> HudDrawStats {
    if config.draw_2d == HudToggle::Disabled {
        return HudDrawStats::default();
    }

    let mut stats = HudDrawStats::default();

    if data.health > 0 {
        if config.draw_status == HudToggle::Enabled {
            stats.accumulate(draw_status_bar(renderer, scale, media, data));
        }
        stats.accumulate(draw_powerups(renderer, scale, media, data));
        stats.accumulate(draw_crosshair(renderer, scale, media, config, data));
        stats.accumulate(draw_weapon_select(renderer, scale, media, data));
    }

    if config.lagometer == HudToggle::Enabled && media.lagometer_shader.is_valid() {
        renderer.set_color(None);
        draw_pic(
            renderer,
            scale,
            Rect::new(SCREEN_WIDTH - 48.0, SCREEN_HEIGHT - 48.0, 48.0, 48.0),
            media.lagometer_shader,
        );
        stats.pics += 1;
    }

    stats.accumulate(draw_upper_right(renderer, scale, media, config, data));
    stats.accumulate(draw_pickup_item(renderer, scale, media, data));
    stats.accumulate(draw_center_string(renderer, scale, media, data));

    stats
}

/// Sorts scoreboard entries matching Quake III `SortRanks`:
/// active players before spectators, descending score, ascending ping, and
/// ascending `client_num` as a deterministic tie-breaker.
pub fn sort_scores(entries: &mut [ScoreEntry]) {
    entries.sort_by(|a, b| {
        a.effective_spectator()
            .cmp(&b.effective_spectator())
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.ping.cmp(&b.ping))
            .then_with(|| a.client_num.cmp(&b.client_num))
    });
}

/// Draws the in-game FFA or two-column Team/CTF scoreboard (`CG_DrawScoreboard`
/// in `code/cgame/cg_scoreboard.c`).
pub fn draw_scoreboard(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &ScoreboardData,
) -> HudDrawStats {
    let mut sorted = data.entries.clone();
    sort_scores(&mut sorted);

    let mut stats = HudDrawStats::default();
    stats.accumulate(draw_scoreboard_header(
        renderer, scale, media, data, &sorted,
    ));

    if data.gametype.is_team_game() {
        stats.accumulate(draw_team_scoreboard(renderer, scale, media, data, &sorted));
    } else {
        stats.accumulate(draw_ffa_scoreboard(renderer, scale, media, &sorted));
    }

    stats
}

fn draw_scoreboard_header(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &ScoreboardData,
    sorted: &[ScoreEntry],
) -> HudDrawStats {
    let mut stats = HudDrawStats::default();
    let big_style = DrawStringStyle::big(1.0);

    // Optional limit summary line at y = 40.
    let limit_text = format_match_limits(data);
    if !limit_text.is_empty() {
        let small_style = DrawStringStyle::small(1.0);
        let w = usize_to_f32(draw_strlen(&limit_text) * 8);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            (SCREEN_WIDTH - w) * 0.5,
            40.0,
            &limit_text,
            &small_style,
        );
    }

    // Primary status banner at y = 60.
    let headline = if data.gametype.is_team_game() {
        let [red, blue] = data.team_scores;
        match red.cmp(&blue) {
            Ordering::Equal => format!("Teams are tied at {red}"),
            Ordering::Greater => format!("Red leads {red} to {blue}"),
            Ordering::Less => format!("Blue leads {blue} to {red}"),
        }
    } else {
        ffa_headline(sorted)
    };

    if !headline.is_empty() {
        let w = usize_to_f32(draw_strlen(&headline) * BIGCHAR_WIDTH_USIZE);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            (SCREEN_WIDTH - w) * 0.5,
            60.0,
            &headline,
            &big_style,
        );
    }

    stats
}

fn format_match_limits(data: &ScoreboardData) -> String {
    let mut parts = Vec::new();
    if data.gametype == GameType::Ctf && data.capture_limit > 0 {
        parts.push(format!("Capturelimit: {}", data.capture_limit));
    } else if data.frag_limit > 0 {
        parts.push(format!("Fraglimit: {}", data.frag_limit));
    }
    if data.time_limit > 0 {
        parts.push(format!("Timelimit: {}", data.time_limit));
    }
    parts.join("  ")
}

fn ffa_headline(sorted: &[ScoreEntry]) -> String {
    let active: Vec<&ScoreEntry> = sorted
        .iter()
        .filter(|entry| !entry.effective_spectator())
        .collect();
    let Some((rank_zero_based, local)) = active
        .iter()
        .enumerate()
        .find(|(_, entry)| entry.is_local_player)
    else {
        return String::from("Scoreboard");
    };

    let same_score_count = active
        .iter()
        .filter(|entry| entry.score == local.score)
        .count();
    let tie = if same_score_count > 1 {
        RankTie::Tied
    } else {
        RankTie::Untied
    };
    let first_with_score = active
        .iter()
        .position(|entry| entry.score == local.score)
        .unwrap_or(rank_zero_based);
    let rank_one_based = i32::try_from(first_with_score + 1).unwrap_or(i32::MAX);
    format!(
        "{} place with {}",
        place_string(rank_one_based, tie),
        local.score
    )
}

fn draw_ffa_scoreboard(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    sorted: &[ScoreEntry],
) -> HudDrawStats {
    let mut stats = HudDrawStats::default();
    let header_y = i32_to_f32(SB_HEADER);
    let rating_half = i32_to_f32(SB_RATING_WIDTH) * 0.5;
    let score_x = i32_to_f32(SB_SCORELINE_X + BIGCHAR_WIDTH) + rating_half;
    let ping_x = i32_to_f32(SB_SCORELINE_X + 12 * BIGCHAR_WIDTH + 8) - rating_half;
    let time_x = i32_to_f32(SB_SCORELINE_X + 17 * BIGCHAR_WIDTH + 8) - rating_half;
    let name_x = i32_to_f32(SB_SCORELINE_X + 22 * BIGCHAR_WIDTH) - rating_half;

    let tab_headers = [
        (score_x, media.scoreboard_score, "SCORE"),
        (ping_x, media.scoreboard_ping, "PING"),
        (time_x, media.scoreboard_time, "TIME"),
        (name_x, media.scoreboard_name, "NAME"),
    ];
    let small_style = DrawStringStyle::small(1.0);
    for (x, shader, label) in tab_headers {
        if shader.is_valid() {
            draw_pic(renderer, scale, Rect::new(x, header_y, 64.0, 32.0), shader);
            stats.pics += 1;
        } else {
            stats.chars += draw_string_ext(
                renderer,
                scale,
                media.charset,
                x,
                header_y + 8.0,
                label,
                &small_style,
            );
        }
    }

    let (max_clients, line_height) = if sorted.len() > SB_MAXCLIENTS_NORMAL {
        (SB_MAXCLIENTS_INTER, SB_INTER_HEIGHT)
    } else {
        (SB_MAXCLIENTS_NORMAL, SB_NORMAL_HEIGHT)
    };

    let mut y = i32_to_f32(SB_TOP);
    let step = i32_to_f32(line_height);
    let mut local_drawn = false;

    for (idx, entry) in sorted.iter().take(max_clients).enumerate() {
        let rank_for_highlight = if entry.effective_spectator() {
            None
        } else {
            Some(idx)
        };
        if entry.is_local_player {
            local_drawn = true;
        }
        stats.accumulate(draw_ffa_row(
            renderer,
            scale,
            media,
            y,
            entry,
            rank_for_highlight,
        ));
        y += step;
    }

    if !local_drawn
        && let Some((idx, local)) = sorted
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.is_local_player)
    {
        let rank_for_highlight = if local.effective_spectator() {
            None
        } else {
            Some(idx)
        };
        stats.accumulate(draw_ffa_row(
            renderer,
            scale,
            media,
            y,
            local,
            rank_for_highlight,
        ));
    }

    stats
}

fn draw_ffa_row(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    y: f32,
    entry: &ScoreEntry,
    rank: Option<usize>,
) -> HudDrawStats {
    let mut stats = HudDrawStats::default();
    let rating_half = i32_to_f32(SB_RATING_WIDTH) * 0.5;

    if entry.is_local_player {
        let hcolor = match rank {
            Some(0) => [0.0, 0.0, 0.7, 0.7],
            Some(1) => [0.7, 0.0, 0.0, 0.7],
            Some(2) => [0.7, 0.7, 0.0, 0.7],
            _ => [0.7, 0.7, 0.7, 0.7],
        };
        let bar_x = i32_to_f32(SB_SCORELINE_X + BIGCHAR_WIDTH) + rating_half;
        let bar_w = SCREEN_WIDTH - i32_to_f32(SB_SCORELINE_X + BIGCHAR_WIDTH);
        fill_rect(
            renderer,
            scale,
            media.white,
            Rect::new(bar_x, y, bar_w, i32_to_f32(BIGCHAR_HEIGHT) + 1.0),
            hcolor,
        );
        stats.pics += 1;
    }

    let line = if entry.ping == -1 {
        format!(" connecting    {}", entry.name)
    } else if entry.effective_spectator() {
        format!(
            " SPECT {:3} {:4} {}",
            entry.ping, entry.time_min, entry.name
        )
    } else {
        format!(
            "{:5} {:4} {:4} {}",
            entry.score, entry.ping, entry.time_min, entry.name
        )
    };

    let big_style = DrawStringStyle::big(1.0);
    stats.chars += draw_string_ext(
        renderer,
        scale,
        media.charset,
        i32_to_f32(SB_SCORELINE_X) + rating_half,
        y,
        &line,
        &big_style,
    );

    if entry.is_ready {
        let ready_style = DrawStringStyle::big_color([1.0, 1.0, 1.0, 1.0]);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            32.0 + rating_half,
            y,
            "READY",
            &ready_style,
        );
    }

    stats
}

fn draw_team_scoreboard(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    data: &ScoreboardData,
    sorted: &[ScoreEntry],
) -> HudDrawStats {
    let red_players: Vec<&ScoreEntry> = sorted
        .iter()
        .filter(|e| !e.effective_spectator() && e.team == Team::Red)
        .collect();
    let blue_players: Vec<&ScoreEntry> = sorted
        .iter()
        .filter(|e| !e.effective_spectator() && e.team == Team::Blue)
        .collect();
    let spectators: Vec<&ScoreEntry> = sorted.iter().filter(|e| e.effective_spectator()).collect();

    let mut stats = HudDrawStats::default();
    let col_w = 296.0_f32;
    let header_y = i32_to_f32(SB_HEADER);

    let red_flag = if data.gametype == GameType::Ctf {
        media.flag_icons.red[0]
    } else {
        QHandle::INVALID
    };
    let blue_flag = if data.gametype == GameType::Ctf {
        media.flag_icons.blue[0]
    } else {
        QHandle::INVALID
    };

    let red_end_y = draw_team_column(
        renderer,
        scale,
        media,
        TeamColumnSpec {
            x: 16.0,
            y: header_y,
            width: col_w,
            title: "RED TEAM",
            team_score: data.team_scores[0],
            bg_color: [1.0, 0.0, 0.0, 0.33],
            flag_icon: red_flag,
        },
        &red_players,
        &mut stats,
    );

    let blue_end_y = draw_team_column(
        renderer,
        scale,
        media,
        TeamColumnSpec {
            x: 328.0,
            y: header_y,
            width: col_w,
            title: "BLUE TEAM",
            team_score: data.team_scores[1],
            bg_color: [0.0, 0.0, 1.0, 0.33],
            flag_icon: blue_flag,
        },
        &blue_players,
        &mut stats,
    );

    let mut spec_y = red_end_y.max(blue_end_y) + 12.0;
    let small_style = DrawStringStyle::small(1.0);
    for spec in spectators {
        if spec.is_local_player {
            fill_rect(
                renderer,
                scale,
                media.white,
                Rect::new(
                    16.0,
                    spec_y,
                    SCREEN_WIDTH - 32.0,
                    i32_to_f32(SMALLCHAR_HEIGHT) + 2.0,
                ),
                [0.7, 0.7, 0.7, 0.7],
            );
            stats.pics += 1;
        }
        let line = format!("SPECT  {:3} {:3} {}", spec.ping, spec.time_min, spec.name);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            24.0,
            spec_y,
            &line,
            &small_style,
        );
        spec_y += i32_to_f32(SMALLCHAR_HEIGHT) + 4.0;
    }

    stats
}

#[derive(Clone, Copy)]
struct TeamColumnSpec<'a> {
    x: f32,
    y: f32,
    width: f32,
    title: &'a str,
    team_score: i32,
    bg_color: [f32; 4],
    flag_icon: QHandle,
}

fn draw_team_column(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    spec: TeamColumnSpec<'_>,
    players: &[&ScoreEntry],
    stats: &mut HudDrawStats,
) -> f32 {
    let row_h = i32_to_f32(SMALLCHAR_HEIGHT) + 4.0;
    let header_h = 24.0_f32;
    let body_h = usize_to_f32(players.len().max(1)) * row_h + 24.0;

    fill_rect(
        renderer,
        scale,
        media.white,
        Rect::new(spec.x, spec.y, spec.width, header_h + body_h),
        spec.bg_color,
    );
    stats.pics += 1;

    let heading_x = if spec.flag_icon.is_valid() {
        draw_pic(
            renderer,
            scale,
            Rect::new(spec.x + 6.0, spec.y + 4.0, 16.0, 16.0),
            spec.flag_icon,
        );
        stats.pics += 1;
        spec.x + 26.0
    } else {
        spec.x + 8.0
    };

    let heading = format!("{}  {}", spec.title, spec.team_score);
    let big_style = DrawStringStyle::big(1.0);
    stats.chars += draw_string_ext(
        renderer,
        scale,
        media.charset,
        heading_x,
        spec.y + 4.0,
        &heading,
        &big_style,
    );

    let sub_y = spec.y + header_h + 2.0;
    let sub_style = DrawStringStyle::small_color([0.85, 0.85, 0.85, 1.0]);
    stats.chars += draw_string_ext(
        renderer,
        scale,
        media.charset,
        spec.x + 6.0,
        sub_y,
        "  SC  PG  TM NAME",
        &sub_style,
    );

    let mut row_y = sub_y + i32_to_f32(SMALLCHAR_HEIGHT) + 4.0;
    for entry in players {
        draw_team_player_row(renderer, scale, media, spec, row_y, entry, stats);
        row_y += row_h;
    }

    row_y
}

fn draw_team_player_row(
    renderer: &mut impl RefExport,
    scale: &ScreenScale,
    media: &CgHudMedia,
    spec: TeamColumnSpec<'_>,
    row_y: f32,
    entry: &ScoreEntry,
    stats: &mut HudDrawStats,
) {
    if entry.is_local_player {
        fill_rect(
            renderer,
            scale,
            media.white,
            Rect::new(
                spec.x + 2.0,
                row_y,
                spec.width - 4.0,
                i32_to_f32(SMALLCHAR_HEIGHT) + 2.0,
            ),
            [0.7, 0.7, 0.7, 0.7],
        );
        stats.pics += 1;
    }

    let row_text = if entry.ping == -1 {
        format!(" conn        {}", entry.name)
    } else {
        format!(
            "{:4} {:3} {:3} {}",
            entry.score, entry.ping, entry.time_min, entry.name
        )
    };
    let row_style = DrawStringStyle {
        color: [1.0, 1.0, 1.0, 1.0],
        color_mode: ColorMode::AllowColorEscapes,
        shadow: TextShadow::DropShadow,
        char_width: SMALLCHAR_WIDTH,
        char_height: SMALLCHAR_HEIGHT,
        max_chars: Some(35),
    };
    stats.chars += draw_string_ext(
        renderer,
        scale,
        media.charset,
        spec.x + 6.0,
        row_y,
        &row_text,
        &row_style,
    );

    if entry.is_ready {
        let ready_style = DrawStringStyle::small_color([1.0, 1.0, 0.2, 1.0]);
        stats.chars += draw_string_ext(
            renderer,
            scale,
            media.charset,
            spec.x + spec.width - 28.0,
            row_y,
            "RDY",
            &ready_style,
        );
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "virtual screen coordinates and millisecond timers convert i32 to f32 matching Q3 C"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small HUD string/item counts convert usize to f32 for virtual layout arithmetic"
)]
const fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "CG_GetColorForHealth truncates double-precision armor protection product to int"
)]
fn f64_to_i32_trunc(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}
