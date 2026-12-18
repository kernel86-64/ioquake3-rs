//! Authentic Quake III Arena 2D HUD (`code/cgame/cg_draw.c` style) rendered
//! entirely through [`ioq3_renderer::RefExport`].
//!
//! Layout coordinates are authored in Quake III's 640x480 virtual space and
//! uniformly scaled so icons, digits, and crosshairs stay crisp and square at
//! any aspect ratio (4:3, 16:9, 21:9, or narrow viewports), while corner
//! overlays anchor to the true viewport edges.

use ioq3_renderer::{QHandle, RefExport};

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
/// Total lifetime of the bottom-left pickup banner in milliseconds (`cg_draw.c`).
pub(crate) const PICKUP_DISPLAY_MS: i32 = 3000;
/// Fade-out duration at the tail end of [`PICKUP_DISPLAY_MS`].
const PICKUP_FADE_MS: i32 = 500;

/// Quake III virtual HUD width (`SCREEN_WIDTH`).
pub(crate) const VIRTUAL_WIDTH: f32 = 640.0;
/// Quake III virtual HUD height (`SCREEN_HEIGHT`).
pub(crate) const VIRTUAL_HEIGHT: f32 = 480.0;

// Classic Quake III `cg_local.h` / `q_shared.h` character and icon sizes.
const CHAR_WIDTH: f32 = 32.0;
const CHAR_HEIGHT: f32 = 48.0;
const BIGCHAR_WIDTH: f32 = 16.0;
const BIGCHAR_HEIGHT: f32 = 16.0;
const STATUS_ICON_SIZE: f32 = 44.0;
const CROSSHAIR_BASE_SIZE: f32 = 24.0;

// Authentic Quake III status bar palette (`cg_draw.c`).
const COLOR_GOLD: [f32; 4] = [1.0, 0.69, 0.0, 1.0];
const COLOR_WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const COLOR_RED: [f32; 4] = [1.0, 0.16, 0.16, 1.0];
const COLOR_RED_PULSE: [f32; 4] = [1.0, 0.36, 0.20, 1.0];
const COLOR_BACKDROP: [f32; 4] = [0.0, 0.0, 0.0, 0.34];
const COLOR_ACCENT_LINE: [f32; 4] = [1.0, 0.69, 0.0, 0.40];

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

/// Shader handles registered once during client startup for 2D HUD drawing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct HudAssets {
    /// Big status bar digit shaders (`0..=9` and `-` at [`STAT_MINUS`]).
    pub(crate) numbers: [QHandle; NUMBER_SHADER_COUNT],
    /// Crosshair shaders `gfx/2d/crosshaira`..`j`.
    pub(crate) crosshairs: [QHandle; CROSSHAIR_COUNT],
    /// Status bar health icon (`icons/iconh_red`).
    pub(crate) health_icon: QHandle,
    /// Status bar armor icon (`icons/iconr_yellow`).
    pub(crate) armor_icon: QHandle,
    /// Per-weapon icons `icons/iconw_*` in standard Q3A slot order `0..9`.
    pub(crate) weapon_icons: [QHandle; WEAPON_COUNT],
    /// Per-weapon ammo icons `icons/icona_*` (gauntlet aliases `iconw_gauntlet`).
    pub(crate) ammo_icons: [QHandle; WEAPON_COUNT],
    /// Out-of-ammo red cross overlay (`icons/noammo`).
    pub(crate) no_ammo_icon: QHandle,
    /// Weapon select highlight frame (`gfx/2d/select`).
    pub(crate) select: QHandle,
    /// Quake III bitmap font atlas (`gfx/2d/bigchars`).
    pub(crate) bigchars: QHandle,
    /// Solid white shader (`white`) used for panels, borders, vignette, and fallback crosshair.
    pub(crate) white: QHandle,
}

impl HudAssets {
    /// Register all Quake III HUD shaders through `renderer` using `register_shader_no_mip`
    /// so every implicit 2D image gets crisp `LIGHTMAP_2D` alpha blending and color modulation.
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        let numbers =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(NUMBER_SHADER_NAMES[idx]));
        let crosshairs =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(CROSSHAIR_SHADER_NAMES[idx]));
        let weapon_icons =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(WEAPON_ICON_NAMES[idx]));
        let ammo_icons =
            std::array::from_fn(|idx| renderer.register_shader_no_mip(AMMO_ICON_NAMES[idx]));

        Self {
            numbers,
            crosshairs,
            health_icon: renderer.register_shader_no_mip("icons/iconh_red"),
            armor_icon: renderer.register_shader_no_mip("icons/iconr_yellow"),
            weapon_icons,
            ammo_icons,
            no_ammo_icon: renderer.register_shader_no_mip("icons/noammo"),
            select: renderer.register_shader_no_mip("gfx/2d/select"),
            bigchars: renderer.register_shader_no_mip("gfx/2d/bigchars"),
            white: renderer.register_shader_no_mip("white"),
        }
    }
}

/// Per-frame gameplay snapshot consumed by [`draw_hud`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HudSnapshot {
    /// Player health (`<= 0` dead, `1..=25` critical red, `26..=99` gold, `>= 100` white).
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
    /// Current player frag/score total.
    pub(crate) score: i32,
    /// Elapsed match time in milliseconds (rendered as `MM:SS`).
    pub(crate) match_time_ms: i32,
    /// Smoothed frames per second.
    pub(crate) fps: f32,
    /// Most recently picked-up item display name, if any.
    pub(crate) pickup_name: Option<String>,
    /// Optional icon slot for the pickup banner (`0..9` weapon, `9` health, `10` armor).
    pub(crate) pickup_icon_slot: Option<usize>,
    /// Timestamp (ms) when the pickup occurred (fades over [`PICKUP_DISPLAY_MS`]).
    pub(crate) pickup_time_ms: i32,
    /// Red screen-edge damage vignette intensity in `0.0..=1.0`.
    pub(crate) damage_flash_alpha: f32,
    /// Crosshair hit/fire confirmation flash intensity in `0.0..=1.0`.
    pub(crate) hit_confirm_alpha: f32,
    /// Optional multi-line center-screen announcement message.
    pub(crate) center_print: Option<String>,
    /// Selected crosshair index (`0..10`, wraps cleanly).
    pub(crate) crosshair_index: usize,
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
            score: 0,
            match_time_ms: 0,
            fps: 60.0,
            pickup_name: None,
            pickup_icon_slot: None,
            pickup_time_ms: 0,
            damage_flash_alpha: 0.0,
            hit_confirm_alpha: 0.0,
            center_print: None,
            crosshair_index: 0,
        }
    }
}

/// Uniform-aspect coordinate mapper from virtual 640x480 space to physical viewport pixels.
#[derive(Clone, Copy, Debug)]
struct HudLayout {
    screen_w: f32,
    screen_h: f32,
    scale: f32,
    center_origin_x: f32,
    center_top_y: f32,
    bottom_y0: f32,
}

impl HudLayout {
    fn from_viewport(width: i32, height: i32) -> Option<Self> {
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
    fn rect_center(&self, vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            self.center_origin_x + vx * self.scale,
            self.center_top_y + vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }

    /// Map a rect anchored `margin_right` virtual units from the true right viewport edge.
    fn rect_top_right(&self, margin_right: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            self.screen_w - (margin_right + vw) * self.scale,
            vy * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }

    /// Map a rect anchored to the true bottom-left viewport corner.
    fn rect_bottom_left(&self, vx: f32, margin_bottom: f32, vw: f32, vh: f32) -> [f32; 4] {
        [
            vx * self.scale,
            self.screen_h - (margin_bottom + vh) * self.scale,
            vw * self.scale,
            vh * self.scale,
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TextShadow {
    DropShadow,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TextColorMode {
    ParseCodes,
    Fixed,
}

#[derive(Clone, Copy, Debug)]
struct TextStyle {
    char_w: f32,
    char_h: f32,
    color: [f32; 4],
    shadow: TextShadow,
    color_mode: TextColorMode,
}

/// Draw the full Quake III Arena 2D HUD for the current frame.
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

    draw_damage_vignette(renderer, assets, &layout, snap.damage_flash_alpha);
    draw_crosshair(renderer, assets, &layout, snap);
    draw_status_bar(renderer, assets, &layout, snap, now_ms);
    draw_weapon_bar(renderer, assets, &layout, snap);
    draw_pickup_banner(renderer, assets, &layout, snap, now_ms);
    draw_upper_right(renderer, assets, &layout, snap);
    draw_center_print(renderer, assets, &layout, snap);

    renderer.set_color(None);
}

fn draw_rect<R: RefExport>(renderer: &mut R, shader: QHandle, rect: [f32; 4], color: [f32; 4]) {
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
    // Subtle full-screen crimson wash + 3 nested edge bands for a smooth vignette pulse.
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

fn draw_crosshair<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    let hit = if snap.hit_confirm_alpha.is_finite() {
        snap.hit_confirm_alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let color = [1.0, 1.0 - 0.80 * hit, 1.0 - 0.85 * hit, 0.90 + 0.10 * hit];
    let size_px = CROSSHAIR_BASE_SIZE * (1.0 + 0.25 * hit) * layout.scale;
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

    // Fallback: crisp procedural 4-arm white crosshair when no crosshair shader is valid.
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

fn draw_status_bar<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    now_ms: i32,
) {
    // Subtle dark backing bar behind Ammo / Health / Armor so digits pop on bright maps.
    draw_rect(
        renderer,
        assets.white,
        layout.rect_center_bottom(48.0, 426.0, 544.0, 54.0),
        COLOR_BACKDROP,
    );
    draw_rect(
        renderer,
        assets.white,
        layout.rect_center_bottom(48.0, 426.0, 544.0, 1.5),
        COLOR_ACCENT_LINE,
    );

    // 1. Left: Ammo (weapon/ammo icon + big colored Q3 digits; yellow/red pulse when low).
    let slot = snap.selected_weapon.min(WEAPON_COUNT - 1);
    let ammo_icon = if slot == 0 {
        assets.weapon_icons[0]
    } else if assets.ammo_icons[slot].is_valid() {
        assets.ammo_icons[slot]
    } else {
        assets.weapon_icons[slot]
    };
    draw_rect(
        renderer,
        ammo_icon,
        layout.rect_center_bottom(60.0, 434.0, STATUS_ICON_SIZE, STATUS_ICON_SIZE),
        COLOR_WHITE,
    );
    if snap.ammo >= 0 {
        let color = ammo_color(snap.ammo, slot, now_ms);
        draw_number_field(renderer, assets, layout, 110.0, 432.0, 3, snap.ammo, color);
    } else {
        let pos = layout.rect_center_bottom(122.0, 446.0, 18.0, 22.0);
        draw_string(
            renderer,
            assets.bigchars,
            "INF",
            pos[0],
            pos[1],
            TextStyle {
                char_w: pos[2],
                char_h: pos[3],
                color: COLOR_GOLD,
                shadow: TextShadow::DropShadow,
                color_mode: TextColorMode::Fixed,
            },
        );
    }

    // 2. Center: Health (health icon + big Q3 digits; white >=100, yellow 26..99, red <=25).
    draw_rect(
        renderer,
        assets.health_icon,
        layout.rect_center_bottom(246.0, 434.0, STATUS_ICON_SIZE, STATUS_ICON_SIZE),
        COLOR_WHITE,
    );
    let h_color = health_color(snap.health, now_ms);
    draw_number_field(
        renderer,
        assets,
        layout,
        296.0,
        432.0,
        3,
        snap.health,
        h_color,
    );

    // 3. Right: Armor (armor icon + big Q3 digits when > 0).
    if snap.armor > 0 {
        draw_rect(
            renderer,
            assets.armor_icon,
            layout.rect_center_bottom(432.0, 434.0, STATUS_ICON_SIZE, STATUS_ICON_SIZE),
            COLOR_WHITE,
        );
        draw_number_field(
            renderer, assets, layout, 482.0, 432.0, 3, snap.armor, COLOR_GOLD,
        );
    }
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
        let rect = layout.rect_center_bottom(cursor_vx, vy, CHAR_WIDTH, CHAR_HEIGHT);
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

/// Health digit color (`cg_draw.c`): white `>= 100`, gold `26..=99`, pulsing red `<= 25`.
pub(crate) fn health_color(health: i32, now_ms: i32) -> [f32; 4] {
    if health >= 100 {
        COLOR_WHITE
    } else if health > 25 {
        COLOR_GOLD
    } else if health > 0 {
        if ((now_ms >> 8) & 1) != 0 {
            COLOR_RED
        } else {
            COLOR_RED_PULSE
        }
    } else {
        COLOR_RED
    }
}

/// Ammo digit color: steady red at `0`, yellow/red pulse when low, gold when healthy.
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

const WEAPON_BAR_SLOT_PITCH: f32 = 38.0;
const WEAPON_BAR_ICON_SIZE: f32 = 28.0;
const WEAPON_BAR_Y: f32 = 370.0;
const WEAPON_BAR_H: f32 = 48.0;
const WEAPON_BAR_ICON_Y: f32 = 375.0;
const WEAPON_BAR_AMMO_Y: f32 = 406.0;

fn draw_weapon_bar<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    let total_w = usize_to_f32(WEAPON_COUNT) * WEAPON_BAR_SLOT_PITCH;
    let start_x = (VIRTUAL_WIDTH - total_w) * 0.5;

    draw_rect(
        renderer,
        assets.white,
        layout.rect_center_bottom(start_x - 6.0, WEAPON_BAR_Y, total_w + 12.0, WEAPON_BAR_H),
        [0.0, 0.0, 0.0, 0.28],
    );

    for slot in 0..WEAPON_COUNT {
        let slot_x = start_x + usize_to_f32(slot) * WEAPON_BAR_SLOT_PITCH;
        draw_weapon_slot(renderer, assets, layout, snap, slot, slot_x);
    }
}

fn draw_weapon_slot<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    slot: usize,
    slot_x: f32,
) {
    let icon_x = slot_x + (WEAPON_BAR_SLOT_PITCH - WEAPON_BAR_ICON_SIZE) * 0.5;
    let owned = (snap.owned_weapons_mask & (1_u16 << slot)) != 0;
    let selected = slot == snap.selected_weapon;
    let slot_ammo = snap.weapon_ammo[slot];

    let icon_tint = if selected {
        COLOR_WHITE
    } else if owned {
        [0.92, 0.92, 0.92, 0.90]
    } else {
        [0.45, 0.45, 0.45, 0.24]
    };
    draw_rect(
        renderer,
        assets.weapon_icons[slot],
        layout.rect_center_bottom(
            icon_x,
            WEAPON_BAR_ICON_Y,
            WEAPON_BAR_ICON_SIZE,
            WEAPON_BAR_ICON_SIZE,
        ),
        icon_tint,
    );

    if owned && slot > 0 && slot_ammo == 0 && assets.no_ammo_icon.is_valid() {
        draw_rect(
            renderer,
            assets.no_ammo_icon,
            layout.rect_center_bottom(
                icon_x,
                WEAPON_BAR_ICON_Y,
                WEAPON_BAR_ICON_SIZE,
                WEAPON_BAR_ICON_SIZE,
            ),
            [1.0, 1.0, 1.0, 0.85],
        );
    }

    if selected {
        let frame_rect = layout.rect_center_bottom(
            icon_x - 3.0,
            WEAPON_BAR_ICON_Y - 3.0,
            WEAPON_BAR_ICON_SIZE + 6.0,
            WEAPON_BAR_ICON_SIZE + 6.0,
        );
        if assets.select.is_valid() {
            draw_rect(renderer, assets.select, frame_rect, COLOR_WHITE);
        } else {
            draw_border_outline(
                renderer,
                assets.white,
                frame_rect,
                1.5 * layout.scale,
                COLOR_GOLD,
            );
        }
    }

    // Small weapon hotkey digit (1..9) in top-left of each slot.
    let key_label = format!("{}", slot + 1);
    let key_rect = layout.rect_center_bottom(slot_x + 2.0, WEAPON_BAR_Y + 2.0, 5.5, 7.5);
    let key_color = if selected {
        COLOR_GOLD
    } else if owned {
        [0.80, 0.80, 0.80, 0.78]
    } else {
        [0.50, 0.50, 0.50, 0.35]
    };
    draw_string(
        renderer,
        assets.bigchars,
        &key_label,
        key_rect[0],
        key_rect[1],
        TextStyle {
            char_w: key_rect[2],
            char_h: key_rect[3],
            color: key_color,
            shadow: TextShadow::None,
            color_mode: TextColorMode::Fixed,
        },
    );

    if owned {
        draw_weapon_slot_ammo(renderer, assets, layout, slot, slot_x, slot_ammo);
    }
}

fn draw_weapon_slot_ammo<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    slot: usize,
    slot_x: f32,
    slot_ammo: i32,
) {
    let (ammo_label, ammo_tint) = if slot == 0 || slot_ammo < 0 {
        ("INF".to_owned(), [0.85, 0.92, 1.0, 0.88])
    } else if slot_ammo == 0 {
        ("0".to_owned(), COLOR_RED)
    } else if slot_ammo <= LOW_AMMO_THRESHOLDS[slot] {
        (format!("{}", slot_ammo.min(999)), COLOR_GOLD)
    } else {
        (format!("{}", slot_ammo.min(999)), [0.95, 0.95, 0.95, 0.92])
    };
    let char_w = 6.0;
    let char_h = 9.0;
    let label_w = usize_to_f32(ammo_label.len()) * char_w;
    let label_vx = slot_x + (WEAPON_BAR_SLOT_PITCH - label_w) * 0.5;
    let label_rect = layout.rect_center_bottom(label_vx, WEAPON_BAR_AMMO_Y, char_w, char_h);
    draw_string(
        renderer,
        assets.bigchars,
        &ammo_label,
        label_rect[0],
        label_rect[1],
        TextStyle {
            char_w: label_rect[2],
            char_h: label_rect[3],
            color: ammo_tint,
            shadow: TextShadow::DropShadow,
            color_mode: TextColorMode::Fixed,
        },
    );
}

/// Compute bottom-left pickup banner fade alpha in `(0.0, 1.0]`, or `None` once expired.
pub(crate) fn pickup_fade_alpha(pickup_time_ms: i32, now_ms: i32) -> Option<f32> {
    let elapsed = now_ms.checked_sub(pickup_time_ms)?;
    if !(0..PICKUP_DISPLAY_MS).contains(&elapsed) {
        return None;
    }
    let remaining = PICKUP_DISPLAY_MS - elapsed;
    let alpha = if remaining < PICKUP_FADE_MS {
        (i32_to_f32(remaining) / i32_to_f32(PICKUP_FADE_MS)).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Some(alpha)
}

/// Format a pickup banner message without duplicating an existing `"Picked up "` prefix.
pub(crate) fn format_pickup_label(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let already_prefixed = trimmed
        .get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("picked up"));
    if already_prefixed {
        Some(trimmed.to_owned())
    } else {
        Some(format!("Picked up {trimmed}"))
    }
}

fn resolve_pickup_icon(assets: &HudAssets, slot: Option<usize>) -> Option<QHandle> {
    let slot = slot?;
    let handle = if slot < WEAPON_COUNT {
        assets.weapon_icons[slot]
    } else if slot == PICKUP_ICON_HEALTH {
        assets.health_icon
    } else if slot == PICKUP_ICON_ARMOR {
        assets.armor_icon
    } else {
        return None;
    };
    handle.is_valid().then_some(handle)
}

fn draw_pickup_banner<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
    now_ms: i32,
) {
    const BANNER_X: f32 = 10.0;
    const MARGIN_BOTTOM: f32 = 112.0;
    const BANNER_H: f32 = 34.0;
    const ICON_SIZE: f32 = 26.0;
    const CHAR_W: f32 = 11.0;
    const CHAR_H: f32 = 14.0;

    let Some(raw_name) = snap.pickup_name.as_deref() else {
        return;
    };
    let Some(label) = format_pickup_label(raw_name) else {
        return;
    };
    let Some(alpha) = pickup_fade_alpha(snap.pickup_time_ms, now_ms) else {
        return;
    };

    let icon = resolve_pickup_icon(assets, snap.pickup_icon_slot);
    let icon_pad = if icon.is_some() { ICON_SIZE + 8.0 } else { 0.0 };
    let text_chars = visible_char_count(&label);
    let banner_w = 14.0 + icon_pad + usize_to_f32(text_chars) * CHAR_W + 10.0;

    let box_rect = layout.rect_bottom_left(BANNER_X, MARGIN_BOTTOM, banner_w, BANNER_H);
    draw_rect(
        renderer,
        assets.white,
        box_rect,
        [0.0, 0.0, 0.0, 0.45 * alpha],
    );

    let accent_rect = layout.rect_bottom_left(BANNER_X, MARGIN_BOTTOM, 3.0, BANNER_H);
    draw_rect(
        renderer,
        assets.white,
        accent_rect,
        [1.0, 0.69, 0.0, 0.92 * alpha],
    );

    if let Some(icon_shader) = icon {
        let icon_rect = layout.rect_bottom_left(
            BANNER_X + 8.0,
            MARGIN_BOTTOM + (BANNER_H - ICON_SIZE) * 0.5,
            ICON_SIZE,
            ICON_SIZE,
        );
        draw_rect(renderer, icon_shader, icon_rect, [1.0, 1.0, 1.0, alpha]);
    }

    let text_rect = layout.rect_bottom_left(
        BANNER_X + 8.0 + icon_pad,
        MARGIN_BOTTOM + (BANNER_H - CHAR_H) * 0.5,
        CHAR_W,
        CHAR_H,
    );
    draw_string(
        renderer,
        assets.bigchars,
        &label,
        text_rect[0],
        text_rect[1],
        TextStyle {
            char_w: text_rect[2],
            char_h: text_rect[3],
            color: [1.0, 1.0, 1.0, alpha],
            shadow: TextShadow::DropShadow,
            color_mode: TextColorMode::ParseCodes,
        },
    );
}

/// Format elapsed match milliseconds into Quake III `MM:SS` text.
pub(crate) fn format_match_time(match_time_ms: i32) -> String {
    let clamped_ms = match_time_ms.max(0);
    let total_secs = clamped_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

fn sanitize_fps(fps: f32) -> i32 {
    if !fps.is_finite() || fps <= 0.0 {
        return 0;
    }
    f32_to_i32_round(fps.clamp(0.0, 9999.0))
}

fn draw_upper_right<R: RefExport>(
    renderer: &mut R,
    assets: &HudAssets,
    layout: &HudLayout,
    snap: &HudSnapshot,
) {
    const MARGIN_R: f32 = 8.0;
    let mut vy = 8.0;

    // 1. Match timer (`MM:SS`).
    let timer_text = format_match_time(snap.match_time_ms);
    let timer_w = usize_to_f32(timer_text.len()) * BIGCHAR_WIDTH;
    let timer_rect = layout.rect_top_right(MARGIN_R, vy, timer_w, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        &timer_text,
        timer_rect[0],
        timer_rect[1],
        TextStyle {
            char_w: BIGCHAR_WIDTH * layout.scale,
            char_h: BIGCHAR_HEIGHT * layout.scale,
            color: COLOR_WHITE,
            shadow: TextShadow::DropShadow,
            color_mode: TextColorMode::Fixed,
        },
    );
    vy += BIGCHAR_HEIGHT + 4.0;

    // 2. FPS counter (`CG_DrawFPS`).
    let fps_text = format!("{}fps", sanitize_fps(snap.fps));
    let fps_w = usize_to_f32(fps_text.len()) * BIGCHAR_WIDTH;
    let fps_rect = layout.rect_top_right(MARGIN_R, vy, fps_w, BIGCHAR_HEIGHT);
    draw_string(
        renderer,
        assets.bigchars,
        &fps_text,
        fps_rect[0],
        fps_rect[1],
        TextStyle {
            char_w: BIGCHAR_WIDTH * layout.scale,
            char_h: BIGCHAR_HEIGHT * layout.scale,
            color: [1.0, 0.95, 0.80, 0.95],
            shadow: TextShadow::DropShadow,
            color_mode: TextColorMode::Fixed,
        },
    );
    vy += BIGCHAR_HEIGHT + 8.0;

    // 3. Score / Frag box (`CG_DrawScores` style).
    let score_text = format!("{:2}", snap.score.clamp(-999, 9999));
    let tag = "FRAGS";
    let tag_glyph_w = 7.0;
    let tag_glyph_h = 10.0;
    let tag_total_w = usize_to_f32(tag.len()) * tag_glyph_w;
    let score_w = usize_to_f32(score_text.len()) * BIGCHAR_WIDTH;
    let box_w = (tag_total_w + 10.0 + score_w + 14.0).max(94.0);
    let box_h = BIGCHAR_HEIGHT + 10.0;

    let box_rect = layout.rect_top_right(MARGIN_R, vy, box_w, box_h);
    draw_rect(renderer, assets.white, box_rect, [0.08, 0.16, 0.46, 0.50]);
    draw_border_outline(
        renderer,
        assets.white,
        box_rect,
        (1.25 * layout.scale).max(1.0),
        [0.45, 0.65, 1.0, 0.65],
    );

    let tag_x = box_rect[0] + 6.0 * layout.scale;
    let tag_y = box_rect[1] + (box_h - tag_glyph_h) * 0.5 * layout.scale;
    draw_string(
        renderer,
        assets.bigchars,
        tag,
        tag_x,
        tag_y,
        TextStyle {
            char_w: tag_glyph_w * layout.scale,
            char_h: tag_glyph_h * layout.scale,
            color: COLOR_GOLD,
            shadow: TextShadow::DropShadow,
            color_mode: TextColorMode::Fixed,
        },
    );

    let score_x = box_rect[0] + box_rect[2] - (score_w + 6.0) * layout.scale;
    let score_y = box_rect[1] + (box_h - BIGCHAR_HEIGHT) * 0.5 * layout.scale;
    draw_string(
        renderer,
        assets.bigchars,
        &score_text,
        score_x,
        score_y,
        TextStyle {
            char_w: BIGCHAR_WIDTH * layout.scale,
            char_h: BIGCHAR_HEIGHT * layout.scale,
            color: COLOR_WHITE,
            shadow: TextShadow::DropShadow,
            color_mode: TextColorMode::Fixed,
        },
    );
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
                    shadow: TextShadow::DropShadow,
                    color_mode: TextColorMode::ParseCodes,
                },
            );
        }
        vy += LINE_STEP;
    }
}

fn visible_char_count(text: &str) -> usize {
    parse_colored(text.as_bytes()).len()
}

fn draw_string<R: RefExport>(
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

    if style.shadow == TextShadow::DropShadow {
        let off_x = (style.char_w * 0.125).max(1.0);
        let off_y = (style.char_h * 0.125).max(1.0);
        renderer.set_color(Some([0.0, 0.0, 0.0, style.color[3] * 0.85]));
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
    reason = "clamped finite FPS value fits cleanly in i32"
)]
fn f32_to_i32_round(value: f32) -> i32 {
    value.round() as i32
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_renderer::gl_state::{GlCall, MockGl};
    use ioq3_renderer::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, Q3Renderer, QHandle, RefDef,
        RefEntity, RefExport, StereoFrame,
    };

    use super::{
        COLOR_GOLD, COLOR_RED, COLOR_WHITE, CROSSHAIR_COUNT, HudAssets, HudSnapshot,
        NUMBER_SHADER_COUNT, PICKUP_DISPLAY_MS, PICKUP_ICON_ARMOR, PICKUP_ICON_HEALTH, STAT_MINUS,
        VIRTUAL_HEIGHT, VIRTUAL_WIDTH, WEAPON_COUNT, ammo_color, draw_hud, format_match_time,
        format_pickup_label, health_color, pickup_fade_alpha,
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

    #[derive(Debug, Default)]
    struct RecordingRefExport {
        next_handle: i32,
        registered: Vec<String>,
        current_color: [f32; 4],
        pics: Vec<RecordedPic>,
        color_resets: usize,
    }

    impl RecordingRefExport {
        fn new() -> Self {
            Self {
                next_handle: 1,
                registered: Vec::new(),
                current_color: [1.0, 1.0, 1.0, 1.0],
                pics: Vec::new(),
                color_resets: 0,
            }
        }
    }

    impl RefExport for RecordingRefExport {
        fn begin_registration(&mut self) -> GlConfig {
            GlConfig::default()
        }

        fn register_model(&mut self, _name: &str) -> QHandle {
            QHandle::INVALID
        }

        fn register_skin(&mut self, _name: &str) -> QHandle {
            QHandle::INVALID
        }

        fn register_shader(&mut self, name: &str) -> QHandle {
            self.register_shader_no_mip(name)
        }

        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            let handle = QHandle::new(self.next_handle);
            self.next_handle += 1;
            self.registered.push(name.to_owned());
            handle
        }

        fn load_world(&mut self, _name: &str) {}
        fn end_registration(&mut self) {}
        fn clear_scene(&mut self) {}
        fn add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}
        fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}

        fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
            None
        }

        fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
        fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {
        }
        fn render_scene(&mut self, _refdef: &RefDef) {}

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

        fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            None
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
            score: 14,
            match_time_ms: 125_000,
            fps: 124.6,
            pickup_name: Some("Rocket Launcher".to_owned()),
            pickup_icon_slot: Some(4),
            pickup_time_ms: 4_000,
            damage_flash_alpha: 0.65,
            hit_confirm_alpha: 0.5,
            center_print: Some("PREPARE TO FIGHT!\n^13... 2... 1...".to_owned()),
            crosshair_index: 2,
        }
    }

    #[test]
    fn hud_renders_full_frame_through_q3_renderer_mock_gl() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);
        let _cfg = renderer.begin_registration();
        let assets = HudAssets::register(&mut renderer);
        renderer.end_registration();

        assert_eq!(
            assets.numbers.len(),
            NUMBER_SHADER_COUNT,
            "number shader table length"
        );
        assert_eq!(
            assets.crosshairs.len(),
            CROSSHAIR_COUNT,
            "crosshair shader table length"
        );
        assert_eq!(
            assets.weapon_icons.len(),
            WEAPON_COUNT,
            "weapon icon table length"
        );
        assert!(
            assets.numbers.iter().all(|h| h.is_valid()),
            "all number shaders must register valid handles"
        );
        assert!(
            assets.crosshairs.iter().all(|h| h.is_valid()),
            "all crosshair shaders must register valid handles"
        );
        assert!(
            assets.weapon_icons.iter().all(|h| h.is_valid()),
            "all weapon icon shaders must register valid handles"
        );
        assert!(
            assets.ammo_icons.iter().all(|h| h.is_valid()),
            "all ammo icon shaders must register valid handles"
        );
        assert!(assets.health_icon.is_valid(), "health icon handle valid");
        assert!(assets.armor_icon.is_valid(), "armor icon handle valid");
        assert!(assets.no_ammo_icon.is_valid(), "no_ammo icon handle valid");
        assert!(assets.select.is_valid(), "select shader handle valid");
        assert!(assets.bigchars.is_valid(), "bigchars shader handle valid");
        assert!(assets.white.is_valid(), "white shader handle valid");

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
                assert!(
                    x.is_finite() && y.is_finite(),
                    "all HUD vertex coordinates must be finite"
                );
                assert!(
                    (-16.0..=1296.0).contains(&x) && (-16.0..=736.0).contains(&y),
                    "HUD quad vertex ({x}, {y}) fell outside 1280x720 viewport"
                );
            }
        }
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
                "crosshair must remain square at {width}x{height}: {}x{}",
                crosshair.w,
                crosshair.h
            );
            let center_x = crosshair.x + crosshair.w * 0.5;
            let center_y = crosshair.y + crosshair.h * 0.5;
            let half_width = f32::from(u16::try_from(width).expect("width u16")) * 0.5;
            let half_height = f32::from(u16::try_from(height).expect("height u16")) * 0.5;
            assert!(
                (center_x - half_width).abs() < 1e-3 && (center_y - half_height).abs() < 1e-3,
                "crosshair not centered at {width}x{height}: ({center_x}, {center_y})"
            );

            // Weapon icons stay square.
            let rocket_icon = spy
                .pics
                .iter()
                .find(|pic| pic.shader == assets.weapon_icons[4])
                .expect("rocket weapon icon drawn");
            assert!(
                (rocket_icon.w - rocket_icon.h).abs() < 1e-4,
                "weapon icon must remain square at {width}x{height}"
            );

            // On widescreen 16:9 (1280x720), health icon is inside centered 4:3 band [160, 1120]
            // while top-right text anchors past x = 1120 and bottom-left pickup starts near x = 15.
            if width == 1280 && height == 720 {
                let health_pic = spy
                    .pics
                    .iter()
                    .find(|pic| pic.shader == assets.health_icon)
                    .expect("health icon drawn");
                assert!(
                    health_pic.x > 160.0 && health_pic.x < 1120.0,
                    "status bar health icon should sit in centered 4:3 box, got x={}",
                    health_pic.x
                );
                let max_text_x = spy
                    .pics
                    .iter()
                    .filter(|pic| pic.shader == assets.bigchars)
                    .map(|pic| pic.x + pic.w)
                    .fold(0.0_f32, f32::max);
                assert!(
                    max_text_x > 1240.0,
                    "top-right HUD must anchor near right edge of 1280px screen, got {max_text_x}"
                );
                let pickup_icon = spy
                    .pics
                    .iter()
                    .filter(|pic| pic.shader == assets.weapon_icons[4])
                    .min_by(|a, b| a.x.total_cmp(&b.x))
                    .expect("pickup banner icon drawn");
                assert!(
                    pickup_icon.x < 40.0,
                    "pickup banner must anchor near bottom-left edge, got x={}",
                    pickup_icon.x
                );
            }
            assert!(
                spy.color_resets >= 1,
                "draw_hud must reset renderer color to None before returning"
            );
        }

        // Degenerate viewport dimensions must safely no-op.
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        draw_hud(&mut spy, &assets, &HudSnapshot::default(), 0, 720, 100);
        draw_hud(&mut spy, &assets, &HudSnapshot::default(), 1280, -10, 100);
        assert!(
            spy.pics.is_empty(),
            "zero or negative viewport dimensions must not emit draws"
        );
        assert!(
            (VIRTUAL_WIDTH - 640.0).abs() < 1e-4 && (VIRTUAL_HEIGHT - 480.0).abs() < 1e-4,
            "virtual Q3 resolution constants must be 640x480"
        );
    }

    #[test]
    fn health_armor_ammo_colors_and_conditional_visibility() {
        assert_eq!(health_color(150, 0), COLOR_WHITE, "health >= 100 is white");
        assert_eq!(health_color(100, 0), COLOR_WHITE, "health == 100 is white");
        assert_eq!(health_color(99, 0), COLOR_GOLD, "health 99 is gold");
        assert_eq!(health_color(26, 0), COLOR_GOLD, "health 26 is gold");
        let low_a = health_color(25, 0);
        let low_b = health_color(25, 256);
        assert!(
            low_a[0] > 0.9 && low_a[1] < 0.4 && low_a[2] < 0.3,
            "health <= 25 must be red"
        );
        assert_ne!(low_a, low_b, "low health should pulse over time");
        assert_eq!(health_color(0, 0), COLOR_RED, "dead health is steady red");

        assert_eq!(ammo_color(50, 4, 0), COLOR_GOLD, "healthy ammo is gold");
        assert_eq!(ammo_color(0, 4, 0), COLOR_RED, "zero ammo is steady red");
        assert_ne!(
            ammo_color(3, 4, 0),
            ammo_color(3, 4, 256),
            "low ammo must pulse between yellow and red"
        );

        // Armor == 0 hides armor icon; ammo == -1 (gauntlet) omits minus_32b digit.
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            health: -5,
            armor: 0,
            ammo: -1,
            selected_weapon: 0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1000);
        assert!(
            !spy.pics.iter().any(|pic| pic.shader == assets.armor_icon),
            "armor icon must be hidden when armor == 0"
        );
        let minus_pics: Vec<&RecordedPic> = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.numbers[STAT_MINUS])
            .collect();
        assert_eq!(
            minus_pics.len(),
            1,
            "only negative health (-5) should emit minus_32b, not infinite gauntlet ammo (-1)"
        );
        assert!(
            minus_pics[0].x > 250.0,
            "minus_32b should appear in centered health readout, got x={}",
            minus_pics[0].x
        );
    }

    #[test]
    fn weapon_bar_shows_selection_and_no_ammo_overlay() {
        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            selected_weapon: 6, // railgun
            owned_weapons_mask: (1 << 0) | (1 << 2) | (1 << 6),
            weapon_ammo: [-1, 0, 0, 0, 0, 0, 8, 0, 0],
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1000);

        for (slot, &icon) in assets.weapon_icons.iter().enumerate() {
            assert!(
                spy.pics.iter().any(|pic| pic.shader == icon),
                "weapon slot {slot} icon must be drawn"
            );
        }
        assert!(
            spy.pics.iter().any(|pic| pic.shader == assets.select),
            "select highlight frame must be drawn around selected weapon"
        );
        let no_ammo_count = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.no_ammo_icon)
            .count();
        assert_eq!(
            no_ammo_count, 1,
            "only owned weapon slot 2 (shotgun with 0 ammo) should show no_ammo overlay"
        );
    }

    #[test]
    fn crosshair_wraps_flashes_and_falls_back_when_invalid() {
        let mut spy = RecordingRefExport::new();
        let mut assets = HudAssets::register(&mut spy);

        let mut snap = HudSnapshot {
            crosshair_index: CROSSHAIR_COUNT + 3,
            hit_confirm_alpha: 1.0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1000);
        let flashed = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.crosshairs[3])
            .expect("wrapped crosshair index 13 must draw crosshaird (3)");
        assert!(
            flashed.color[0] > 0.95 && flashed.color[1] < 0.3,
            "hit_confirm_alpha == 1.0 must tint crosshair red/orange"
        );

        // Invalidate crosshaira handle to test fallback crisp white crosshair.
        spy.pics.clear();
        assets.crosshairs[0] = QHandle::INVALID;
        snap.crosshair_index = 0;
        snap.hit_confirm_alpha = 0.0;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1000);
        let center_white_quads = spy
            .pics
            .iter()
            .filter(|pic| {
                pic.shader == assets.white
                    && (pic.x - 320.0).abs() < 25.0
                    && (pic.y - 240.0).abs() < 25.0
            })
            .count();
        assert!(
            center_white_quads >= 4,
            "invalid crosshair handle must fall back to white crosshair quads, got {center_white_quads}"
        );
    }

    #[test]
    fn pickup_banner_fades_over_three_seconds_and_formats_labels() {
        assert_eq!(
            format_pickup_label("Railgun").as_deref(),
            Some("Picked up Railgun"),
            "plain item name gets 'Picked up ' prefix"
        );
        assert_eq!(
            format_pickup_label("Picked up Quad Damage").as_deref(),
            Some("Picked up Quad Damage"),
            "already prefixed label is preserved"
        );
        assert_eq!(
            format_pickup_label("   "),
            None,
            "blank pickup name yields None"
        );

        assert_eq!(
            pickup_fade_alpha(1_000, 1_500),
            Some(1.0),
            "banner stays full alpha during first 2.5s"
        );
        let tail =
            pickup_fade_alpha(1_000, 1_000 + PICKUP_DISPLAY_MS - 250).expect("tail alpha active");
        assert!(
            (tail - 0.5).abs() < 0.05,
            "banner fades linearly in final 500ms, got {tail}"
        );
        assert_eq!(
            pickup_fade_alpha(1_000, 1_000 + PICKUP_DISPLAY_MS),
            None,
            "banner expires at 3000ms"
        );
        assert_eq!(
            pickup_fade_alpha(2_000, 1_000),
            None,
            "future pickup timestamp draws nothing"
        );

        // Verify virtual health/armor pickup slots resolve cleanly.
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
        assert!(
            spy.pics.iter().any(|pic| pic.shader == assets.armor_icon),
            "PICKUP_ICON_ARMOR slot must render armor icon in pickup banner"
        );

        let mut spy_health = RecordingRefExport::new();
        let assets_h = HudAssets::register(&mut spy_health);
        let snap_h = HudSnapshot {
            pickup_name: Some("50 Health".to_owned()),
            pickup_icon_slot: Some(PICKUP_ICON_HEALTH),
            pickup_time_ms: 1_000,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy_health, &assets_h, &snap_h, 640, 480, 1_200);
        let health_icon_draws = spy_health
            .pics
            .iter()
            .filter(|pic| pic.shader == assets_h.health_icon)
            .count();
        assert_eq!(
            health_icon_draws, 2,
            "health icon should appear in both status bar and pickup banner"
        );
    }

    #[test]
    fn match_timer_formatting_and_damage_vignette() {
        assert_eq!(
            format_match_time(-500),
            "00:00",
            "negative time clamps to 0"
        );
        assert_eq!(format_match_time(0), "00:00", "zero time");
        assert_eq!(format_match_time(5_900), "00:05", "five seconds");
        assert_eq!(format_match_time(65_000), "01:05", "one minute five");
        assert_eq!(format_match_time(3_661_000), "61:01", "over an hour");

        let mut spy = RecordingRefExport::new();
        let assets = HudAssets::register(&mut spy);
        let mut snap = HudSnapshot {
            damage_flash_alpha: 0.0,
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1000);
        let red_no_dmg = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.white && pic.color[0] > 0.7 && pic.color[1] < 0.1)
            .count();
        assert_eq!(
            red_no_dmg, 0,
            "zero damage_flash_alpha must emit no red vignette quads"
        );

        spy.pics.clear();
        snap.damage_flash_alpha = 0.8;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1000);
        let red_with_dmg = spy
            .pics
            .iter()
            .filter(|pic| pic.shader == assets.white && pic.color[0] > 0.7 && pic.color[1] < 0.1)
            .count();
        assert!(
            red_with_dmg >= 12,
            "damage vignette should emit red wash + 3 edge border rings, got {red_with_dmg}"
        );
    }

    #[test]
    fn asset_real_pak_set_registers_and_renders_all_q3a_hud_shaders() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!(
                "skipping asset_real_pak_set_registers_and_renders_all_q3a_hud_shaders: {DEFAULT_BASEDIR} missing"
            );
            return;
        }
        let paks = Arc::new(PakSet::open(basedir).expect("open real Q3A PakSet"));
        let mut renderer =
            Q3Renderer::from_pak_set(MockGl::new(), paks, 1280, 720).expect("init Q3Renderer");

        let _cfg = renderer.begin_registration();
        let assets = HudAssets::register(&mut renderer);
        renderer.end_registration();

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

        // Render a full HUD frame exercising numbers, crosshair, weapon icons, select, bigchars, white.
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
    fn status_bar_plasma_icon_center_print_and_fallbacks() {
        let mut spy = RecordingRefExport::new();
        let mut assets = HudAssets::register(&mut spy);
        let snap = HudSnapshot {
            health: 60,
            armor: 50,
            ammo: 35,
            selected_weapon: 7, // plasma
            owned_weapons_mask: 1 << 7,
            weapon_ammo: [-1, 0, 0, 0, 0, 0, 0, 35, 0],
            center_print: Some("^1FIGHT!".to_owned()),
            ..HudSnapshot::default()
        };
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);

        // Plasma status bar uses icons/icona_plasma.
        assert!(
            spy.pics
                .iter()
                .any(|pic| pic.shader == assets.ammo_icons[7]),
            "plasma selection must draw icons/icona_plasma in status bar"
        );
        // Health 60 renders digits '6' and '0' in Q3 gold.
        let health_six = spy
            .pics
            .iter()
            .find(|pic| pic.shader == assets.numbers[6] && pic.x > 250.0)
            .expect("health digit 6 drawn");
        assert_eq!(
            health_six.color, COLOR_GOLD,
            "health 60 must render in gold"
        );
        // Center print "^1FIGHT!" emits red glyphs centered near x = 320 in upper half.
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
        assert_eq!(
            red_center_glyphs.len(),
            6,
            "^1FIGHT! should draw 6 red center-print glyphs"
        );
        let min_x = red_center_glyphs
            .iter()
            .map(|p| p.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = red_center_glyphs
            .iter()
            .map(|p| p.x + p.w)
            .fold(0.0_f32, f32::max);
        let center_x = f32::midpoint(min_x, max_x);
        assert!(
            (center_x - 320.0).abs() < 1.0,
            "center print must be horizontally centered at 320, got {center_x}"
        );

        // Invalidate number shader 0 and select shader to exercise fallback paths cleanly.
        spy.pics.clear();
        assets.numbers[0] = QHandle::INVALID;
        assets.select = QHandle::INVALID;
        draw_hud(&mut spy, &assets, &snap, 640, 480, 1_000);
        assert!(
            !spy.pics.is_empty(),
            "HUD must still render cleanly with fallback number and select paths"
        );
    }
}
