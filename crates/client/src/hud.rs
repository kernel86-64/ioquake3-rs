//! Authentic Quake III Arena HUD (`code/cgame/cg_draw.c`, `cg_drawtools.c`,
//! `cg_weapons.c`) rendered through [`ioq3_renderer::RefExport`].
//!
//! Layout coordinates match Quake III's 640x480 virtual space (`CG_AdjustFrom640`)
//! and scale uniformly so 3D status bar models (Sarge head, spinning yellow armor,
//! weapon ammo), digits, and crosshairs stay crisp and unstretched at any aspect
//! ratio while corner overlays anchor cleanly to the viewport edges.

use ioq3_game::bg_public::MAX_POWERUPS;
use ioq3_qcommon::q_math::{angles_to_axis, axis_clear};
use ioq3_renderer::{
    QHandle, RDF_NOWORLDMODEL, RF_NOSHADOW, RefDef, RefEntity, RefEntityType, RefExport,
};

use crate::console_font::{COLOR_TABLE, glyph_uv, parse_colored};

/// Number of status-bar digit shaders (`0..=9` plus `-`).
pub(crate) const NUMBER_SHADER_COUNT: usize = 11;
/// Index of `gfx/2d/numbers/minus_32b` in [`HudAssets::numbers`] (`STAT_MINUS`).
pub(crate) const STAT_MINUS: usize = 10;
/// Number of Quake III crosshair shaders (`crosshaira`..`crosshairj`).
pub(crate) const CROSSHAIR_COUNT: usize = 10;
/// Number of standard Quake III weapon slots (`gauntlet`..`bfg`).
pub(crate) const WEAPON_COUNT: usize = 9;
/// Virtual pickup icon slot for health pickups (`icons/iconh_red`).
pub(crate) const PICKUP_ICON_HEALTH: usize = WEAPON_COUNT;
/// Virtual pickup icon slot for armor pickups (`icons/iconr_yellow`).
pub(crate) const PICKUP_ICON_ARMOR: usize = WEAPON_COUNT + 1;
/// Base virtual pickup icon slot for timed powerups (`PICKUP_ICON_POWERUP_BASE + PW_*`).
pub(crate) const PICKUP_ICON_POWERUP_BASE: usize = WEAPON_COUNT + 2;
/// Number of indexed powerup icon slots (`0` unused, `1..=6` = Quad, Battle Suit, Haste, Invis, Regen, Flight).
pub(crate) const POWERUP_ICON_COUNT: usize = 7;
/// Number of 1-second icon blink intervals before a powerup expires (`POWERUP_BLINKS`).
const POWERUP_BLINKS: i32 = 5;
/// Duration of each powerup icon blink interval in milliseconds (`POWERUP_BLINK_TIME`).
const POWERUP_BLINK_TIME_MS: i32 = 1_000;
/// Total lifetime of the bottom-left pickup item in milliseconds (`cg_draw.c`).
pub(crate) const PICKUP_DISPLAY_MS: i32 = 3000;
/// Total lifetime of the weapon selection bar in milliseconds (`WEAPON_SELECT_TIME`).
pub(crate) const WEAPON_SELECT_TIME: i32 = 1500;
/// Tail fade-out duration in milliseconds (`FADE_TIME` in `cg_local.h`).
pub(crate) const FADE_TIME_MS: i32 = 200;
/// Total lifetime of the sighted player name above the crosshair (`CG_DrawCrosshairNames`).
pub(crate) const CROSSHAIR_NAME_DISPLAY_MS: i32 = 1_000;
/// Sentinel score indicating no opponent score present (`SCORE_NOT_PRESENT` in `q_shared.h`).
pub(crate) const SCORE_NOT_PRESENT: i32 = -9999;

/// Quake III virtual HUD width (`SCREEN_WIDTH`).
pub(crate) const VIRTUAL_WIDTH: f32 = 640.0;
/// Quake III virtual HUD height (`SCREEN_HEIGHT`).
pub(crate) const VIRTUAL_HEIGHT: f32 = 480.0;

// Authentic Quake III `cg_local.h` / `q_shared.h` character and icon sizes.
const CHAR_WIDTH: f32 = 32.0;
const CHAR_HEIGHT: f32 = 48.0;
pub(crate) const ICON_SIZE: f32 = 48.0;
const TEXT_ICON_SPACE: f32 = 4.0;
pub(crate) const BIGCHAR_WIDTH: f32 = 16.0;
pub(crate) const BIGCHAR_HEIGHT: f32 = 16.0;
const STATUS_BAR_Y: f32 = 432.0;
const PICKUP_Y: f32 = 373.0;
const WEAPON_SELECT_Y: f32 = 380.0;
const CROSSHAIR_BASE_SIZE: f32 = 24.0;
const ARMOR_PROTECTION: f32 = 0.66;

// Authentic Quake III `CG_DrawStatusBar` palette (`code/cgame/cg_draw.c`).
const COLOR_GOLD: [f32; 4] = [1.0, 0.69, 0.0, 1.0];
const COLOR_RED: [f32; 4] = [1.0, 0.2, 0.2, 1.0];
pub(crate) const COLOR_WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

// Authentic Quake III `CG_DrawScores` FFA box tints (`code/cgame/cg_draw.c`).
const COLOR_SCORE_BLUE: [f32; 4] = [0.0, 0.0, 1.0, 0.33];
const COLOR_SCORE_RED: [f32; 4] = [1.0, 0.0, 0.0, 0.33];
const COLOR_SCORE_GREY: [f32; 4] = [0.5, 0.5, 0.5, 0.33];

const NUMBER_SHADER_NAMES: [&str; NUMBER_SHADER_COUNT] = [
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

const CROSSHAIR_SHADER_NAMES: [&str; CROSSHAIR_COUNT] = [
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

const WEAPON_ICON_NAMES: [&str; WEAPON_COUNT] = [
    "icons/iconw_gauntlet",
    "icons/iconw_machinegun",
    "icons/iconw_shotgun",
    "icons/iconw_grenade",
    "icons/iconw_rocket",
    "icons/iconw_railgun",
    "icons/iconw_lightning",
    "icons/iconw_plasma",
    "icons/iconw_bfg",
];

const AMMO_ICON_NAMES: [&str; WEAPON_COUNT] = [
    "icons/iconw_gauntlet",
    "icons/icona_machinegun",
    "icons/icona_shotgun",
    "icons/icona_grenade",
    "icons/icona_rocket",
    "icons/icona_railgun",
    "icons/icona_lightning",
    "icons/icona_plasma",
    "icons/icona_bfg",
];

const POWERUP_ICON_NAMES: [Option<&str>; POWERUP_ICON_COUNT] = [
    None,                     // PW_NONE
    Some("icons/quad"),       // PW_QUAD (1)
    Some("icons/envirosuit"), // PW_BATTLESUIT (2)
    Some("icons/haste"),      // PW_HASTE (3)
    Some("icons/invis"),      // PW_INVIS (4)
    Some("icons/regen"),      // PW_REGEN (5)
    Some("icons/flight"),     // PW_FLIGHT (6)
];

const AMMO_MODEL_PATHS: [Option<&str>; WEAPON_COUNT] = [
    None, // Gauntlet has infinite ammo and no 3D ammo model in Q3A
    Some("models/powerups/ammo/machinegunam.md3"),
    Some("models/powerups/ammo/shotgunam.md3"),
    Some("models/powerups/ammo/grenadeam.md3"),
    Some("models/powerups/ammo/rocketam.md3"),
    Some("models/powerups/ammo/railgunam.md3"),
    Some("models/powerups/ammo/lightningam.md3"),
    Some("models/powerups/ammo/plasmaam.md3"),
    Some("models/powerups/ammo/bfgam.md3"),
];

const WEAPON_NAMES: [&str; WEAPON_COUNT] = [
    "Gauntlet",
    "Machinegun",
    "Shotgun",
    "Grenade Launcher",
    "Rocket Launcher",
    "Railgun",
    "Lightning Gun",
    "Plasma Gun",
    "BFG10K",
];

const LOW_AMMO_THRESHOLDS: [i32; WEAPON_COUNT] = [
    0,  // gauntlet (infinite)
    20, // machinegun
    5,  // shotgun
    5,  // grenade launcher
    5,  // rocket launcher
    5,  // railgun
    20, // lightning gun
    15, // plasma gun
    5,  // bfg10k
];

const HEAD_MODEL_PATH: &str = "models/players/sarge/head.md3";
const HEAD_SKIN_PATH: &str = "models/players/sarge/head_default.skin";
const HEAD_ICON_PATH: &str = "models/players/sarge/icon_default";
const ARMOR_MODEL_PATH: &str = "models/powerups/armor/armor_yel.md3";

/// Shader, model, and skin handles registered once during client startup for HUD drawing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct HudAssets {
    /// Big status bar digit shaders (`0..=9` and `-` at [`STAT_MINUS`]).
    pub(crate) numbers: [QHandle; NUMBER_SHADER_COUNT],
    /// Crosshair shaders `gfx/2d/crosshaira`..`j`.
    pub(crate) crosshairs: [QHandle; CROSSHAIR_COUNT],
    /// Fallback 2D Sarge portrait icon (`models/players/sarge/icon_default`).
    pub(crate) head_icon: QHandle,
    /// Pickup and fallback health icon (`icons/iconh_red`).
    pub(crate) health_icon: QHandle,
    /// Pickup and fallback armor icon (`icons/iconr_yellow`).
    pub(crate) armor_icon: QHandle,
    /// Per-weapon icons `icons/iconw_*` in standard Q3A slot order `0..9`.
    pub(crate) weapon_icons: [QHandle; WEAPON_COUNT],
    /// Per-weapon ammo icons `icons/icona_*` (gauntlet aliases `iconw_gauntlet`).
    pub(crate) ammo_icons: [QHandle; WEAPON_COUNT],
    /// Timed powerup icons indexed by `PW_*` (`1..=6`: quad, envirosuit, haste, invis, regen, flight).
    pub(crate) powerup_icons: [QHandle; POWERUP_ICON_COUNT],
    /// Out-of-ammo red cross overlay (`icons/noammo`).
    pub(crate) no_ammo_icon: QHandle,
    /// Selection highlight frame (`gfx/2d/select`).
    pub(crate) select: QHandle,
    /// Quake III bitmap font atlas (`gfx/2d/bigchars`).
    pub(crate) bigchars: QHandle,
    /// Solid white shader (`white`) used for score tints, vignette, and fallback crosshair.
    pub(crate) white: QHandle,
    /// 3D status bar player head model (`models/players/sarge/head.md3`).
    pub(crate) head_model: QHandle,
    /// 3D status bar player head skin (`models/players/sarge/head_default.skin`).
    pub(crate) head_skin: QHandle,
    /// 3D status bar spinning yellow armor model (`models/powerups/armor/armor_yel.md3`).
    pub(crate) armor_model: QHandle,
    /// 3D status bar ammo models (`models/powerups/ammo/*am.md3`; invalid for Gauntlet).
    pub(crate) ammo_models: [QHandle; WEAPON_COUNT],
}

impl HudAssets {
    /// Register all Quake III HUD shaders, 3D models, and skins through `renderer`.
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        let numbers =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(NUMBER_SHADER_NAMES[idx]));
        let crosshairs =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(CROSSHAIR_SHADER_NAMES[idx]));
        let weapon_icons =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(WEAPON_ICON_NAMES[idx]));
        let ammo_icons =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(AMMO_ICON_NAMES[idx]));
        let powerup_icons = std::array::from_fn(|idx| {
            POWERUP_ICON_NAMES[idx].map_or(QHandle::INVALID, |path| {
                renderer.register_shader_no_mip(path)
            })
        });
        let ammo_models = std::array::from_fn(|idx| {
            AMMO_MODEL_PATHS[idx].map_or(QHandle::INVALID, |path| renderer.register_model(path))
        });

        Self {
            numbers,
            crosshairs,
            head_icon: renderer.register_shader_no_mip(HEAD_ICON_PATH),
            health_icon: renderer.register_shader_no_mip("icons/iconh_red"),
            armor_icon: renderer.register_shader_no_mip("icons/iconr_yellow"),
            weapon_icons,
            ammo_icons,
            powerup_icons,
            no_ammo_icon: renderer.register_shader_no_mip("icons/noammo"),
            select: renderer.register_shader_no_mip("gfx/2d/select"),
            bigchars: renderer.register_shader_no_mip("gfx/2d/bigchars"),
            white: renderer.register_shader_no_mip("white"),
            head_model: renderer.register_model(HEAD_MODEL_PATH),
            head_skin: renderer.register_skin(HEAD_SKIN_PATH),
            armor_model: renderer.register_model(ARMOR_MODEL_PATH),
            ammo_models,
        }
    }
}

/// Icon rendering mode combining `cg_drawIcons` and `cg_draw3dIcons`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum HudIconMode {
    /// Render 3D MD3 HUD models (default `cg_drawIcons 1`, `cg_draw3dIcons 1`).
    #[default]
    Models3D,
    /// Render 2D shader icons (`cg_drawIcons 1`, `cg_draw3dIcons 0`).
    Icons2D,
    /// Do not render HUD icons (`cg_drawIcons 0`).
    Hidden,
}

/// Crosshair visibility and coloring mode (`cg_drawCrosshair`, `cg_crosshairHealth`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum CrosshairMode {
    /// Crosshair disabled (`cg_drawCrosshair 0`).
    Hidden,
    /// Fixed white crosshair (`cg_drawCrosshair != 0`, `cg_crosshairHealth 0`).
    Static,
    /// Health/armor colored crosshair (`cg_drawCrosshair != 0`, `cg_crosshairHealth 1`).
    #[default]
    HealthColored,
}

/// Whether the TAB scoreboard is currently open over the gameplay HUD (`CG_Draw2D`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum HudScoreboardState {
    /// Scoreboard is closed; draw weapon-select and center-print normally.
    #[default]
    Closed,
    /// Scoreboard is open or fading out; suppress weapon-select and center-print.
    Open,
}

/// Per-frame gameplay snapshot consumed by [`draw_hud`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HudSnapshot {
    /// Player health (`<= 0` dead, `1..=25` flashing red/gold, `26..=100` gold, `> 100` white).
    pub(crate) health: i32,
    /// Player armor (status bar section hidden when `<= 0`).
    pub(crate) armor: i32,
    /// Active weapon ammo (`-1` denotes infinite / melee gauntlet).
    pub(crate) ammo: i32,
    /// Currently selected weapon slot `0..9`.
    pub(crate) selected_weapon: usize,
    /// Bitmask of owned weapons (`1 << slot` for `slot in 0..9`).
    pub(crate) owned_weapons_mask: u16,
    /// Ammo counts for all 9 weapon slots (`-1` for infinite).
    pub(crate) weapon_ammo: [i32; WEAPON_COUNT],
    /// Timestamp (ms) when weapon selection was last triggered (`0` = hidden).
    pub(crate) weapon_select_time_ms: i32,
    /// Current player frag/score total.
    pub(crate) score: i32,
    /// Highest score in the match (`cgs.scores1`, or [`SCORE_NOT_PRESENT`]).
    pub(crate) score1: i32,
    /// Second-highest score in the match (`cgs.scores2`, or [`SCORE_NOT_PRESENT`]).
    pub(crate) score2: i32,
    /// Match frag limit (`cgs.fraglimit`; `0` hides fraglimit display).
    pub(crate) fraglimit: i32,
    /// Elapsed match time in milliseconds (rendered as `M:SS` when `draw_timer` is true).
    pub(crate) match_time_ms: i32,
    /// Smoothed frames per second (rendered as `Nfps` when `draw_fps` is true).
    pub(crate) fps: f32,
    /// Most recently picked-up item display name, if any.
    pub(crate) pickup_name: Option<String>,
    /// Optional icon slot for the pickup banner (`0..9` weapon, `9` health, `10` armor).
    pub(crate) pickup_icon_slot: Option<usize>,
    /// Timestamp (ms) when the pickup occurred (`0` = none; fades over [`PICKUP_DISPLAY_MS`]).
    pub(crate) pickup_time_ms: i32,
    /// Red screen-edge damage vignette intensity in `0.0..=1.0`.
    pub(crate) damage_flash_alpha: f32,
    /// Crosshair hit/fire confirmation flash intensity in `0.0..=1.0`.
    pub(crate) hit_confirm_alpha: f32,
    /// Optional multi-line center-screen announcement message.
    pub(crate) center_print: Option<String>,
    /// Selected crosshair index (`0..10`, wraps cleanly).
    pub(crate) crosshair_index: usize,
    /// Virtual crosshair size in 640x480 coordinates (`cg_crosshairSize`, default `24.0`).
    pub(crate) crosshair_size: f32,
    /// Crosshair visibility and health-color mode.
    pub(crate) crosshair_mode: CrosshairMode,
    /// Status bar icon rendering mode (`3D`, `2D`, or `Hidden`).
    pub(crate) icon_mode: HudIconMode,
    /// Whether to draw the bottom status bar (`cg_drawStatus != 0`).
    pub(crate) draw_status: bool,
    /// Whether to draw top-right FPS (`cg_drawFPS != 0`).
    pub(crate) draw_fps: bool,
    /// Whether to draw top-right match timer (`cg_drawTimer != 0`).
    pub(crate) draw_timer: bool,
    /// Whether the TAB scoreboard is currently visible (`CG_Draw2D` hides weapon select and center print).
    pub(crate) scoreboard_state: HudScoreboardState,
    /// Active powerup expiration timestamps in milliseconds indexed by `PW_*` (`ps.powerups`).
    pub(crate) powerups: [i32; MAX_POWERUPS],
    /// Live demo recording overlay label (`"RECORDING demo0000.dm_68: 12k"`), matching
    /// `SCR_DrawDemoRecording` (`code/client/cl_scrn.c`).
    pub(crate) recording_status: Option<String>,
    /// Normalized `VoIP` microphone power (`0.0..=1.0`) for `SCR_DrawVoipMeter`
    /// (`code/client/cl_scrn.c`); `None` hides the meter.
    pub(crate) voip_meter: Option<f32>,
    /// Sighted player/bot display name and pre-scaled alpha in `0.0..=0.5` (`fade * 0.5`)
    /// for `CG_DrawCrosshairNames` (`code/cgame/cg_draw.c:2039-2074`).
    pub(crate) crosshair_target: Option<(String, f32)>,
}

impl Default for HudSnapshot {
    fn default() -> Self {
        Self {
            health: 100,
            armor: 0,
            ammo: 100,
            selected_weapon: 1,
            owned_weapons_mask: 0b0000_0000_0000_0011,
            weapon_ammo: [-1, 100, 0, 0, 0, 0, 0, 0, 0],
            weapon_select_time_ms: 0,
            score: 0,
            score1: 0,
            score2: SCORE_NOT_PRESENT,
            fraglimit: 20,
            match_time_ms: 0,
            fps: 60.0,
            pickup_name: None,
            pickup_icon_slot: None,
            pickup_time_ms: 0,
            damage_flash_alpha: 0.0,
            hit_confirm_alpha: 0.0,
            center_print: None,
            crosshair_index: 4,
            crosshair_size: CROSSHAIR_BASE_SIZE,
            crosshair_mode: CrosshairMode::HealthColored,
            icon_mode: HudIconMode::Models3D,
            draw_status: true,
            draw_fps: false,
            draw_timer: false,
            scoreboard_state: HudScoreboardState::Closed,
            powerups: [0; MAX_POWERUPS],
            recording_status: None,
            voip_meter: None,
            crosshair_target: None,
        }
    }
}

/// Aspect-preserving `CG_AdjustFrom640` coordinate mapper from virtual 640x480 space
/// to physical viewport pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HudLayout {
    pub(crate) screen_w: f32,
    pub(crate) screen_h: f32,
    pub(crate) scale: f32,
    center_origin_x: f32,
    center_top_y: f32,
    bottom_y0: f32,
}

impl HudLayout {
    pub(crate) fn from_viewport(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let screen_w = i32_to_f32(width);
        let screen_h = i32_to_f32(height);
        let scale = (screen_h / VIRTUAL_HEIGHT).min(screen_w / VIRTUAL_WIDTH);
        let center_origin_x = (screen_w - VIRTUAL_WIDTH * scale) * 0.5;
        let center_top_y = (screen_h - VIRTUAL_HEIGHT * scale) * 0.5;
        let bottom_y0 = screen_h - VIRTUAL_HEIGHT * scale;
        Some(Self {
            screen_w,
            screen_h,
            scale,
            center_origin_x,
            center_top_y,
            bottom_y0,
        })
    }

    /// Map a 640x480 rect centered horizontally and anchored to the bottom of the screen.
    fn rect_center_bottom(&self, vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            self.center_origin_x + vx * self.scale,
            self.bottom_y0 + vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }

    /// Map a 640x480 rect centered both horizontally and vertically in the 4:3 safe box.
    pub(crate) fn rect_center(&self, vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            self.center_origin_x + vx * self.scale,
            self.center_top_y + vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }

    /// Map a 640x480 rect anchored to the top-right viewport corner (exact 640x480 at 4:3).
    fn rect_top_right_640(&self, vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            self.screen_w - (VIRTUAL_WIDTH - vx) * self.scale,
            vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }

    /// Map a 640x480 rect anchored to the bottom-right viewport corner (exact 640x480 at 4:3).
    fn rect_bottom_right_640(&self, vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            self.screen_w - (VIRTUAL_WIDTH - vx) * self.scale,
            self.bottom_y0 + vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }

    /// Map a 640x480 rect anchored to the bottom-left viewport corner (exact 640x480 at 4:3).
    fn rect_bottom_left_640(&self, vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            vx * self.scale,
            self.bottom_y0 + vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }
}

/// Convert a virtual 640x480 rectangle into physical viewport coordinates (`CG_AdjustFrom640`)
/// using uniform aspect-preserving scaling centered in the 4:3 safe box.
#[cfg(test)]
pub(crate) fn adjust_from_640(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    screen_w: i32,
    screen_h: i32,
) -> Option<[f32; 4]> {
    let layout = HudLayout::from_viewport(screen_w, screen_h)?;
    Some(layout.rect_center(x, y, w, h))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TextColorMode {
    ParseCodes,
    Fixed,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TextStyle {
    pub(crate) char_w: f32,
    pub(crate) char_h: f32,
    pub(crate) color: [f32; 4],
    pub(crate) color_mode: TextColorMode,
}

/// Draw the authentic Quake III Arena HUD (3D status bar models + 2D overlays) for the current frame.
pub(crate) fn draw_hud<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    snap: &HudSnapshot,
    width: i32,
    height: i32,
    now_ms: i32,
) {
    let Some(layout) = HudLayout::from_viewport(width, height) else {
        return;
    };

    // Subtle red edge damage feedback behind HUD elements.
    draw_damage_vignette(renderer, assets, &layout, snap.damage_flash_alpha);

    // `CG_DrawStatusBar` renders 3D icons (ammo, Sarge head, armor) first to minimize
    // 2D/3D mode switches, followed by 2D status numbers.
    draw_status_bar(renderer, assets, &layout, snap, now_ms);

    // Remaining authentic 2D HUD overlays (`CG_Draw2D`).
    // Do not draw weapon-select or center-print over the scoreboard when it is open.
    draw_crosshair(renderer, assets, &layout, snap);
    if snap.scoreboard_state == HudScoreboardState::Closed
        && snap.crosshair_mode != CrosshairMode::Hidden
    {
        draw_crosshair_name(renderer, assets, &layout, snap);
    }
    if snap.scoreboard_state == HudScoreboardState::Closed {
        draw_weapon_select(renderer, assets, &layout, snap, now_ms);
    }
    draw_upper_right(renderer, assets, &layout, snap);
    let scores_top_y = draw_scores(renderer, assets, &layout, snap);
    draw_powerups(renderer, assets, &layout, snap, scores_top_y, now_ms);
    draw_pickup_item(renderer, assets, &layout, snap, now_ms);
    if snap.scoreboard_state == HudScoreboardState::Closed {
        draw_center_print(renderer, assets, &layout, snap);
    }
    draw_demo_recording_banner(renderer, assets, &layout, snap);
    draw_voip_meter(renderer, assets, &layout, snap);

    renderer.set_color(None);
}

pub(crate) fn draw_rect<R: RefExport>(
    renderer: &mut R,
    shader: QHandle,
    rect: [f32; 4],
    color: [f32; 4],
) {
    if !shader.is_valid() || rect[2] <= 0.0 || rect[3] <= 0.0 || color[3] <= 0.0 {
        return;
    }
    renderer.set_color(Some(color));
    renderer.draw_stretch_pic(
        rect[0], rect[1], rect[2], rect[3], 0.0, 0.0, 1.0, 1.0, shader,
    );
}

fn draw_border_outline<R: RefExport>(
    renderer: &mut R,
    white: QHandle,
    rect: [f32; 4],
    thickness: f32,
    color: [f32; 4],
) {
    let [left, top, width, height] = rect;
    let border = thickness.max(1.0).min(width * 0.5).min(height * 0.5);
    let inner_h = (height - 2.0 * border).max(0.0);
    draw_rect(renderer, white, [left, top, width, border], color);
    draw_rect(
        renderer,
        white,
        [left, top + height - border, width, border],
        color,
    );
    draw_rect(
        renderer,
        white,
        [left, top + border, border, inner_h],
        color,
    );
    draw_rect(
        renderer,
        white,
        [left + width - border, top + border, border, inner_h],
        color,
    );
}

/// Port of `CG_Draw3DModel` (`code/cgame/cg_draw.c`): render an MD3 model into a
/// sub-viewport with `RDF_NOWORLDMODEL` and 30-degree FOV.
pub(crate) fn draw_3d_model<R: RefExport>(
    renderer: &mut R,
    rect_px: [f32; 4],
    model: QHandle,
    skin: QHandle,
    origin: [f32; 3],
    angles: [f32; 3],
    now_ms: i32,
) {
    if !model.is_valid() || rect_px[2] < 1.0 || rect_px[3] < 1.0 {
        return;
    }

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        h_model: model,
        custom_skin: skin,
        origin,
        axis: angles_to_axis(&angles),
        renderfx: RF_NOSHADOW,
        ..RefEntity::default()
    };

    let refdef = RefDef {
        x: f32_to_i32_round(rect_px[0]),
        y: f32_to_i32_round(rect_px[1]),
        width: f32_to_i32_round(rect_px[2]).max(1),
        height: f32_to_i32_round(rect_px[3]).max(1),
        fov_x: 30.0,
        fov_y: 30.0,
        vieworg: [0.0, 0.0, 0.0],
        viewaxis: axis_clear(),
        time: now_ms,
        rdflags: RDF_NOWORLDMODEL,
        ..RefDef::default()
    };

    renderer.clear_scene();
    renderer.add_ref_entity_to_scene(&ent);
    renderer.render_scene(&refdef);
}

/// Compute `CG_DrawHead` origin from model bounds (`code/cgame/cg_draw.c`).
pub(crate) fn head_origin_from_bounds(bounds: Option<([f32; 3], [f32; 3])>) -> [f32; 3] {
    let Some((mins, maxs)) = bounds else {
        return [45.0, 0.0, 0.0];
    };
    let z = -f32::midpoint(mins[2], maxs[2]);
    let y = f32::midpoint(mins[1], maxs[1]);
    let len = 0.7 * (maxs[2] - mins[2]);
    let x = if len > 0.1 { len / 0.268 } else { 45.0 };
    [x, y, z]
}

fn draw_damage_vignette<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    raw_alpha: f32,
) {
    if !raw_alpha.is_finite() || !assets.white.is_valid() {
        return;
    }
    let alpha = raw_alpha.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return;
    }

    let min_dim = layout.screen_w.min(layout.screen_h);
    let full = [0.0, 0.0, layout.screen_w, layout.screen_h];
    draw_rect(
        renderer,
        assets.white,
        full,
        [0.75, 0.02, 0.02, 0.08 * alpha],
    );
    draw_border_outline(
        renderer,
        assets.white,
        full,
        min_dim * 0.085,
        [0.80, 0.04, 0.04, 0.10 * alpha],
    );
    draw_border_outline(
        renderer,
        assets.white,
        full,
        min_dim * 0.055,
        [0.85, 0.04, 0.04, 0.22 * alpha],
    );
    draw_border_outline(
        renderer,
        assets.white,
        full,
        min_dim * 0.030,
        [0.90, 0.04, 0.04, 0.40 * alpha],
    );
}

#[derive(Clone, Copy, Debug)]
struct HeadPlacement {
    x: f32,
    y: f32,
    size: f32,
    damage_kick: f32,
}

#[derive(Clone, Copy, Debug)]
struct StatusBar3dDrawn {
    ammo: bool,
    head: bool,
    armor: bool,
}

fn compute_head_placement(damage_flash_alpha: f32) -> HeadPlacement {
    let damage_kick = if damage_flash_alpha.is_finite() {
        damage_flash_alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let base_size = ICON_SIZE * 1.25; // 60.0
    let size = if damage_kick > 0.01 {
        base_size * (1.0 + 0.35 * damage_kick)
    } else {
        base_size
    };
    let stretch = size - base_size;
    let x = 185.0 + CHAR_WIDTH * 3.0 + TEXT_ICON_SPACE - stretch * 0.5;
    let y = VIRTUAL_HEIGHT - size;
    HeadPlacement {
        x,
        y,
        size,
        damage_kick,
    }
}

fn draw_status_bar_3d_models<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    head: HeadPlacement,
    now_ms: i32,
) -> StatusBar3dDrawn {
    if snap.icon_mode != HudIconMode::Models3D {
        return StatusBar3dDrawn {
            ammo: false,
            head: false,
            armor: false,
        };
    }

    let slot = snap.selected_weapon.min(WEAPON_COUNT - 1);
    let show_ammo = slot > 0 && snap.ammo > -1;
    let ammo_icon_x = CHAR_WIDTH * 3.0 + TEXT_ICON_SPACE; // 100.0
    let armor_icon_x = 370.0 + CHAR_WIDTH * 3.0 + TEXT_ICON_SPACE; // 470.0

    let mut ammo = false;
    if show_ammo && assets.ammo_models[slot].is_valid() {
        let yaw = f64_to_f32(90.0 + 20.0 * (f64::from(now_ms) * 0.001).sin());
        draw_3d_model(
            renderer,
            layout.rect_center_bottom(ammo_icon_x, STATUS_BAR_Y, ICON_SIZE, ICON_SIZE),
            assets.ammo_models[slot],
            QHandle::INVALID,
            [70.0, 0.0, 0.0],
            [0.0, yaw, 0.0],
            now_ms,
        );
        ammo = true;
    }

    let mut drew_head = false;
    if assets.head_model.is_valid() {
        let origin = head_origin_from_bounds(renderer.model_bounds(assets.head_model));
        let t = f64::from(now_ms) * 0.001;
        let yaw = f64_to_f32(180.0 + 20.0 * (t * 0.6).sin()) + head.damage_kick * 35.0;
        let pitch = f64_to_f32(5.0 * (t * 0.43).cos());
        draw_3d_model(
            renderer,
            layout.rect_center_bottom(head.x, head.y, head.size, head.size),
            assets.head_model,
            assets.head_skin,
            origin,
            [pitch, yaw, 0.0],
            now_ms,
        );
        drew_head = true;
    }

    let mut armor = false;
    if snap.armor > 0 && assets.armor_model.is_valid() {
        let yaw = i32_to_f32(now_ms & 2047) * 360.0 / 2048.0;
        draw_3d_model(
            renderer,
            layout.rect_center_bottom(armor_icon_x, STATUS_BAR_Y, ICON_SIZE, ICON_SIZE),
            assets.armor_model,
            QHandle::INVALID,
            [90.0, 0.0, -10.0],
            [0.0, yaw, 0.0],
            now_ms,
        );
        armor = true;
    }

    StatusBar3dDrawn {
        ammo,
        head: drew_head,
        armor,
    }
}

/// Port of `CG_DrawStatusBar` + `CG_DrawStatusBarHead` (`code/cgame/cg_draw.c`).
///
/// Authentic Q3A FFA layout with NO dark background bar:
/// - Left (`x = 0`, `y = 432`): Ammo count + rotating 3D ammo model at `x = 100` (omitted for Gauntlet).
/// - Center (`x = 185`, `y = 432`): Health count + 3D Sarge head at `x = 285`, `y = 480 - size`.
/// - Right (`x = 370`, `y = 432`): Armor count + spinning 3D yellow armor at `x = 470` (ONLY when `armor > 0`).
fn draw_status_bar<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    now_ms: i32,
) {
    if !snap.draw_status {
        return;
    }

    let slot = snap.selected_weapon.min(WEAPON_COUNT - 1);
    let show_ammo = slot > 0 && snap.ammo > -1;
    let ammo_icon_x = CHAR_WIDTH * 3.0 + TEXT_ICON_SPACE;
    let armor_icon_x = 370.0 + CHAR_WIDTH * 3.0 + TEXT_ICON_SPACE;
    let head = compute_head_placement(snap.damage_flash_alpha);
    let draw_2d_fallback = snap.icon_mode != HudIconMode::Hidden;

    // 1. Draw all 3D status bar models first (`cg_draw.c`: minimizes 2D/3D switches).
    let drawn_3d = draw_status_bar_3d_models(renderer, assets, layout, snap, head, now_ms);

    // 2. Ammo digits at (0, 432) + fallback 2D ammo icon (omitted for Gauntlet).
    if show_ammo {
        let color = ammo_color(snap.ammo, slot, now_ms);
        draw_number_field(
            renderer,
            assets,
            layout,
            0.0,
            STATUS_BAR_Y,
            3,
            snap.ammo,
            color,
        );
        if !drawn_3d.ammo && draw_2d_fallback {
            let icon = if assets.ammo_icons[slot].is_valid() {
                assets.ammo_icons[slot]
            } else {
                assets.weapon_icons[slot]
            };
            draw_rect(
                renderer,
                icon,
                layout.rect_center_bottom(ammo_icon_x, STATUS_BAR_Y, ICON_SIZE, ICON_SIZE),
                COLOR_WHITE,
            );
        }
    }

    // 3. Health digits at (185, 432) + fallback 2D head/health icon if 3D head unavailable.
    let h_color = health_color(snap.health, now_ms);
    draw_number_field(
        renderer,
        assets,
        layout,
        185.0,
        STATUS_BAR_Y,
        3,
        snap.health,
        h_color,
    );
    if !drawn_3d.head && draw_2d_fallback {
        let fallback_icon = if assets.head_icon.is_valid() {
            assets.head_icon
        } else {
            assets.health_icon
        };
        draw_rect(
            renderer,
            fallback_icon,
            layout.rect_center_bottom(head.x, head.y, head.size, head.size),
            COLOR_WHITE,
        );
    }

    // 4. Armor digits at (370, 432) + fallback 2D armor icon ONLY when armor > 0.
    if snap.armor > 0 {
        draw_number_field(
            renderer,
            assets,
            layout,
            370.0,
            STATUS_BAR_Y,
            3,
            snap.armor,
            COLOR_GOLD,
        );
        if !drawn_3d.armor && draw_2d_fallback {
            draw_rect(
                renderer,
                assets.armor_icon,
                layout.rect_center_bottom(armor_icon_x, STATUS_BAR_Y, ICON_SIZE, ICON_SIZE),
                COLOR_WHITE,
            );
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NumberAnchor {
    CenterBottom,
    BottomRight,
}

/// Port of `CG_DrawField` (`code/cgame/cg_draw.c`): right-aligned big status-bar digits.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors CG_DrawField placement, digit width, value, color, layout, assets, and renderer"
)]
fn draw_number_field<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    vx: f32,
    vy: f32,
    width: usize,
    value: i32,
    color: [f32; 4],
) {
    draw_number_field_anchored(
        renderer,
        assets,
        layout,
        NumberAnchor::CenterBottom,
        vx,
        vy,
        width,
        value,
        color,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors CG_DrawField placement with anchor selection for center-bottom status bar vs bottom-right powerup timers"
)]
fn draw_number_field_anchored<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    anchor: NumberAnchor,
    vx: f32,
    vy: f32,
    width: usize,
    value: i32,
    color: [f32; 4],
) {
    let field_width = width.clamp(1, 5);
    let clamped = clamp_field_value(field_width, value);
    let text = format!("{clamped}");
    let bytes = text.as_bytes();
    let count = bytes.len().min(field_width);
    let pad = field_width.saturating_sub(count);
    let mut cursor_vx = vx + 2.0 + CHAR_WIDTH * usize_to_f32(pad);

    renderer.set_color(Some(color));
    for &byte in &bytes[..count] {
        let frame = if byte == b'-' {
            STAT_MINUS
        } else {
            usize::from(byte.saturating_sub(b'0')).min(9)
        };
        let rect = match anchor {
            NumberAnchor::CenterBottom => {
                layout.rect_center_bottom(cursor_vx, vy, CHAR_WIDTH, CHAR_HEIGHT)
            }
            NumberAnchor::BottomRight => {
                layout.rect_bottom_right_640(cursor_vx, vy, CHAR_WIDTH, CHAR_HEIGHT)
            }
        };
        let shader = assets.numbers[frame];
        if shader.is_valid() {
            renderer.draw_stretch_pic(
                rect[0], rect[1], rect[2], rect[3], 0.0, 0.0, 1.0, 1.0, shader,
            );
        } else if assets.bigchars.is_valid() {
            let (u0, v0, u1, v1) = glyph_uv(byte);
            renderer.draw_stretch_pic(
                rect[0],
                rect[1],
                rect[2],
                rect[3],
                u0,
                v0,
                u1,
                v1,
                assets.bigchars,
            );
        }
        cursor_vx += CHAR_WIDTH;
    }
}

fn clamp_field_value(width: usize, value: i32) -> i32 {
    match width {
        1 => value.clamp(0, 9),
        2 => value.clamp(-9, 99),
        3 => value.clamp(-99, 999),
        4 => value.clamp(-999, 9999),
        _ => value.clamp(-9999, 99999),
    }
}

/// Port of `CG_DrawStatusBar` health digit coloring (`code/cgame/cg_draw.c`):
/// white `> 100`, gold `26..=100`, flashing gold/red `1..=25`, steady red `<= 0`.
pub(crate) fn health_color(health: i32, now_ms: i32) -> [f32; 4] {
    if health > 100 {
        COLOR_WHITE
    } else if health > 25 {
        COLOR_GOLD
    } else if health > 0 {
        if ((now_ms >> 8) & 1) != 0 {
            COLOR_RED
        } else {
            COLOR_GOLD
        }
    } else {
        COLOR_RED
    }
}

/// Exact port of `CG_GetColorForHealth` / `CG_ColorForHealth` (`code/cgame/cg_drawtools.c`).
///
/// Accounts for effective armor protection (`ARMOR_PROTECTION = 0.66`) to compute
/// the health-to-color gradient from black (`<= 0`) through red, yellow, and white (`>= 100`).
pub(crate) fn color_for_health(health: i32, armor: i32) -> [f32; 4] {
    if health <= 0 {
        return [0.0, 0.0, 0.0, 1.0];
    }

    let max_armor =
        f32_to_i32_trunc(i32_to_f32(health) * ARMOR_PROTECTION / (1.0 - ARMOR_PROTECTION));
    let count = armor.clamp(0, max_armor.max(0));
    let total = health.saturating_add(count);

    let b = if total >= 100 {
        1.0
    } else if total < 66 {
        0.0
    } else {
        i32_to_f32(total - 66) / 33.0
    };

    let g = if total > 60 {
        1.0
    } else if total < 30 {
        0.0
    } else {
        i32_to_f32(total - 30) / 30.0
    };

    [1.0, g, b, 1.0]
}

/// Ammo digit color: steady red at `0`, flashing gold/red when low, gold when healthy.
pub(crate) fn ammo_color(ammo: i32, weapon_slot: usize, now_ms: i32) -> [f32; 4] {
    let slot = weapon_slot.min(WEAPON_COUNT - 1);
    let threshold = LOW_AMMO_THRESHOLDS[slot];
    if ammo <= 0 {
        COLOR_RED
    } else if ammo <= threshold {
        if ((now_ms >> 8) & 1) != 0 {
            COLOR_RED
        } else {
            COLOR_GOLD
        }
    } else {
        COLOR_GOLD
    }
}

/// Port of `CG_FadeColor` (`code/cgame/cg_drawtools.c`): returns fade alpha in `(0.0, 1.0]`
/// while `0 <= now_ms - start_ms < total_ms`, fading linearly over the last [`FADE_TIME_MS`].
pub(crate) fn fade_color(start_ms: i32, total_ms: i32, now_ms: i32) -> Option<f32> {
    if start_ms == 0 || total_ms <= 0 {
        return None;
    }
    let elapsed = now_ms.checked_sub(start_ms)?;
    if !(0..total_ms).contains(&elapsed) {
        return None;
    }
    let remaining = total_ms - elapsed;
    let alpha = if remaining < FADE_TIME_MS {
        (i32_to_f32(remaining) / i32_to_f32(FADE_TIME_MS)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Some(alpha)
}

/// Port of `CG_DrawCrosshairNames` fade curve (`code/cgame/cg_draw.c:2053-2070`):
/// returns `Some(fade * 0.5)` (`0.5` for `0..=800` ms, linear fade over `800..1000` ms)
/// while `0 <= now_ms - last_seen_ms < 1000` and `last_seen_ms > 0`.
pub(crate) fn compute_crosshair_name_alpha(last_seen_ms: i32, now_ms: i32) -> Option<f32> {
    if last_seen_ms <= 0 {
        return None;
    }
    fade_color(last_seen_ms, CROSSHAIR_NAME_DISPLAY_MS, now_ms).map(|fade| fade * 0.5)
}

/// Port of `CG_DrawCrosshair` (`code/cgame/cg_draw.c`): centered at `(320, 240)` with
/// `cg_crosshairSize` (default `24`) and optional `CG_ColorForHealth` coloring.
fn draw_crosshair<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    if snap.crosshair_mode == CrosshairMode::Hidden || snap.health <= 0 {
        return;
    }

    let base_size = if snap.crosshair_size.is_finite() && snap.crosshair_size > 0.0 {
        snap.crosshair_size.clamp(4.0, 128.0)
    } else {
        CROSSHAIR_BASE_SIZE
    };
    let hit = if snap.hit_confirm_alpha.is_finite() {
        snap.hit_confirm_alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let base_color = if snap.crosshair_mode == CrosshairMode::HealthColored {
        color_for_health(snap.health, snap.armor)
    } else {
        COLOR_WHITE
    };
    let color = if hit > 0.001 {
        [
            1.0,
            base_color[1] * (1.0 - 0.80 * hit),
            base_color[2] * (1.0 - 0.85 * hit),
            1.0,
        ]
    } else {
        base_color
    };

    let size_px = base_size * (1.0 + 0.25 * hit) * layout.scale;
    let cx = layout.screen_w * 0.5;
    let cy = layout.screen_h * 0.5;

    let shader = assets.crosshairs[snap.crosshair_index % CROSSHAIR_COUNT];
    if shader.is_valid() {
        draw_rect(
            renderer,
            shader,
            [cx - size_px * 0.5, cy - size_px * 0.5, size_px, size_px],
            color,
        );
        return;
    }

    // Fallback: crisp procedural 4-arm crosshair when shader handle is invalid.
    if !assets.white.is_valid() {
        return;
    }
    let arm_len = (size_px * 0.34).max(4.0);
    let thickness = (2.0 * layout.scale).max(1.0);
    let gap = (size_px * 0.12).max(2.0);
    let shadow = [0.0, 0.0, 0.0, color[3] * 0.65];
    let pad = (1.0 * layout.scale).max(1.0);

    let arms = [
        [cx - gap - arm_len, cy - thickness * 0.5, arm_len, thickness],
        [cx + gap, cy - thickness * 0.5, arm_len, thickness],
        [cx - thickness * 0.5, cy - gap - arm_len, thickness, arm_len],
        [cx - thickness * 0.5, cy + gap, thickness, arm_len],
    ];
    for arm in arms {
        draw_rect(
            renderer,
            assets.white,
            [
                arm[0] - pad,
                arm[1] - pad,
                arm[2] + 2.0 * pad,
                arm[3] + 2.0 * pad,
            ],
            shadow,
        );
    }
    for arm in arms {
        draw_rect(renderer, assets.white, arm, color);
    }
}

/// Port of `CG_DrawCrosshairNames` (`code/cgame/cg_draw.c:2039-2074`): draws the sighted
/// target's colored name centered at `(320 - w / 2, 170)` using `BIGCHAR_WIDTH` (`16x16`)
/// with pre-scaled `alpha` (`color[3] * 0.5f`).
fn draw_crosshair_name<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    const CROSSHAIR_NAME_Y: f32 = 170.0;

    let Some((ref name, raw_alpha)) = snap.crosshair_target else {
        return;
    };
    if !raw_alpha.is_finite() || raw_alpha <= 0.001 {
        return;
    }
    let alpha = raw_alpha.clamp(0.0, 1.0);
    let visible_len = visible_char_count(name);
    if visible_len == 0 {
        return;
    }

    let vx = (VIRTUAL_WIDTH - usize_to_f32(visible_len) * BIGCHAR_WIDTH) * 0.5;
    let rect = layout.rect_center(vx, CROSSHAIR_NAME_Y, BIGCHAR_WIDTH, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        name,
        rect[0],
        rect[1],
        TextStyle {
            char_w: rect[2],
            char_h: rect[3],
            color: [1.0, 1.0, 1.0, alpha],
            color_mode: TextColorMode::ParseCodes,
        },
    );
}

/// Port of `CG_DrawWeaponSelect` (`code/cgame/cg_weapons.c`).
///
/// Only visible for [`WEAPON_SELECT_TIME`] (1500 ms) after switching weapons, showing
/// only owned weapon icons spaced 40 virtual units apart at `y = 380` with the selected
/// weapon's name centered at `y = 358` above it and no dark background bar.
fn draw_weapon_select<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    now_ms: i32,
) {
    if snap.health <= 0 {
        return;
    }
    let Some(alpha) = fade_color(snap.weapon_select_time_ms, WEAPON_SELECT_TIME, now_ms) else {
        return;
    };

    let mut owned_count = 0_usize;
    for slot in 0..WEAPON_COUNT {
        if (snap.owned_weapons_mask & (1_u16 << slot)) != 0 {
            owned_count += 1;
        }
    }
    if owned_count == 0 {
        return;
    }

    let tint = [1.0, 1.0, 1.0, alpha];
    let mut vx = 320.0 - usize_to_f32(owned_count) * 20.0;
    let vy = WEAPON_SELECT_Y;

    for slot in 0..WEAPON_COUNT {
        if (snap.owned_weapons_mask & (1_u16 << slot)) == 0 {
            continue;
        }

        // Weapon icon (32x32).
        draw_rect(
            renderer,
            assets.weapon_icons[slot],
            layout.rect_center_bottom(vx, vy, 32.0, 32.0),
            tint,
        );

        // Selection frame (40x40 at x-4, y-4).
        if slot == snap.selected_weapon {
            let frame_rect = layout.rect_center_bottom(vx - 4.0, vy - 4.0, 40.0, 40.0);
            if assets.select.is_valid() {
                draw_rect(renderer, assets.select, frame_rect, tint);
            } else {
                draw_border_outline(
                    renderer,
                    assets.white,
                    frame_rect,
                    1.5 * layout.scale,
                    [1.0, 0.69, 0.0, alpha],
                );
            }
        }

        // No-ammo cross on empty finite weapons (Gauntlet uses -1 so is never empty).
        if snap.weapon_ammo[slot] == 0 && assets.no_ammo_icon.is_valid() {
            draw_rect(
                renderer,
                assets.no_ammo_icon,
                layout.rect_center_bottom(vx, vy, 32.0, 32.0),
                tint,
            );
        }

        vx += 40.0;
    }

    // Selected weapon name centered above the icons (`y - 22`).
    let selected = snap.selected_weapon.min(WEAPON_COUNT - 1);
    let name = WEAPON_NAMES[selected];
    let name_w = usize_to_f32(name.len()) * BIGCHAR_WIDTH;
    let name_vx = (VIRTUAL_WIDTH - name_w) * 0.5;
    let name_rect = layout.rect_center_bottom(name_vx, vy - 22.0, BIGCHAR_WIDTH, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        name,
        name_rect[0],
        name_rect[1],
        TextStyle {
            char_w: name_rect[2],
            char_h: name_rect[3],
            color: tint,
            color_mode: TextColorMode::Fixed,
        },
    );
}

/// Port of `CG_DrawScores` in `CG_DrawLowerRight` (`code/cgame/cg_draw.c`, FFA mode).
///
/// Draws fraglimit, 1st place score, and 2nd place score right-to-left at the bottom-right
/// corner (`y = 480 - ICON_SIZE - (BIGCHAR_HEIGHT + 8) = 408`, box `y = 404..428`).
fn draw_scores<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) -> f32 {
    let y = VIRTUAL_HEIGHT - ICON_SIZE - (BIGCHAR_HEIGHT + 8.0); // 408.0
    let box_y = y - 4.0; // 404.0
    let box_h = BIGCHAR_HEIGHT + 8.0; // 24.0

    let score = snap.score;
    let s1 = snap.score1;
    let mut s2 = snap.score2;
    if s1 != score {
        s2 = score;
    }

    let mut vx = VIRTUAL_WIDTH;

    // Rightmost box: 2nd place (or player's score in red if trailing).
    if s2 != SCORE_NOT_PRESENT {
        let text = format!("{s2:2}");
        let w = usize_to_f32(text.len()) * BIGCHAR_WIDTH + 8.0;
        vx -= w;
        let rect = layout.rect_bottom_right_640(vx, box_y, w, box_h);
        if score == s2 && score != s1 {
            draw_rect(renderer, assets.white, rect, COLOR_SCORE_RED);
            draw_rect(renderer, assets.select, rect, COLOR_WHITE);
        } else {
            draw_rect(renderer, assets.white, rect, COLOR_SCORE_GREY);
        }
        draw_score_label(renderer, assets, layout, rect, &text);
    }

    // Middle box: 1st place (blue + select border when player is 1st/tied).
    if s1 != SCORE_NOT_PRESENT {
        let text = format!("{s1:2}");
        let w = usize_to_f32(text.len()) * BIGCHAR_WIDTH + 8.0;
        vx -= w;
        let rect = layout.rect_bottom_right_640(vx, box_y, w, box_h);
        if score == s1 {
            draw_rect(renderer, assets.white, rect, COLOR_SCORE_BLUE);
            draw_rect(renderer, assets.select, rect, COLOR_WHITE);
        } else {
            draw_rect(renderer, assets.white, rect, COLOR_SCORE_GREY);
        }
        draw_score_label(renderer, assets, layout, rect, &text);
    }

    // Leftmost text: fraglimit (no background box).
    if snap.fraglimit > 0 {
        let text = format!("{:2}", snap.fraglimit);
        let w = usize_to_f32(text.len()) * BIGCHAR_WIDTH + 8.0;
        vx -= w;
        let rect = layout.rect_bottom_right_640(vx, box_y, w, box_h);
        draw_score_label(renderer, assets, layout, rect, &text);
    }

    y - 8.0
}

/// Port of `CG_DrawPowerups` (`code/cgame/cg_draw.c`): draws active timed powerup icons
/// (`icons/quad`, `icons/envirosuit`, `icons/haste`, `icons/invis`, `icons/regen`, `icons/flight`)
/// and their remaining seconds countdown stacked upward on the right side above the scores box.
fn draw_powerups<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    mut y: f32,
    now_ms: i32,
) {
    if snap.health <= 0 {
        return;
    }

    let mut active: [(usize, i32); POWERUP_ICON_COUNT] = [(0, 0); POWERUP_ICON_COUNT];
    let mut count = 0_usize;
    for slot in 1..POWERUP_ICON_COUNT {
        let until = snap.powerups[slot];
        if until <= 0 || until == i32::MAX {
            continue;
        }
        let remaining_ms = until.saturating_sub(now_ms);
        if remaining_ms <= 0 || !assets.powerup_icons[slot].is_valid() {
            continue;
        }
        active[count] = (slot, remaining_ms);
        count += 1;
    }

    if count == 0 {
        return;
    }

    // Sort ascending by remaining time (shortest timer sits closest to the scores box).
    let active_slice = &mut active[..count];
    active_slice.sort_by_key(|&(_, rem)| rem);

    let digit_vx = VIRTUAL_WIDTH - ICON_SIZE - CHAR_WIDTH * 2.0; // 528.0
    let blink_window_ms = POWERUP_BLINKS * POWERUP_BLINK_TIME_MS;

    for &(slot, remaining_ms) in active_slice.iter() {
        y -= ICON_SIZE;
        let secs = remaining_ms / 1_000;
        draw_number_field_anchored(
            renderer,
            assets,
            layout,
            NumberAnchor::BottomRight,
            digit_vx,
            y,
            2,
            secs,
            COLOR_RED,
        );

        let icon_color = if remaining_ms >= blink_window_ms {
            COLOR_WHITE
        } else {
            let frac = (i32_to_f32(remaining_ms) / i32_to_f32(POWERUP_BLINK_TIME_MS)).fract();
            [frac, frac, frac, frac]
        };
        let icon_rect =
            layout.rect_bottom_right_640(VIRTUAL_WIDTH - ICON_SIZE, y, ICON_SIZE, ICON_SIZE);
        draw_rect(renderer, assets.powerup_icons[slot], icon_rect, icon_color);
    }
    renderer.set_color(None);
}

fn draw_score_label<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    box_rect: [f32; 4],
    text: &str,
) {
    draw_string(
        renderer,
        assets.bigchars,
        text,
        box_rect[0] + 4.0 * layout.scale,
        box_rect[1] + 4.0 * layout.scale,
        TextStyle {
            char_w: BIGCHAR_WIDTH * layout.scale,
            char_h: BIGCHAR_HEIGHT * layout.scale,
            color: COLOR_WHITE,
            color_mode: TextColorMode::Fixed,
        },
    );
}

fn resolve_pickup_icon(assets: &HudAssets, slot: Option<usize>) -> Option<QHandle> {
    let slot = slot?;
    let handle = if slot < WEAPON_COUNT {
        assets.weapon_icons[slot]
    } else if slot == PICKUP_ICON_HEALTH {
        assets.health_icon
    } else if slot == PICKUP_ICON_ARMOR {
        assets.armor_icon
    } else if let Some(pw) = slot.checked_sub(PICKUP_ICON_POWERUP_BASE)
        && pw > 0
        && pw < POWERUP_ICON_COUNT
    {
        assets.powerup_icons[pw]
    } else {
        return None;
    };
    handle.is_valid().then_some(handle)
}

/// Port of `CG_DrawPickupItem` (`code/cgame/cg_draw.c`): clean icon + item name at
/// bottom-left (`y = 373` in 640x480), fading smoothly over 3000 ms with no black box.
fn draw_pickup_item<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    now_ms: i32,
) {
    if snap.health <= 0 {
        return;
    }
    let Some(raw_name) = snap.pickup_name.as_deref() else {
        return;
    };
    let label = raw_name.trim();
    if label.is_empty() {
        return;
    }
    let Some(alpha) = fade_color(snap.pickup_time_ms, PICKUP_DISPLAY_MS, now_ms) else {
        return;
    };

    if let Some(icon_shader) = resolve_pickup_icon(assets, snap.pickup_icon_slot) {
        let icon_rect = layout.rect_bottom_left_640(8.0, PICKUP_Y, ICON_SIZE, ICON_SIZE);
        draw_rect(renderer, icon_shader, icon_rect, [1.0, 1.0, 1.0, alpha]);
    }

    let text_vy = PICKUP_Y + (ICON_SIZE * 0.5 - BIGCHAR_HEIGHT * 0.5);
    let text_rect =
        layout.rect_bottom_left_640(ICON_SIZE + 16.0, text_vy, BIGCHAR_WIDTH, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        label,
        text_rect[0],
        text_rect[1],
        TextStyle {
            char_w: text_rect[2],
            char_h: text_rect[3],
            color: [1.0, 1.0, 1.0, alpha],
            color_mode: TextColorMode::ParseCodes,
        },
    );
}

/// Format elapsed match milliseconds into Quake III `M:SS` text (`CG_DrawTimer`).
pub(crate) fn format_match_time(match_time_ms: i32) -> String {
    let clamped_ms = match_time_ms.max(0);
    let total_secs = clamped_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

fn sanitize_fps(fps: f32) -> i32 {
    if !fps.is_finite() || fps <= 0.0 {
        return 0;
    }
    f32_to_i32_round(fps.clamp(0.0, 9999.0))
}

/// Port of `CG_DrawUpperRight` (`CG_DrawFPS` and `CG_DrawTimer`, `code/cgame/cg_draw.c`).
fn draw_upper_right<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    let mut vy = 0.0_f32;

    if snap.draw_fps {
        let fps_text = format!("{}fps", sanitize_fps(snap.fps));
        let fps_w = usize_to_f32(fps_text.len()) * BIGCHAR_WIDTH;
        let rect = layout.rect_top_right_640(635.0 - fps_w, vy + 2.0, fps_w, BIGCHAR_HEIGHT);
        draw_string(
            renderer,
            assets.bigchars,
            &fps_text,
            rect[0],
            rect[1],
            TextStyle {
                char_w: BIGCHAR_WIDTH * layout.scale,
                char_h: BIGCHAR_HEIGHT * layout.scale,
                color: COLOR_WHITE,
                color_mode: TextColorMode::Fixed,
            },
        );
        vy += BIGCHAR_HEIGHT + 4.0;
    }

    if snap.draw_timer {
        let timer_text = format_match_time(snap.match_time_ms);
        let timer_w = usize_to_f32(timer_text.len()) * BIGCHAR_WIDTH;
        let rect = layout.rect_top_right_640(635.0 - timer_w, vy + 2.0, timer_w, BIGCHAR_HEIGHT);
        draw_string(
            renderer,
            assets.bigchars,
            &timer_text,
            rect[0],
            rect[1],
            TextStyle {
                char_w: BIGCHAR_WIDTH * layout.scale,
                char_h: BIGCHAR_HEIGHT * layout.scale,
                color: COLOR_WHITE,
                color_mode: TextColorMode::Fixed,
            },
        );
    }
}

fn draw_center_print<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    const CHAR_W: f32 = 16.0;
    const CHAR_H: f32 = 20.0;
    const LINE_STEP: f32 = 24.0;

    let Some(text) = snap.center_print.as_deref() else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }

    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return;
    }
    let total_h = usize_to_f32(lines.len()) * LINE_STEP;
    let mut vy = 152.0 - total_h * 0.5;

    for line in lines {
        let len = visible_char_count(line);
        if len > 0 {
            let line_w = usize_to_f32(len) * CHAR_W;
            let vx = (VIRTUAL_WIDTH - line_w) * 0.5;
            let rect = layout.rect_center(vx, vy, CHAR_W, CHAR_H);
            draw_string(
                renderer,
                assets.bigchars,
                line,
                rect[0],
                rect[1],
                TextStyle {
                    char_w: rect[2],
                    char_h: rect[3],
                    color: COLOR_WHITE,
                    color_mode: TextColorMode::ParseCodes,
                },
            );
        }
        vy += LINE_STEP;
    }
}

/// Authentic `SCR_DrawDemoRecording` (`code/client/cl_scrn.c`): draws
/// `"RECORDING <name>: <N>k"` centered near the top (`x = 320 - len * 4`, `y = 20`, `8x8`).
fn draw_demo_recording_banner<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    const CHAR_SIZE: f32 = 8.0;
    const BANNER_Y: f32 = 20.0;

    let Some(text) = snap.recording_status.as_deref() else {
        return;
    };
    let len = visible_char_count(text);
    if len == 0 {
        return;
    }
    let vx = (VIRTUAL_WIDTH - usize_to_f32(len) * CHAR_SIZE) * 0.5;
    let rect = layout.rect_center(vx, BANNER_Y, CHAR_SIZE, CHAR_SIZE);
    draw_string(
        renderer,
        assets.bigchars,
        text,
        rect[0],
        rect[1],
        TextStyle {
            char_w: rect[2],
            char_h: rect[3],
            color: COLOR_WHITE,
            color_mode: TextColorMode::Fixed,
        },
    );
}

/// Authentic `SCR_DrawVoipMeter` (`code/client/cl_scrn.c`): draws
/// `"VoIP: [***       ]"` centered near the top (`x = 320 - len * 4`, `y = 10`, `8x8`).
fn draw_voip_meter<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    const CHAR_SIZE: f32 = 8.0;
    const METER_Y: f32 = 10.0;

    let Some(power) = snap.voip_meter else {
        return;
    };
    let text = crate::voip::format_voip_meter(power);
    let len = visible_char_count(&text);
    if len == 0 {
        return;
    }
    let vx = (VIRTUAL_WIDTH - usize_to_f32(len) * CHAR_SIZE) * 0.5;
    let rect = layout.rect_center(vx, METER_Y, CHAR_SIZE, CHAR_SIZE);
    draw_string(
        renderer,
        assets.bigchars,
        &text,
        rect[0],
        rect[1],
        TextStyle {
            char_w: rect[2],
            char_h: rect[3],
            color: COLOR_WHITE,
            color_mode: TextColorMode::Fixed,
        },
    );
}

pub(crate) fn visible_char_count(text: &str) -> usize {
    parse_colored(text.as_bytes()).len()
}

pub(crate) fn draw_string<R: RefExport>(
    renderer: &mut R,
    font_shader: QHandle,
    text: &str,
    x: f32,
    y: f32,
    style: TextStyle,
) {
    if !font_shader.is_valid() || text.is_empty() || style.color[3] <= 0.001 {
        return;
    }
    let cells = parse_colored(text.as_bytes());
    if cells.is_empty() {
        return;
    }

    let off_x = (style.char_w * 0.125).max(1.0);
    let off_y = (style.char_h * 0.125).max(1.0);
    renderer.set_color(Some([0.0, 0.0, 0.0, style.color[3]]));
    let mut cursor_x = x + off_x;
    let shadow_y = y + off_y;
    for cell in &cells {
        if cell.ch > 32 && cell.ch != 127 {
            let (u0, v0, u1, v1) = glyph_uv(cell.ch);
            renderer.draw_stretch_pic(
                cursor_x,
                shadow_y,
                style.char_w,
                style.char_h,
                u0,
                v0,
                u1,
                v1,
                font_shader,
            );
        }
        cursor_x += style.char_w;
    }

    let mut cursor_x = x;
    match style.color_mode {
        TextColorMode::Fixed => {
            renderer.set_color(Some(style.color));
            for cell in &cells {
                if cell.ch > 32 && cell.ch != 127 {
                    let (u0, v0, u1, v1) = glyph_uv(cell.ch);
                    renderer.draw_stretch_pic(
                        cursor_x,
                        y,
                        style.char_w,
                        style.char_h,
                        u0,
                        v0,
                        u1,
                        v1,
                        font_shader,
                    );
                }
                cursor_x += style.char_w;
            }
        }
        TextColorMode::ParseCodes => {
            let mut active_idx: Option<u8> = None;
            for cell in &cells {
                if cell.ch > 32 && cell.ch != 127 {
                    let idx = cell.color & 7;
                    if active_idx != Some(idx) {
                        let base = COLOR_TABLE[usize::from(idx)];
                        renderer.set_color(Some([base[0], base[1], base[2], style.color[3]]));
                        active_idx = Some(idx);
                    }
                    let (u0, v0, u1, v1) = glyph_uv(cell.ch);
                    renderer.draw_stretch_pic(
                        cursor_x,
                        y,
                        style.char_w,
                        style.char_h,
                        u0,
                        v0,
                        u1,
                        v1,
                        font_shader,
                    );
                }
                cursor_x += style.char_w;
            }
        }
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "small bounded HUD model angles narrowed from f64 trig to f32"
)]
const fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small viewport dimensions and millisecond durations converted to f32"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small HUD glyph and weapon slot counts converted to f32"
)]
const fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "clamped finite viewport coordinates and FPS values fit cleanly in i32"
)]
fn f32_to_i32_round(value: f32) -> i32 {
    value.round() as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "CG_GetColorForHealth armor cap matches C float-to-int truncation"
)]
const fn f32_to_i32_trunc(value: f32) -> i32 {
    value as i32
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_renderer::gl_state::{GlCall, MockGl};
    use ioq3_renderer::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, Q3Renderer, QHandle,
        RDF_NOWORLDMODEL, RefDef, RefEntity, RefExport, StereoFrame,
    };

    use super::{
        ARMOR_MODEL_PATH, COLOR_GOLD, COLOR_RED, COLOR_SCORE_BLUE, COLOR_SCORE_GREY,
        COLOR_SCORE_RED, COLOR_WHITE, CROSSHAIR_COUNT, CrosshairMode, FADE_TIME_MS,
        HEAD_MODEL_PATH, HEAD_SKIN_PATH, HudAssets, HudIconMode, HudScoreboardState, HudSnapshot,
        NUMBER_SHADER_COUNT, PICKUP_DISPLAY_MS, PICKUP_ICON_ARMOR, PICKUP_ICON_HEALTH,
        SCORE_NOT_PRESENT, STAT_MINUS, VIRTUAL_HEIGHT, VIRTUAL_WIDTH, WEAPON_COUNT,
        WEAPON_SELECT_TIME, adjust_from_640, ammo_color, color_for_health,
        compute_crosshair_name_alpha, draw_hud, fade_color, format_match_time, health_color,
    };

    #[derive(Clone, Debug)]
    struct RecordedPic {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shader: QHandle,
        color: [f32; 4],
    }

    #[derive(Clone, Debug)]
    struct RecordedScene {
        refdef: RefDef,
        entities: Vec<RefEntity>,
    }

    #[derive(Debug, Default)]
    struct RecordingRefExport {
        next_handle: i32,
        registered_shaders: Vec<String>,
        registered_models: Vec<(QHandle, String)>,
        registered_skins: Vec<(QHandle, String)>,
        allow_models: bool,
        current_color: [f32; 4],
        pics: Vec<RecordedPic>,
        pending_entities: Vec<RefEntity>,
        scenes: Vec<RecordedScene>,
        color_resets: usize,
    }

    impl RecordingRefExport {
        fn new() -> Self {
            Self {
                next_handle: 1,
                registered_shaders: Vec::new(),
                registered_models: Vec::new(),
                registered_skins: Vec::new(),
                allow_models: true,
                current_color: [1.0, 1.0, 1.0, 1.0],
                pics: Vec::new(),
                pending_entities: Vec::new(),
                scenes: Vec::new(),
                color_resets: 0,
            }
        }

        fn without_models() -> Self {
            Self {
                allow_models: false,
                ..Self::new()
            }
        }
    }

    impl RefExport for RecordingRefExport {
        fn begin_registration(&mut self) -> GlConfig {
            GlConfig::default()
        }

        fn register_model(&mut self, name: &str) -> QHandle {
            if !self.allow_models {
                return QHandle::INVALID;
            }
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered_models.push((handle, name.to_owned()));
            handle
        }

        fn register_skin(&mut self, name: &str) -> QHandle {
            if !self.allow_models {
                return QHandle::INVALID;
            }
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered_skins.push((handle, name.to_owned()));
            handle
        }

        fn register_shader(&mut self, name: &str) -> QHandle {
            self.register_shader_no_mip(name)
        }

        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered_shaders.push(name.to_owned());
            handle
        }

        fn load_world(&mut self, _name: &str) {}
        fn end_registration(&mut self) {}

        fn clear_scene(&mut self) {
            self.pending_entities.clear();
        }

        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.pending_entities.push(*entity);
        }

        fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}

        fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
            None
        }

        fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
        fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {
        }

        fn render_scene(&mut self, refdef: &RefDef) {
            self.scenes.push(RecordedScene {
                refdef: refdef.clone(),
                entities: self.pending_entities.clone(),
            });
        }

        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            if let Some(color) = rgba {
                self.current_color = color;
            } else {
                self.current_color = [1.0, 1.0, 1.0, 1.0];
                self.color_resets += 1;
            }
        }

        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            _s1: f32,
            _t1: f32,
            _s2: f32,
            _t2: f32,
            shader: QHandle,
        ) {
            self.pics.push(RecordedPic {
                x,
                y,
                w,
                h,
                shader,
                color: self.current_color,
            });
        }

        fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}

        fn end_frame(&mut self) -> (i32, i32) {
            (1, 0)
        }

        fn mark_fragments(
            &self,
            _points: &[[f32; 3]],
            _projection: [f32; 3],
            _max_points: usize,
            _max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
            (Vec::new(), Vec::new())
        }

        fn lerp_tag(
            &self,
            _model: QHandle,
            _start_frame: i32,
            _end_frame: i32,
            _frac: f32,
            _tag_name: &str,
        ) -> Option<Orientation> {
            None
        }

        fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            self.registered_models
                .iter()
                .find(|(h, _)| *h == model)
                .map(|_| ([-8.0, -8.0, -4.0], [8.0, 8.0, 14.0]))
        }

        fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}

        fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
            false
        }
    }

    fn rich_snapshot() -> HudSnapshot {
        HudSnapshot {
            health: 125,
            armor: 75,
            ammo: 42,
            selected_weapon: 4,
            owned_weapons_mask: 0b0000_0001_1111_1111,
            weapon_ammo: [-1, 100, 10, 0, 42, 100, 10, 50, 20],
            weapon_select_time_ms: 4_000,
            score: 14,
            score1: 14,
            score2: 9,
            fraglimit: 20,
            match_time_ms: 125_000,
            fps: 124.6,
            pickup_name: Some("Rocket Launcher".to_owned()),
            pickup_icon_slot: Some(4),
            pickup_time_ms: 4_000,
            damage_flash_alpha: 0.65,
            hit_confirm_alpha: 0.5,
            center_print: Some("PREPARE TO FIGHT!\n^13... 2... 1...".to_owned()),
            crosshair_index: 2,
            crosshair_size: 24.0,
            crosshair_mode: CrosshairMode::HealthColored,
            icon_mode: HudIconMode::Models3D,
            draw_status: true,
            draw_fps: true,
            draw_timer: true,
            scoreboard_state: HudScoreboardState::Closed,
            powerups: [0; super::MAX_POWERUPS],
            recording_status: None,
            voip_meter: None,
            crosshair_target: None,
        }
    }

    #[test]
    fn adjust_from_640_layout_math_handles_4_3_and_widescreen() {
        let exact = adjust_from_640(185.0, 432.0, 32.0, 48.0, 640, 480).expect("valid 640x480");
        assert!((exact[0] - 185.0).abs() < 1e-4);
        assert!((exact[1] - 432.0).abs() < 1e-4);
        assert!((exact[2] - 32.0).abs() < 1e-4);
        assert!((exact[3] - 48.0).abs() < 1e-4);

        // 1280x720: scale = 1.5, centered 4:3 band starts at x = (1280 - 960) / 2 = 160.
        let wide = adjust_from_640(0.0, 432.0, 48.0, 48.0, 1280, 720).expect("valid 1280x720");
        assert!((wide[0] - 160.0).abs() < 1e-4);
        assert!((wide[1] - 648.0).abs() < 1e-4);
        assert!((wide[2] - 72.0).abs() < 1e-4);
        assert!((wide[3] - 72.0).abs() < 1e-4);

        assert_eq!(adjust_from_640(0.0, 0.0, 10.0, 10.0, 0, 480), None);
        assert_eq!(adjust_from_640(0.0, 0.0, 10.0, 10.0, 640, -1), None);
    }

    #[test]
    fn cg_color_for_health_matches_cg_drawtools_c() {
        assert_eq!(
            color_for_health(0, 50),
            [0.0, 0.0, 0.0, 1.0],
            "dead health returns black"
        );
        assert_eq!(
            color_for_health(-10, 0),
            [0.0, 0.0, 0.0, 1.0],
            "negative health returns black"
        );
        assert_eq!(
            color_for_health(100, 0),
            [1.0, 1.0, 1.0, 1.0],
            "100 health is white"
        );
        // 50 health + 50 armor -> max armor = floor(50 * 0.66 / 0.34) = 97 -> total 100 -> white.
        assert_eq!(
            color_for_health(50, 50),
            [1.0, 1.0, 1.0, 1.0],
            "50 HP + 50 AP effective total 100 is white"
        );
        // 60 health + 0 armor -> g = (60-30)/30 = 1.0, b = 0.0 -> pure yellow.
        let c60 = color_for_health(60, 0);
        assert!((c60[0] - 1.0).abs() < 1e-4);
        assert!((c60[1] - 1.0).abs() < 1e-4);
        assert!((c60[2] - 0.0).abs() < 1e-4);
        // 25 health + 0 armor -> pure red.
        assert_eq!(
            color_for_health(25, 0),
            [1.0, 0.0, 0.0, 1.0],
            "25 HP with no armor is pure red"
        );
        // 80 health + 0 armor -> g = 1.0, b = (80-66)/33 = 14/33.
        let c80 = color_for_health(80, 0);
        assert!((c80[1] - 1.0).abs() < 1e-4);
        assert!((c80[2] - 14.0 / 33.0).abs() < 1e-4);
    }

    #[test]
    fn hud_renders_full_frame_through_q3_renderer_mock_gl() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);
        let _cfg = renderer.begin_registration();
        let assets = HudAssets::register(&mut renderer);
        renderer.end_registration();

        assert_eq!(assets.numbers.len(), NUMBER_SHADER_COUNT);
        assert_eq!(assets.crosshairs.len(), CROSSHAIR_COUNT);
        assert_eq!(assets.weapon_icons.len(), WEAPON_COUNT);
        assert!(assets.numbers.iter().all(|h| h.is_valid()));
        assert!(assets.crosshairs.iter().all(|h| h.is_valid()));
        assert!(assets.weapon_icons.iter().all(|h| h.is_valid()));
        assert!(assets.ammo_icons.iter().all(|h| h.is_valid()));
        assert!(assets.health_icon.is_valid());
        assert!(assets.armor_icon.is_valid());
        assert!(assets.no_ammo_icon.is_valid());
        assert!(assets.select.is_valid());
        assert!(assets.bigchars.is_valid());
        assert!(assets.white.is_valid());

        let snap = rich_snapshot();
        renderer.begin_frame(StereoFrame::Center);
        draw_hud(&mut renderer, &assets, &snap, 1280, 720, 4_500);
        let _ = renderer.end_frame();

        let stats = renderer.last_frame_stats();
        assert!(
            stats.cmds_2d_drawn > 40,
            "expected rich HUD to emit many 2D draw commands, got {}",
            stats.cmds_2d_drawn
        );

        let draw_calls: Vec<&Vec<[f32; 3]>> = renderer
            .gl_state()
            .gl()
            .calls()
            .iter()
            .filter_map(|call| match call {
                GlCall::DrawArraysStage { xyz, .. } => Some(xyz),
                _ => None,
            })
            .collect();
        assert!(
            !draw_calls.is_empty(),
            "MockGl must record 2D DrawArraysStage calls"
        );
        for verts in draw_calls {
            for &[x, y, _] in verts {
                assert!(x.is_finite() && y.is_finite());
                assert!(
                    (-16.0..=1296.0).contains(&x) && (-16.0..=736.0).contains(&y),
                    "HUD quad vertex ({x}, {y}) fell outside 1280x720 viewport"
                );
            }
        }
    }

    #[test]
    fn status_bar_renders_3d_head_armor_ammo_without_dark_backdrop() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);

        let snap = HudSnapshot {
            health: 100,
            armor: 50,
            ammo: 25,
            selected_weapon: 4, // rocket launcher
            damage_flash_alpha: 0.0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 2_000);

        // No dark background bar behind status bar (y >= 420).
        let dark_status_bars = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.white && pic.y >= 420.0 && pic.w > 200.0)
            .count();
        assert_eq!(
            dark_status_bars, 0,
            "authentic Q3A status bar must NOT draw a dark backdrop bar"
        );

        // 3D scenes: ammo model (x=100, y=432, 48x48), Sarge head (x=285, y=420, 60x60), armor (x=470, y=432, 48x48).
        assert_eq!(
            spy.scenes.len(),
            3,
            "expected 3 RDF_NOWORLDMODEL scenes (ammo, head, armor)"
        );
        for scene in &spy.scenes {
            assert_ne!(
                scene.refdef.rdflags & RDF_NOWORLDMODEL,
                0,
                "3D HUD icon must use RDF_NOWORLDMODEL"
            );
            assert_eq!(scene.entities.len(), 1);
        }

        let ammo_scene = &spy.scenes[0];
        assert_eq!(ammo_scene.entities[0].h_model, assets.ammo_models[4]);
        assert_eq!(
            (
                ammo_scene.refdef.x,
                ammo_scene.refdef.y,
                ammo_scene.refdef.width,
                ammo_scene.refdef.height
            ),
            (100, 432, 48, 48)
        );

        let head_scene = &spy.scenes[1];
        assert_eq!(head_scene.entities[0].h_model, assets.head_model);
        assert_eq!(head_scene.entities[0].custom_skin, assets.head_skin);
        assert_eq!(
            (
                head_scene.refdef.x,
                head_scene.refdef.y,
                head_scene.refdef.width,
                head_scene.refdef.height
            ),
            (285, 420, 60, 60)
        );

        let armor_scene = &spy.scenes[2];
        assert_eq!(armor_scene.entities[0].h_model, assets.armor_model);
        assert_eq!(
            (
                armor_scene.refdef.x,
                armor_scene.refdef.y,
                armor_scene.refdef.width,
                armor_scene.refdef.height
            ),
            (470, 432, 48, 48)
        );

        // Verify authentic health=100 is gold (only > 100 is white).
        let health_one = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.numbers[1] && pic.x >= 185.0 && pic.x < 300.0)
            .expect("health digit '1' drawn at x=185");
        assert_eq!(health_one.color, COLOR_GOLD, "health == 100 must be gold");
    }

    #[test]
    fn gauntlet_hides_ammo_and_zero_armor_hides_armor_section() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            health: 125,
            armor: 0,
            ammo: -1,
            selected_weapon: 0, // Gauntlet
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);

        // Only 1 3D scene (Sarge head): NO ammo model and NO armor model!
        assert_eq!(
            spy.scenes.len(),
            1,
            "gauntlet + 0 armor must render only Sarge head 3D model"
        );
        assert_eq!(spy.scenes[0].entities[0].h_model, assets.head_model);

        // No number digits in the left ammo column (x < 150) or right armor column (x >= 370).
        let ammo_digits = spy
            .pics
            .iter()
            .filter(|pic| assets.numbers.contains(&pic.shader) && pic.x < 150.0)
            .count();
        assert_eq!(ammo_digits, 0, "Gauntlet must NOT draw ammo digits");

        let armor_digits = spy
            .pics
            .iter()
            .filter(|pic| assets.numbers.contains(&pic.shader) && pic.x >= 370.0)
            .count();
        assert_eq!(armor_digits, 0, "armor == 0 must NOT draw armor digits");
        assert!(
            !spy.pics.iter().any(|pic| pic.shader == assets.armor_icon),
            "armor == 0 must NOT draw 2D armor icon"
        );

        // Health > 100 renders in white.
        let health_one = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.numbers[1] && pic.x >= 185.0 && pic.x < 300.0)
            .expect("health digit '1' drawn");
        assert_eq!(health_one.color, COLOR_WHITE, "health 125 must be white");
    }

    #[test]
    fn health_and_ammo_status_colors_match_cg_draw_c() {
        assert_eq!(health_color(150, 0), COLOR_WHITE, "health > 100 is white");
        assert_eq!(health_color(101, 0), COLOR_WHITE, "health 101 is white");
        assert_eq!(health_color(100, 0), COLOR_GOLD, "health == 100 is gold");
        assert_eq!(health_color(26, 0), COLOR_GOLD, "health 26 is gold");
        assert_eq!(
            health_color(25, 0),
            COLOR_GOLD,
            "low health flashes gold on even ticks"
        );
        assert_eq!(
            health_color(25, 256),
            COLOR_RED,
            "low health flashes red on odd ticks"
        );
        assert_eq!(health_color(0, 0), COLOR_RED, "dead health is steady red");

        assert_eq!(ammo_color(50, 4, 0), COLOR_GOLD, "healthy ammo is gold");
        assert_eq!(ammo_color(0, 4, 0), COLOR_RED, "zero ammo is steady red");
        assert_ne!(
            ammo_color(3, 4, 0),
            ammo_color(3, 4, 256),
            "low ammo flashes between gold and red"
        );

        // Negative health emits minus_32b at x >= 185, not in ammo column.
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            health: -5,
            armor: 0,
            ammo: -1,
            selected_weapon: 0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        let minus_pics: Vec<&RecordedPic> = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.numbers[STAT_MINUS])
            .collect();
        assert_eq!(minus_pics.len(), 1);
        assert!(minus_pics[0].x >= 185.0 && minus_pics[0].x < 300.0);
    }

    #[test]
    fn weapon_select_only_visible_for_weapon_select_time() {
        assert_eq!(fade_color(0, WEAPON_SELECT_TIME, 500), None);
        assert_eq!(fade_color(1_000, WEAPON_SELECT_TIME, 1_000), Some(1.0));
        assert_eq!(
            fade_color(
                1_000,
                WEAPON_SELECT_TIME,
                1_000 + WEAPON_SELECT_TIME - FADE_TIME_MS
            ),
            Some(1.0)
        );
        let tail = fade_color(1_000, WEAPON_SELECT_TIME, 1_000 + WEAPON_SELECT_TIME - 100)
            .expect("tail alpha active");
        assert!((tail - 0.5).abs() < 0.02);
        assert_eq!(
            fade_color(1_000, WEAPON_SELECT_TIME, 1_000 + WEAPON_SELECT_TIME),
            None
        );

        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let mut snap = HudSnapshot {
            selected_weapon: 5, // railgun
            owned_weapons_mask: (1 << 0) | (1 << 2) | (1 << 5),
            weapon_ammo: [-1, 0, 0, 0, 0, 8, 0, 0, 0],
            weapon_select_time_ms: 0,
            ..HudSnapshot::default()
        };

        // Inactive (`weapon_select_time_ms == 0`): NO weapon bar drawn!
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        assert!(
            !spy.pics
                .iter()
                .any(|pic| assets.weapon_icons.contains(&pic.shader)),
            "weapon select bar must be hidden when weapon_select_time_ms == 0"
        );

        // Trigger weapon select at t=1000, render at t=1500 (within 1500ms): ONLY owned weapons shown!
        spy.pics.clear();
        snap.weapon_select_time_ms = 1_000;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_500);
        for slot in [0, 2, 5] {
            assert!(
                spy.pics
                    .iter()
                    .any(|pic| pic.shader == assets.weapon_icons[slot]),
                "owned weapon slot {slot} must be drawn during WEAPON_SELECT_TIME"
            );
        }
        for unowned in [1, 3, 4, 6, 7, 8] {
            assert!(
                !spy.pics
                    .iter()
                    .any(|pic| pic.shader == assets.weapon_icons[unowned]),
                "unowned weapon slot {unowned} must NOT be drawn"
            );
        }
        let no_ammo_count = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.no_ammo_icon)
            .count();
        assert_eq!(
            no_ammo_count, 1,
            "only owned empty shotgun (slot 2) shows no_ammo cross"
        );

        // Expired at t = 1000 + WEAPON_SELECT_TIME (2500ms): hidden again!
        spy.pics.clear();
        draw_hud(
            &mut spy,
            &assets,
            &snap,
            640,
            480,
            1_000 + WEAPON_SELECT_TIME,
        );
        assert!(
            !spy.pics
                .iter()
                .any(|pic| assets.weapon_icons.contains(&pic.shader)),
            "weapon select bar must disappear after WEAPON_SELECT_TIME"
        );
    }

    #[test]
    fn scores_box_draws_in_bottom_right_with_fraglimit_and_ffa_tints() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        // Player leading (1st place: blue box + select border, 2nd place: grey box, fraglimit 20).
        let snap_lead = HudSnapshot {
            score: 12,
            score1: 12,
            score2: 7,
            fraglimit: 20,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap_lead, 640, 480, 1_000);

        let blue_box = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.white && pic.color == COLOR_SCORE_BLUE)
            .expect("1st place player score box must have blue tint");
        assert!(
            blue_box.y > 395.0 && blue_box.y < 420.0,
            "score box must sit at bottom-right (y=404), got y={}",
            blue_box.y
        );
        assert!(
            blue_box.x > 500.0,
            "score box must sit on right side, got x={}",
            blue_box.x
        );
        assert!(
            spy.pics
                .iter()
                .any(|pic| pic.shader == assets.white && pic.color == COLOR_SCORE_GREY),
            "opponent 2nd place box must have grey tint"
        );
        assert!(
            spy.pics
                .iter()
                .any(|pic| pic.shader == assets.select && pic.y > 395.0),
            "player score box must have gfx/2d/select outline"
        );

        // Player trailing (2nd place: red box + select border, leader: grey box).
        spy.pics.clear();
        let snap_trail = HudSnapshot {
            score: 5,
            score1: 12,
            score2: 9,
            fraglimit: 20,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap_trail, 640, 480, 1_000);
        assert!(
            spy.pics
                .iter()
                .any(|pic| pic.shader == assets.white && pic.color == COLOR_SCORE_RED),
            "trailing player score box must have red tint"
        );
    }

    #[test]
    fn pickup_item_draws_cleanly_at_y_373_without_black_box() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            armor: 0,
            pickup_name: Some("Heavy Armor".to_owned()),
            pickup_icon_slot: Some(PICKUP_ICON_ARMOR),
            pickup_time_ms: 1_000,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_200);

        let icon = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.armor_icon)
            .expect("pickup armor icon drawn");
        assert!((icon.x - 8.0).abs() < 1e-4);
        assert!((icon.y - 373.0).abs() < 1e-4);
        assert!((icon.w - 48.0).abs() < 1e-4 && (icon.h - 48.0).abs() < 1e-4);

        // No black backdrop box behind bottom-left pickup.
        let black_pickup_boxes = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.white && pic.x < 100.0 && pic.y > 340.0)
            .count();
        assert_eq!(
            black_pickup_boxes, 0,
            "pickup item must NOT draw a dark backdrop box"
        );

        // Expires cleanly at 3000ms.
        spy.pics.clear();
        draw_hud(
            &mut spy,
            &assets,
            &snap,
            640,
            480,
            1_000 + PICKUP_DISPLAY_MS,
        );
        assert!(
            !spy.pics.iter().any(|pic| pic.shader == assets.armor_icon),
            "pickup item must expire after 3000ms"
        );

        // Verify virtual health pickup slot.
        let mut spy_h = RecordingRefExport::new();
        let assets_h = HudAssets::register(&mut spy_h);
        let snap_h = HudSnapshot {
            pickup_name: Some("50 Health".to_owned()),
            pickup_icon_slot: Some(PICKUP_ICON_HEALTH),
            pickup_time_ms: 1_000,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy_h, &assets_h, &snap_h, 640, 480, 1_200);
        assert!(
            spy_h
                .pics
                .iter()
                .any(|pic| pic.shader == assets_h.health_icon),
            "PICKUP_ICON_HEALTH slot must render health icon"
        );
    }

    #[test]
    fn aspect_ratio_scaling_preserves_square_crosshair_and_anchored_corners() {
        for (width, height) in [(640, 480), (1280, 720), (1920, 1080), (2560, 1080)] {
            let mut spy = RecordingRefExport::new();
            let assets = HudAssets::register(&mut spy);
            let mut snap = rich_snapshot();
            snap.crosshair_index = 0;
            snap.hit_confirm_alpha = 0.0;

            draw_hud(&mut spy, &assets, &snap, width, height, 4_500);

            let crosshair = spy
                .pics
                .iter()
                .find(|pic| pic.shader == assets.crosshairs[0])
                .expect("crosshair pic drawn");
            assert!(
                (crosshair.w - crosshair.h).abs() < 1e-4,
                "crosshair must remain square at {width}x{height}"
            );
            let center_x = crosshair.x + crosshair.w * 0.5;
            let center_y = crosshair.y + crosshair.h * 0.5;
            let half_width = f32::from(u16::try_from(width).expect("width u16")) * 0.5;
            let half_height = f32::from(u16::try_from(height).expect("height u16")) * 0.5;
            assert!(
                (center_x - half_width).abs() < 1e-3 && (center_y - half_height).abs() < 1e-3,
                "crosshair not centered at {width}x{height}"
            );

            if width == 1280 && height == 720 {
                let head_scene = &spy.scenes[1];
                assert!(
                    head_scene.refdef.x > 160 && head_scene.refdef.x < 1120,
                    "3D head should sit inside centered 4:3 safe box, got x={}",
                    head_scene.refdef.x
                );
                let max_text_x = spy
                    .pics
                    .iter()
                    .filter(|pic| pic.shader == assets.bigchars)
                    .map(|pic| pic.x + pic.w)
                    .fold(0.0_f32, f32::max);
                assert!(
                    max_text_x > 1240.0,
                    "top/bottom-right HUD must anchor near right edge of 1280px screen, got {max_text_x}"
                );
                let pickup_icon = spy
                    .pics
                    .iter()
                    .filter(|pic| pic.shader == assets.weapon_icons[4])
                    .min_by(|a, b| a.x.total_cmp(&b.x))
                    .expect("pickup icon drawn");
                assert!(
                    pickup_icon.x < 40.0,
                    "pickup item must anchor near bottom-left edge, got x={}",
                    pickup_icon.x
                );
            }
            assert!(spy.color_resets >= 1);
        }

        // Degenerate viewport dimensions must safely no-op.
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        draw_hud(&mut spy, &assets, &HudSnapshot::default(), 0, 720, 100);
        draw_hud(&mut spy, &assets, &HudSnapshot::default(), 1280, -10, 100);
        assert!(spy.pics.is_empty());
        assert!(spy.scenes.is_empty());
        assert!((VIRTUAL_WIDTH - 640.0).abs() < 1e-4 && (VIRTUAL_HEIGHT - 480.0).abs() < 1e-4);
    }

    #[test]
    fn crosshair_wraps_respects_size_and_falls_back_when_invalid() {
        let mut spy = RecordingRefExport::new();
        let mut assets = HudAssets::register(&mut spy);

        let mut snap = HudSnapshot {
            crosshair_index: CROSSHAIR_COUNT + 3,
            crosshair_size: 32.0,
            hit_confirm_alpha: 1.0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        let flashed = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.crosshairs[3])
            .expect("wrapped crosshair index 13 must draw crosshaird (3)");
        assert!(flashed.color[0] > 0.95 && flashed.color[1] < 0.3);

        // Invalidate crosshaira handle to test fallback crisp 4-arm crosshair.
        spy.pics.clear();
        assets.crosshairs[0] = QHandle::INVALID;
        snap.crosshair_index = 0;
        snap.hit_confirm_alpha = 0.0;
        snap.crosshair_size = 24.0;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        let center_white_quads = spy
            .pics
            .iter()
            .filter(|pic| {
                pic.shader == assets.white
                    && (pic.x - 320.0).abs() < 25.0
                    && (pic.y - 240.0).abs() < 25.0
            })
            .count();
        assert!(center_white_quads >= 4);
    }

    #[test]
    fn fallback_2d_icons_render_when_3d_models_unavailable() {
        let mut spy = RecordingRefExport::without_models();
        let assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            health: 80,
            armor: 50,
            ammo: 20,
            selected_weapon: 7, // plasma
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);

        assert!(
            spy.scenes.is_empty(),
            "no 3D scenes when models are invalid"
        );
        assert!(
            spy.pics.iter().any(|pic| pic.shader == assets.head_icon),
            "must fall back to head_icon when 3D head model fails to load"
        );
        assert!(
            spy.pics.iter().any(|pic| pic.shader == assets.armor_icon),
            "must fall back to 2D armor_icon when 3D armor model fails to load"
        );
        assert!(
            spy.pics
                .iter()
                .any(|pic| pic.shader == assets.ammo_icons[7]),
            "must fall back to 2D ammo_icon when 3D ammo model fails to load"
        );
    }

    #[test]
    fn match_timer_formatting_upper_right_toggle_and_damage_vignette() {
        assert_eq!(format_match_time(-500), "0:00");
        assert_eq!(format_match_time(0), "0:00");
        assert_eq!(format_match_time(5_900), "0:05");
        assert_eq!(format_match_time(65_000), "1:05");
        assert_eq!(format_match_time(3_661_000), "61:01");

        // By default draw_fps and draw_timer are false -> no text in upper-right (y < 60).
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let mut snap = HudSnapshot {
            score1: SCORE_NOT_PRESENT,
            score2: SCORE_NOT_PRESENT,
            fraglimit: 0,
            damage_flash_alpha: 0.0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        let upper_right_chars = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.bigchars && pic.y < 60.0)
            .count();
        assert_eq!(
            upper_right_chars, 0,
            "upper-right must be empty when cg_drawFPS and cg_drawTimer are off"
        );

        // Enabling FPS + timer renders clean text with no dark backdrop box.
        spy.pics.clear();
        snap.draw_fps = true;
        snap.draw_timer = true;
        snap.damage_flash_alpha = 0.8;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        let upper_right_chars_on = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.bigchars && pic.y < 60.0)
            .count();
        assert!(upper_right_chars_on >= 10);

        let red_with_dmg = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.white && pic.color[0] > 0.7 && pic.color[1] < 0.1)
            .count();
        assert!(red_with_dmg >= 12);
    }

    fn assert_all_hud_shaders_resolved(renderer: &Q3Renderer<MockGl>, assets: &HudAssets) {
        let all_handles: Vec<(&str, QHandle)> = assets
            .numbers
            .iter()
            .enumerate()
            .map(|(i, &h)| (super::NUMBER_SHADER_NAMES[i], h))
            .chain(
                assets
                    .crosshairs
                    .iter()
                    .enumerate()
                    .map(|(i, &h)| (super::CROSSHAIR_SHADER_NAMES[i], h)),
            )
            .chain(
                assets
                    .weapon_icons
                    .iter()
                    .enumerate()
                    .map(|(i, &h)| (super::WEAPON_ICON_NAMES[i], h)),
            )
            .chain(
                assets
                    .ammo_icons
                    .iter()
                    .enumerate()
                    .map(|(i, &h)| (super::AMMO_ICON_NAMES[i], h)),
            )
            .chain([
                (super::HEAD_ICON_PATH, assets.head_icon),
                ("icons/iconh_red", assets.health_icon),
                ("icons/iconr_yellow", assets.armor_icon),
                ("icons/noammo", assets.no_ammo_icon),
                ("gfx/2d/select", assets.select),
                ("gfx/2d/bigchars", assets.bigchars),
                ("white", assets.white),
            ])
            .collect();

        for (name, handle) in all_handles {
            assert!(handle.is_valid(), "Q3A HUD shader '{name}' handle invalid");
            let idx = usize::try_from(handle.raw()).expect("positive shader index");
            let shader = renderer.shaders().resolve(idx);
            assert!(
                !shader.default_shader,
                "Q3A HUD shader '{name}' fell back to <default>"
            );
            assert!(
                !shader.stages.is_empty(),
                "Q3A HUD shader '{name}' has no active stages"
            );
        }
    }

    #[test]
    fn asset_real_pak_set_registers_and_renders_all_q3a_hud_assets_and_3d_models() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!(
                "skipping asset_real_pak_set_registers_and_renders_all_q3a_hud_assets_and_3d_models: {DEFAULT_BASEDIR} missing"
            );
            return;
        }
        let paks = Arc::new(PakSet::open(basedir).expect("open real Q3A PakSet"));
        let mut renderer =
            Q3Renderer::from_pak_set(MockGl::new(), paks, 1280, 720).expect("init Q3Renderer");

        let _cfg = renderer.begin_registration();
        let assets = HudAssets::register(&mut renderer);
        renderer.end_registration();

        assert!(
            assets.head_model.is_valid(),
            "Q3A head model '{HEAD_MODEL_PATH}' must load from pak0.pk3"
        );
        assert!(
            assets.head_skin.is_valid(),
            "Q3A head skin '{HEAD_SKIN_PATH}' must load from pak0.pk3"
        );
        assert!(
            assets.armor_model.is_valid(),
            "Q3A armor model '{ARMOR_MODEL_PATH}' must load from pak0.pk3"
        );
        for (slot, handle) in assets.ammo_models.iter().enumerate().skip(1) {
            assert!(
                handle.is_valid(),
                "Q3A ammo model for slot {slot} must load from pak0.pk3"
            );
        }
        assert!(
            renderer.model_bounds(assets.head_model).is_some(),
            "Sarge head.md3 must report valid bounding box"
        );
        assert_all_hud_shaders_resolved(&renderer, &assets);

        // Render a full HUD frame exercising 3D Sarge head, 3D armor, 3D rocket ammo, and all 2D overlays.
        let snap = rich_snapshot();
        renderer.begin_frame(StereoFrame::Center);
        draw_hud(&mut renderer, &assets, &snap, 1280, 720, 4_500);
        let _ = renderer.end_frame();

        let stats = renderer.last_frame_stats();
        assert!(
            stats.cmds_2d_drawn > 40,
            "real PakSet HUD frame should draw >40 2D commands, got {}",
            stats.cmds_2d_drawn
        );
        assert!(
            stats.triangles_drawn > 100,
            "real PakSet HUD frame must render 3D MD3 triangles for head/armor/ammo, got {}",
            stats.triangles_drawn
        );
        let uploaded_textures = renderer
            .gl_state()
            .gl()
            .calls()
            .iter()
            .filter(|call| matches!(call, GlCall::TexImage2dRgba { .. }))
            .count();
        assert!(
            uploaded_textures >= 15,
            "real PakSet HUD frame must decode and upload real Q3A TGA textures, got {uploaded_textures}"
        );
    }

    #[test]
    fn center_print_and_fallbacks_work_with_invalid_shaders() {
        let mut spy = RecordingRefExport::new();
        let mut assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            health: 60,
            armor: 50,
            ammo: 35,
            selected_weapon: 7,
            owned_weapons_mask: 1 << 7,
            weapon_ammo: [-1, 0, 0, 0, 0, 0, 0, 35, 0],
            weapon_select_time_ms: 900,
            center_print: Some("^1FIGHT!".to_owned()),
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);

        let health_six = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.numbers[6] && pic.x >= 185.0 && pic.x < 300.0)
            .expect("health digit 6 drawn");
        assert_eq!(health_six.color, COLOR_GOLD);

        let red_center_glyphs: Vec<&RecordedPic> = spy
            .pics
            .iter()
            .filter(|pic| {
                pic.shader == assets.bigchars
                    && pic.y > 100.0
                    && pic.y < 200.0
                    && pic.color[0] > 0.95
                    && pic.color[1] < 0.1
            })
            .collect();
        assert_eq!(red_center_glyphs.len(), 6);
        let min_x = red_center_glyphs
            .iter()
            .map(|p| p.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = red_center_glyphs
            .iter()
            .map(|p| p.x + p.w)
            .fold(0.0_f32, f32::max);
        assert!((f32::midpoint(min_x, max_x) - 320.0).abs() < 1.0);

        // Invalidate number shader 0 and select shader to exercise fallback paths cleanly.
        spy.pics.clear();
        assets.numbers[0] = QHandle::INVALID;
        assets.select = QHandle::INVALID;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        assert!(!spy.pics.is_empty());
    }

    #[test]
    fn scoreboard_open_hides_weapon_select_and_center_print() {
        let mut spy_closed = RecordingRefExport::new();
        let assets_closed = HudAssets::register(&mut spy_closed);
        let snap_closed = HudSnapshot {
            selected_weapon: 4,
            owned_weapons_mask: 0b0001_1111,
            weapon_select_time_ms: 900,
            center_print: Some("FIGHT!".to_owned()),
            scoreboard_state: HudScoreboardState::Closed,
            ..HudSnapshot::default()
        };
        draw_hud(
            &mut spy_closed,
            &assets_closed,
            &snap_closed,
            640,
            480,
            1_000,
        );
        let closed_has_weapon_icon = spy_closed
            .pics
            .iter()
            .any(|p| p.shader == assets_closed.weapon_icons[4]);
        let closed_has_center_text = spy_closed
            .pics
            .iter()
            .any(|p| p.shader == assets_closed.bigchars && p.y > 100.0 && p.y < 200.0);
        assert!(
            closed_has_weapon_icon,
            "weapon select icon must render when scoreboard is closed"
        );
        assert!(
            closed_has_center_text,
            "center print must render when scoreboard is closed"
        );

        let mut spy_open = RecordingRefExport::new();
        let assets_open = HudAssets::register(&mut spy_open);
        let snap_open = HudSnapshot {
            scoreboard_state: HudScoreboardState::Open,
            ..snap_closed
        };
        draw_hud(&mut spy_open, &assets_open, &snap_open, 640, 480, 1_000);
        let open_has_weapon_icon = spy_open
            .pics
            .iter()
            .any(|p| p.shader == assets_open.weapon_icons[4]);
        let open_has_center_text = spy_open
            .pics
            .iter()
            .any(|p| p.shader == assets_open.bigchars && p.y > 100.0 && p.y < 200.0);
        assert!(
            !open_has_weapon_icon,
            "weapon select bar must be suppressed while scoreboard is open"
        );
        assert!(
            !open_has_center_text,
            "center print must be suppressed while scoreboard is open"
        );
    }

    #[test]
    fn draw_powerups_renders_quad_icon_countdown_and_hides_when_expired() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let quad_icon = assets.powerup_icons[1];
        let haste_icon = assets.powerup_icons[3];
        assert!(quad_icon.is_valid(), "icons/quad must be registered");
        assert!(haste_icon.is_valid(), "icons/haste must be registered");

        // Active Quad (27s left) + Haste (12s left): Haste (shorter) draws lower, Quad above it.
        let mut snap = HudSnapshot {
            health: 100,
            draw_status: false,
            crosshair_mode: CrosshairMode::Hidden,
            ..HudSnapshot::default()
        };
        snap.powerups[1] = 37_500; // PW_QUAD: 27_500 ms remaining -> "27"
        snap.powerups[3] = 22_500; // PW_HASTE: 12_500 ms remaining -> "12"

        draw_hud(&mut spy, &assets, &snap, 640, 480, 10_000);

        let quad_pic = spy
            .pics
            .iter()
            .find(|p| p.shader == quad_icon)
            .expect("CG_DrawPowerups must draw icons/quad");
        let haste_pic = spy
            .pics
            .iter()
            .find(|p| p.shader == haste_icon)
            .expect("CG_DrawPowerups must draw icons/haste");
        assert!(
            (quad_pic.x - (640.0 - 48.0)).abs() < 1e-3,
            "powerup icon must anchor to right edge x=592, got {}",
            quad_pic.x
        );
        assert!(
            quad_pic.y < haste_pic.y,
            "longer remaining powerup (Quad) must stack above shorter (Haste)"
        );
        assert!(
            haste_pic.y < 404.0,
            "powerups must render above the bottom-right scores box (y < 404)"
        );
        // Verify countdown digits '2' and '7' appear at Quad's row y.
        let quad_digits: Vec<QHandle> = spy
            .pics
            .iter()
            .filter(|p| (p.y - quad_pic.y).abs() < 1e-3 && p.x < quad_pic.x)
            .map(|p| p.shader)
            .collect();
        assert_eq!(
            quad_digits,
            vec![assets.numbers[2], assets.numbers[7]],
            "Quad countdown must render '27' using authentic big status-bar digits"
        );

        // Once expired (now_ms >= 37_500): neither icon renders.
        let mut spy_expired = RecordingRefExport::new();
        let assets_expired = HudAssets::register(&mut spy_expired);
        draw_hud(&mut spy_expired, &assets_expired, &snap, 640, 480, 38_000);
        assert!(
            !spy_expired
                .pics
                .iter()
                .any(|p| p.shader == assets_expired.powerup_icons[1]),
            "expired Quad icon must not render"
        );

        // Pickup banner with PICKUP_ICON_POWERUP_BASE + PW_QUAD draws icons/quad at bottom-left.
        let mut spy_pickup = RecordingRefExport::new();
        let assets_pickup = HudAssets::register(&mut spy_pickup);
        let pickup_snap = HudSnapshot {
            health: 100,
            draw_status: false,
            crosshair_mode: CrosshairMode::Hidden,
            pickup_name: Some("Quad Damage".to_owned()),
            pickup_icon_slot: Some(super::PICKUP_ICON_POWERUP_BASE + 1),
            pickup_time_ms: 10_000,
            ..HudSnapshot::default()
        };
        draw_hud(
            &mut spy_pickup,
            &assets_pickup,
            &pickup_snap,
            640,
            480,
            10_500,
        );
        assert!(
            spy_pickup
                .pics
                .iter()
                .any(|p| p.shader == assets_pickup.powerup_icons[1] && p.x < 32.0),
            "Quad pickup banner must render icons/quad on bottom-left"
        );
    }

    #[test]
    fn high_uptime_server_time_keeps_3d_head_and_ammo_angles_smooth() {
        let base_ms = 1_500_000_000_i32;
        let snap = HudSnapshot {
            health: 100,
            armor: 50,
            ammo: 25,
            selected_weapon: 2,
            icon_mode: HudIconMode::Models3D,
            draw_status: true,
            ..HudSnapshot::default()
        };

        let mut head_axes = Vec::new();
        let mut ammo_axes = Vec::new();
        for frame in 0..8_i32 {
            let mut spy = RecordingRefExport::new();
            let assets = HudAssets::register(&mut spy);
            draw_hud(&mut spy, &assets, &snap, 640, 480, base_ms + frame * 16);
            let head_ent = spy
                .scenes
                .iter()
                .flat_map(|s| s.entities.iter())
                .find(|e| e.h_model == assets.head_model)
                .expect("3D head entity submitted");
            let ammo_ent = spy
                .scenes
                .iter()
                .flat_map(|s| s.entities.iter())
                .find(|e| e.h_model == assets.ammo_models[2])
                .expect("3D ammo entity submitted");
            head_axes.push(head_ent.axis[0]);
            ammo_axes.push(ammo_ent.axis[0]);
        }

        for (idx, pair) in head_axes.windows(2).enumerate() {
            let diff = ((pair[1][0] - pair[0][0]).powi(2)
                + (pair[1][1] - pair[0][1]).powi(2)
                + (pair[1][2] - pair[0][2]).powi(2))
            .sqrt();
            assert!(
                diff > 1e-4,
                "3D HUD head must animate smoothly on every 16ms frame at 1.5e9ms uptime (frame {idx} froze: diff={diff})"
            );
        }
        for (idx, pair) in ammo_axes.windows(2).enumerate() {
            let diff = ((pair[1][0] - pair[0][0]).powi(2)
                + (pair[1][1] - pair[0][1]).powi(2)
                + (pair[1][2] - pair[0][2]).powi(2))
            .sqrt();
            assert!(
                diff > 1e-4,
                "3D HUD ammo icon must animate smoothly on every 16ms frame at 1.5e9ms uptime (frame {idx} froze: diff={diff})"
            );
        }
    }

    #[test]
    fn hud_draws_demo_recording_banner_when_recording_active() {
        let mut spy_idle = RecordingRefExport::new();
        let assets_idle = HudAssets::register(&mut spy_idle);
        let idle_snap = HudSnapshot {
            draw_status: false,
            crosshair_mode: CrosshairMode::Hidden,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy_idle, &assets_idle, &idle_snap, 640, 480, 1_000);
        let idle_top_banner_pics = spy_idle
            .pics
            .iter()
            .filter(|p| p.shader == assets_idle.bigchars && p.y >= 19.0 && p.y <= 22.0)
            .count();
        assert_eq!(idle_top_banner_pics, 0);

        let mut spy_rec = RecordingRefExport::new();
        let assets_rec = HudAssets::register(&mut spy_rec);
        let rec_snap = HudSnapshot {
            recording_status: Some("RECORDING demo0000.dm_68: 12k".to_owned()),
            ..idle_snap
        };
        draw_hud(&mut spy_rec, &assets_rec, &rec_snap, 640, 480, 1_000);
        // 29 chars - 2 spaces = 27 visible glyphs, drawn twice (shadow + foreground) = 54 pics.
        assert_eq!(spy_rec.pics.len(), spy_idle.pics.len() + 54);
        let banner_pics = spy_rec
            .pics
            .iter()
            .filter(|p| p.shader == assets_rec.bigchars && p.y >= 19.0 && p.y <= 22.0)
            .count();
        assert_eq!(
            banner_pics, 54,
            "SCR_DrawDemoRecording banner must render centered near y=20"
        );
    }

    #[test]
    fn hud_draws_voip_meter_when_transmitting() {
        let mut spy_idle = RecordingRefExport::new();
        let assets_idle = HudAssets::register(&mut spy_idle);
        let idle_snap = HudSnapshot {
            draw_status: false,
            crosshair_mode: CrosshairMode::Hidden,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy_idle, &assets_idle, &idle_snap, 640, 480, 1_000);
        let idle_meter_pics = spy_idle
            .pics
            .iter()
            .filter(|p| p.shader == assets_idle.bigchars && p.y >= 9.0 && p.y <= 12.0)
            .count();
        assert_eq!(idle_meter_pics, 0, "hidden VoIP meter must draw 0 glyphs");

        let mut spy_active = RecordingRefExport::new();
        let assets_active = HudAssets::register(&mut spy_active);
        let active_snap = HudSnapshot {
            voip_meter: Some(0.5),
            ..idle_snap
        };
        draw_hud(
            &mut spy_active,
            &assets_active,
            &active_snap,
            640,
            480,
            1_000,
        );
        let meter_pics = spy_active
            .pics
            .iter()
            .filter(|p| p.shader == assets_active.bigchars && p.y >= 9.0 && p.y <= 12.0)
            .count();
        // "VoIP: [*****     ]" has 12 non-space chars drawn twice (shadow + foreground) = 24 pics.
        assert_eq!(
            meter_pics, 24,
            "SCR_DrawVoipMeter must draw centered VoIP bar near y=10"
        );
    }

    #[test]
    fn crosshair_name_alpha_curve_matches_cg_draw_crosshair_names() {
        let cases = [
            (0, 0, None),
            (0, 500, None),
            (-10, 500, None),
            (1_000, 999, None),
            (1_000, 1_000, Some(0.5)),
            (1_000, 1_500, Some(0.5)),
            (1_000, 1_800, Some(0.5)),
            (1_000, 1_900, Some(0.25)),
            (1_000, 2_000, None),
            (1_000, 2_500, None),
        ];
        for (last_seen_ms, now_ms, expected) in cases {
            let actual = compute_crosshair_name_alpha(last_seen_ms, now_ms);
            match (actual, expected) {
                (Some(got), Some(exp)) => assert!(
                    (got - exp).abs() < 1e-4,
                    "alpha mismatch for last_seen={last_seen_ms}, now={now_ms}: got {got}, expected {exp}"
                ),
                (None, None) => {}
                _ => panic!(
                    "alpha presence mismatch for last_seen={last_seen_ms}, now={now_ms}: got {actual:?}, expected {expected:?}"
                ),
            }
        }
    }

    #[test]
    fn crosshair_name_renders_centered_at_y170_with_color_codes_and_hides_when_suppressed() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let base_snap = HudSnapshot {
            draw_status: false,
            score1: SCORE_NOT_PRESENT,
            score2: SCORE_NOT_PRESENT,
            fraglimit: 0,
            crosshair_mode: CrosshairMode::HealthColored,
            scoreboard_state: HudScoreboardState::Closed,
            crosshair_target: Some(("^1Orbb^7!".to_owned(), 0.5)),
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &base_snap, 640, 480, 1_000);

        let fg_glyphs: Vec<&RecordedPic> = spy
            .pics
            .iter()
            .filter(|p| p.shader == assets.bigchars && (p.y - 170.0).abs() < 1e-3)
            .collect();
        assert_eq!(
            fg_glyphs.len(),
            5,
            "expected 5 visible bigchars glyphs for '^1Orbb^7!' at y=170"
        );
        // Centered: visible width = 5 * 16 = 80 -> start x = 320 - 40 = 280.
        assert!(
            (fg_glyphs[0].x - 280.0).abs() < 1e-3
                && (fg_glyphs[0].w - 16.0).abs() < 1e-3
                && (fg_glyphs[0].h - 16.0).abs() < 1e-3,
            "crosshair name must center 16x16 bigchars at (280, 170), got {:?}",
            fg_glyphs[0]
        );
        for glyph in &fg_glyphs[..4] {
            assert_eq!(
                glyph.color,
                [1.0, 0.0, 0.0, 0.5],
                "^1 glyphs must preserve red RGB and 0.5 alpha"
            );
        }
        assert_eq!(
            fg_glyphs[4].color,
            [1.0, 1.0, 1.0, 0.5],
            "^7 glyph must restore white RGB while preserving 0.5 alpha"
        );

        let shadow_glyphs: Vec<&RecordedPic> = spy
            .pics
            .iter()
            .filter(|p| p.shader == assets.bigchars && (p.y - 172.0).abs() < 1e-3)
            .collect();
        assert_eq!(
            shadow_glyphs.len(),
            5,
            "drop shadow must draw 5 glyphs at y=172"
        );
        for glyph in &shadow_glyphs {
            assert_eq!(
                glyph.color,
                [0.0, 0.0, 0.0, 0.5],
                "drop shadow must preserve target alpha 0.5"
            );
        }

        // Hidden when CrosshairMode::Hidden (`cg_drawCrosshair 0`).
        spy.pics.clear();
        let hidden_crosshair = HudSnapshot {
            crosshair_mode: CrosshairMode::Hidden,
            ..base_snap.clone()
        };
        draw_hud(&mut spy, &assets, &hidden_crosshair, 640, 480, 1_000);
        assert!(
            !spy.pics
                .iter()
                .any(|p| p.shader == assets.bigchars && (168.0..=174.0).contains(&p.y)),
            "crosshair target name must be hidden when CrosshairMode::Hidden"
        );

        // Hidden when HudScoreboardState::Open.
        spy.pics.clear();
        let open_scoreboard = HudSnapshot {
            scoreboard_state: HudScoreboardState::Open,
            ..base_snap
        };
        draw_hud(&mut spy, &assets, &open_scoreboard, 640, 480, 1_000);
        assert!(
            !spy.pics
                .iter()
                .any(|p| p.shader == assets.bigchars && (168.0..=174.0).contains(&p.y)),
            "crosshair target name must be hidden when scoreboard is open"
        );
    }
}
