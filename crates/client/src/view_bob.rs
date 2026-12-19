//! Authentic Quake III Arena FOV calculation and first-person weapon viewmodel
//! positioning, orientation, animation, and barrel spin (`cg_view.c`, `cg_weapons.c`,
//! `cg_ents.c`).

use std::f32::consts::PI;

use ioq3_cgame::cg_ents::position_rotated_entity_on_tag;
use ioq3_cgame::cg_view::{
    CgCollisionWorld, DEFAULT_FOV, FovResult, FovScaling, MAX_FOV, MIN_FOV, PM_NORMAL, ViewConfig,
    ViewRect, calc_fov,
};
use ioq3_cgame::cg_weapons::{apply_view_weapon_offset, calculate_weapon_position};
use ioq3_game::bg_public::{PW_BATTLESUIT, PW_INVIS, PW_QUAD, PW_REGEN};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{angle_mod, angles_to_axis, matrix_multiply, vector_ma};
use ioq3_renderer::{
    Orientation, QHandle, RF_DEPTHHACK, RF_FIRST_PERSON, RF_MINLIGHT, RefEntity, RefEntityType,
    RefExport,
};

use crate::weapon_select::{
    DEFAULT_WEAPON_SLOT, FALLBACK_HAND_MODEL, WEAPON_SLOT_COUNT, barrel_model_for_slot,
    hand_model_for_slot, model_for_slot,
};
use crate::weapons::WeaponSlot;

/// Machinegun / Gauntlet / BFG barrel spin rate in degrees per millisecond (`SPIN_SPEED`).
const BARREL_SPIN_SPEED: f32 = 0.9;
/// Barrel spin-down coast duration in milliseconds (`COAST_TIME`).
const BARREL_COAST_TIME_MS: i32 = 1_000;
/// Hand attack animation frame count (`TORSO_ATTACK` in `animation.cfg`: frames 1..=6).
const HAND_ATTACK_FRAMES: i32 = 6;
/// Hand attack frame duration in milliseconds (15 fps -> 66.67 ms/frame).
const HAND_ATTACK_FRAME_MS: f32 = 1000.0 / 15.0;
/// First hand raise frame (`TORSO_RAISE` mapped via `CG_MapTorsoToWeaponFrame`: frames 11..=15).
const HAND_RAISE_FIRST_FRAME: i32 = 11;
/// Number of hand raise frames (`11..=15` -> `0`).
const HAND_RAISE_FRAMES: i32 = 5;
/// Hand raise frame duration in milliseconds (20 fps -> 50 ms/frame, 250 ms total).
const HAND_RAISE_FRAME_MS: f32 = 50.0;
/// Fallback Z drop offset when no `*_hand.md3` tag carrier is loaded.
const FALLBACK_RAISE_DROP_Z: f32 = -6.0;
/// Railgun core glow recharge window in milliseconds (`CG_AddPlayerWeapon`).
const RAILGUN_REFIRE_MS: i32 = 1_500;
/// Base railgun entity glow RGBA matching `weapons.rs`.
const RAIL_GLOW_RGB: [f32; 3] = [0.25, 0.80, 1.0];

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "matches C integer millisecond and bob-cycle float conversions"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "clamped frame index fits comfortably in i32"
)]
const fn f32_to_i32_floor(value: f32) -> i32 {
    value.floor() as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "color channel is clamped to 0.0..=255.0 before narrowing to u8"
)]
fn float_to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Whether the weapon trigger is currently held (`EF_FIRING` in `cg_weapons.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum FireTrigger {
    #[default]
    Idle,
    Firing,
}

/// First-person view weapon display mode (`cg_drawGun` in `cg_weapons.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum DrawGunMode {
    /// `cg_drawGun 0`: hide weapon viewmodel (lightning beam still renders from `vieworg - 8*up`).
    Hidden,
    /// `cg_drawGun 1`: authentic right-handed placement (default).
    #[default]
    Right,
    /// `cg_drawGun 2`: mirrored left-handed lateral offset.
    Left,
    /// `cg_drawGun 3`: centered lateral offset.
    Center,
}

impl DrawGunMode {
    /// Parse a `cg_drawGun` integer cvar value.
    pub(crate) const fn from_cvar(value: i32) -> Self {
        match value {
            0 => Self::Hidden,
            2 => Self::Left,
            3 => Self::Center,
            _ => Self::Right,
        }
    }
}

/// Compute horizontal and vertical FOV pair `(fov_x, fov_y)` using authentic Quake III
/// `CG_CalcFov` math with 4:3-reference Hor+ widescreen scaling (`FovScaling::Reference4x3`).
///
/// - At 4:3 (`640x480`) with `cg_fov = 90`: `fov_x = 90.0`, `fov_y = 73.74` (exact vanilla Q3A).
/// - At 16:9 (`1280x720`) with `cg_fov = 90`: `fov_x = 106.26`, `fov_y = 73.74` (Hor+ widescreen,
///   preserving vertical FOV and exact pixel aspect ratio so neither world nor weapon zooms in).
#[cfg(test)]
pub(crate) fn calc_fov_xy(cg_fov_deg: f32, width: i32, height: i32) -> (f32, f32) {
    let result = calc_fov_in_world(cg_fov_deg, width, height, None, [0.0; 3], 0);
    (result.fov_x, result.fov_y)
}

/// Full `CG_CalcFov` evaluation including underwater sinusoidal warp when `clip_map` is present.
pub(crate) fn calc_fov_in_world(
    cg_fov_deg: f32,
    width: i32,
    height: i32,
    clip_map: Option<&ClipMap>,
    view_org: [f32; 3],
    time_ms: i32,
) -> FovResult {
    let base_fov = if cg_fov_deg.is_finite() {
        cg_fov_deg.clamp(MIN_FOV, MAX_FOV)
    } else {
        DEFAULT_FOV
    };
    let config = ViewConfig {
        fov: base_fov,
        fov_scaling: FovScaling::Reference4x3,
        ..ViewConfig::default()
    };
    let vrect = ViewRect {
        x: 0,
        y: 0,
        width: width.max(1),
        height: height.max(1),
    };
    let world = CgCollisionWorld {
        clip_map,
        solid_entities: &[],
    };
    calc_fov(&config, PM_NORMAL, &vrect, &world, view_org, time_ms)
}

/// Walk-bob parameters extracted from `PlayerState` (`CG_CalcViewValues` in `cg_view.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BobMetrics {
    /// Stride parity bit (`(ps.bob_cycle & 128) >> 7`).
    pub(crate) bob_cycle: i32,
    /// Sine wave phase within the current stride (`|sin((bob_cycle & 127) / 127 * PI)|`).
    pub(crate) bob_frac_sin: f32,
    /// Horizontal movement speed in Quake units/second (`hypot(vx, vy)`).
    pub(crate) xyspeed: f32,
}

/// Extract authentic `cg.bobcycle`, `cg.bobfracsin`, and `cg.xyspeed` from `ps`.
pub(crate) fn bob_metrics_from_ps(ps: &PlayerState) -> BobMetrics {
    let bob_cycle = (ps.bob_cycle & 128) >> 7;
    let phase = i32_to_f32(ps.bob_cycle & 127) / 127.0_f32 * PI;
    let bob_frac_sin = phase.sin().abs();
    let xyspeed = ps.velocity[0].hypot(ps.velocity[1]);
    BobMetrics {
        bob_cycle,
        bob_frac_sin,
        xyspeed,
    }
}

/// Registered MD3 handles for one weapon slot (`CG_RegisterWeapon`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct WeaponSlotModels {
    /// Main `<weapon>.md3` mesh attached to `hand`'s `tag_weapon`.
    pub(crate) weapon: QHandle,
    /// Invisible `<weapon>_hand.md3` tag carrier (falls back to `shotgun_hand.md3`).
    pub(crate) hand: QHandle,
    /// Optional spinning `<weapon>_barrel.md3` attached to `gun`'s `tag_barrel`.
    pub(crate) barrel: QHandle,
}

/// Authentic blue RGB color emitted by Quad Damage dynamic lights (`CG_PlayerPowerups`).
pub(crate) const QUAD_DLIGHT_RGB: [f32; 3] = [0.2, 0.2, 1.0];

/// Registered Quake III Arena powerup overlay shaders (`CG_RegisterGraphics` in `cg_main.c`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct PowerupShaders {
    /// Third-person Quad Damage blue shell overlay (`powerups/quad`).
    pub(crate) quad: QHandle,
    /// First-person / weapon Quad Damage blue overlay (`powerups/quadWeapon`).
    pub(crate) quad_weapon: QHandle,
    /// Third-person Battle Suit gold shell overlay (`powerups/battleSuit`).
    pub(crate) battle_suit: QHandle,
    /// First-person / weapon Battle Suit overlay (`powerups/battleWeapon`).
    pub(crate) battle_weapon: QHandle,
    /// Invisibility translucent replacement shader (`powerups/invisibility`).
    pub(crate) invis: QHandle,
    /// Regeneration pulse overlay (`powerups/regen`).
    pub(crate) regen: QHandle,
}

impl PowerupShaders {
    /// Register all authentic Quake III Arena powerup shell and weapon shaders via `renderer`.
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        Self {
            quad: renderer.register_shader("powerups/quad"),
            quad_weapon: renderer.register_shader("powerups/quadWeapon"),
            battle_suit: renderer.register_shader("powerups/battleSuit"),
            battle_weapon: renderer.register_shader("powerups/battleWeapon"),
            invis: renderer.register_shader("powerups/invisibility"),
            regen: renderer.register_shader("powerups/regen"),
        }
    }
}

/// Converts active `PlayerState::powerups` timers at `now_ms` into the entity-state bitmask
/// (`1 << PW_*`) used by `CG_AddWeaponWithPowerups` and `CG_AddRefEntityWithPowerups`.
pub(crate) fn powerups_bitmask_from_ps(ps: &PlayerState, now_ms: i32) -> i32 {
    let mut mask = 0_i32;
    for (slot, &until) in ps.powerups.iter().enumerate() {
        if until > now_ms {
            mask |= 1_i32 << slot;
        }
    }
    mask
}

/// Deterministic authentic Quad Damage dlight radius matching `200 + (rand() & 31)` in
/// `CG_PlayerPowerups` (`code/cgame/cg_players.c`), flickering between `200.0` and `231.0`.
pub(crate) fn quad_dlight_intensity(now_ms: i32) -> f32 {
    let hash = now_ms.wrapping_mul(1_103_515_245).wrapping_add(12_345);
    let jitter = (hash >> 16) & 31;
    200.0 + i32_to_f32(jitter)
}

/// Emit player powerup dynamic lights (`CG_PlayerPowerups`): Quad Damage radiates a bright
/// flickering blue dynamic light (`200..=231`, RGB `[0.2, 0.2, 1.0]`) lighting nearby walls.
pub(crate) fn submit_player_powerup_dlight<R: RefExport>(
    renderer: &mut R,
    origin: [f32; 3],
    powerups_mask: i32,
    now_ms: i32,
) {
    if (powerups_mask & (1_i32 << PW_QUAD)) != 0 {
        renderer.add_light_to_scene(origin, quad_dlight_intensity(now_ms), QUAD_DLIGHT_RGB);
    }
}

/// Authentic `CG_AddWeaponWithPowerups` (`code/cgame/cg_weapons.c`): submits the weapon entity
/// with Invisibility replacement or Battle Suit / Quad Damage additive shell overlays.
pub(crate) fn add_weapon_with_powerups<R: RefExport>(
    renderer: &mut R,
    gun: &RefEntity,
    powerups_mask: i32,
    shaders: &PowerupShaders,
) {
    if (powerups_mask & (1_i32 << PW_INVIS)) != 0 && shaders.invis.is_valid() {
        let mut invis_gun = *gun;
        invis_gun.custom_shader = shaders.invis;
        renderer.add_ref_entity_to_scene(&invis_gun);
        return;
    }

    renderer.add_ref_entity_to_scene(gun);

    if (powerups_mask & (1_i32 << PW_BATTLESUIT)) != 0 {
        let shader = if shaders.battle_weapon.is_valid() {
            shaders.battle_weapon
        } else {
            shaders.battle_suit
        };
        if shader.is_valid() {
            let mut battle_gun = *gun;
            battle_gun.custom_shader = shader;
            renderer.add_ref_entity_to_scene(&battle_gun);
        }
    }

    if (powerups_mask & (1_i32 << PW_QUAD)) != 0 {
        let shader = if shaders.quad_weapon.is_valid() {
            shaders.quad_weapon
        } else {
            shaders.quad
        };
        if shader.is_valid() {
            let mut quad_gun = *gun;
            quad_gun.custom_shader = shader;
            renderer.add_ref_entity_to_scene(&quad_gun);
        }
    }
}

/// Authentic `CG_AddRefEntityWithPowerups` (`code/cgame/cg_players.c`): submits a third-person
/// player/bot body part with Invisibility replacement or Quad / Regen / Battle Suit shell passes.
pub(crate) fn add_ref_entity_with_powerups<R: RefExport>(
    renderer: &mut R,
    ent: &RefEntity,
    powerups_mask: i32,
    shaders: &PowerupShaders,
    now_ms: i32,
) {
    if (powerups_mask & (1_i32 << PW_INVIS)) != 0 && shaders.invis.is_valid() {
        let mut invis_ent = *ent;
        invis_ent.custom_shader = shaders.invis;
        renderer.add_ref_entity_to_scene(&invis_ent);
        return;
    }

    renderer.add_ref_entity_to_scene(ent);

    if (powerups_mask & (1_i32 << PW_QUAD)) != 0 && shaders.quad.is_valid() {
        let mut quad_ent = *ent;
        quad_ent.custom_shader = shaders.quad;
        renderer.add_ref_entity_to_scene(&quad_ent);
    }

    if (powerups_mask & (1_i32 << PW_REGEN)) != 0
        && ((now_ms / 100) % 10) == 1
        && shaders.regen.is_valid()
    {
        let mut regen_ent = *ent;
        regen_ent.custom_shader = shaders.regen;
        renderer.add_ref_entity_to_scene(&regen_ent);
    }

    if (powerups_mask & (1_i32 << PW_BATTLESUIT)) != 0 && shaders.battle_suit.is_valid() {
        let mut battle_ent = *ent;
        battle_ent.custom_shader = shaders.battle_suit;
        renderer.add_ref_entity_to_scene(&battle_ent);
    }
}

/// Registered viewmodel MD3 handles for all 9 weapon slots and powerup overlay shaders.
#[derive(Clone, Debug)]
pub(crate) struct ViewWeaponModels {
    slots: [WeaponSlotModels; WEAPON_SLOT_COUNT],
    powerup_shaders: PowerupShaders,
}

impl ViewWeaponModels {
    /// Register `<weapon>.md3`, `<weapon>_hand.md3` (with `shotgun_hand.md3` fallback),
    /// optional `<weapon>_barrel.md3` for all 9 weapon slots (`CG_RegisterWeapon`), and
    /// powerup weapon overlay shaders (`powerups/quadWeapon`, `powerups/battleWeapon`, ...).
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        let fallback_hand = renderer.register_model(FALLBACK_HAND_MODEL);
        let slots = std::array::from_fn(|slot| {
            let weapon = renderer.register_model(model_for_slot(slot));
            let registered_hand = renderer.register_model(hand_model_for_slot(slot));
            let hand = if registered_hand.is_valid() {
                registered_hand
            } else {
                fallback_hand
            };
            let barrel = renderer.register_model(barrel_model_for_slot(slot));
            WeaponSlotModels {
                weapon,
                hand,
                barrel,
            }
        });
        let powerup_shaders = PowerupShaders::register(renderer);
        Self {
            slots,
            powerup_shaders,
        }
    }

    /// Look up registered handles for `slot`, falling back to [`DEFAULT_WEAPON_SLOT`].
    pub(crate) fn for_slot(&self, slot: usize) -> WeaponSlotModels {
        self.slots
            .get(slot)
            .copied()
            .unwrap_or(self.slots[DEFAULT_WEAPON_SLOT])
    }

    /// Registered powerup overlay shader handles.
    #[cfg(test)]
    pub(crate) const fn powerup_shaders(&self) -> PowerupShaders {
        self.powerup_shaders
    }
}

/// Interpolated MD3 hand animation frame pair (`hand.oldframe`, `hand.frame`, `hand.backlerp`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HandFrameLerp {
    pub(crate) old_frame: i32,
    pub(crate) frame: i32,
    pub(crate) backlerp: f32,
    /// Normalized remaining raise fraction (`0.0` at rest, `1.0` at start of raise) for
    /// untagged fallback positioning.
    pub(crate) raise_frac: f32,
}

impl Default for HandFrameLerp {
    fn default() -> Self {
        Self {
            old_frame: 0,
            frame: 0,
            backlerp: 0.0,
            raise_frac: 0.0,
        }
    }
}

/// Persistent first-person weapon animation state (fire recoil, raise, barrel spin, rail charge).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ViewWeaponAnimState {
    fire_start_ms: Option<i32>,
    switch_start_ms: Option<i32>,
    rail_fire_ms: Option<i32>,
    barrel_time_ms: i32,
    barrel_angle: f32,
    barrel_spinning: bool,
    barrel_active: bool,
}

impl ViewWeaponAnimState {
    /// Create a freshly initialized idle view-weapon animation state.
    pub(crate) const fn new() -> Self {
        Self {
            fire_start_ms: None,
            switch_start_ms: None,
            rail_fire_ms: None,
            barrel_time_ms: 0,
            barrel_angle: 0.0,
            barrel_spinning: false,
            barrel_active: false,
        }
    }

    /// Record a weapon shot at `now_ms`, restarting the `*_hand.md3` attack sequence (frames 1..=6).
    pub(crate) const fn record_fire(&mut self, slot: WeaponSlot, now_ms: i32) {
        self.fire_start_ms = Some(now_ms);
        self.switch_start_ms = None;
        if matches!(slot, WeaponSlot::Railgun) {
            self.rail_fire_ms = Some(now_ms);
        }
    }

    /// Record an interactive weapon switch at `now_ms`, playing the `*_hand.md3` raise sequence.
    pub(crate) const fn record_weapon_switch(&mut self, now_ms: i32) {
        self.switch_start_ms = Some(now_ms);
        self.fire_start_ms = None;
        self.barrel_spinning = false;
        self.barrel_active = false;
    }

    /// Compute the current `(old_frame, frame, backlerp)` for `*_hand.md3` at `now_ms`.
    ///
    /// Matches Quake III's `sarge/animation.cfg` and `CG_MapTorsoToWeaponFrame`:
    /// - Idle: frame `0`
    /// - Attack: frames `1..=6` at 15 fps (`400 ms` total) then back to `0`
    /// - Raise: frames `11..=15` at 20 fps (`250 ms` total) then back to `0`
    pub(crate) fn hand_frames(&self, now_ms: i32) -> HandFrameLerp {
        if let Some(start_ms) = self.switch_start_ms {
            let elapsed_ms = now_ms.saturating_sub(start_ms);
            let total_ms = i32_to_f32(HAND_RAISE_FRAMES) * HAND_RAISE_FRAME_MS;
            if elapsed_ms >= 0 && i32_to_f32(elapsed_ms) < total_ms {
                let pos = i32_to_f32(elapsed_ms) / HAND_RAISE_FRAME_MS;
                let step = f32_to_i32_floor(pos).clamp(0, HAND_RAISE_FRAMES - 1);
                let frac = (pos - i32_to_f32(step)).clamp(0.0, 1.0);
                let old_frame = HAND_RAISE_FIRST_FRAME + step;
                let frame = if step + 1 < HAND_RAISE_FRAMES {
                    old_frame + 1
                } else {
                    0
                };
                return HandFrameLerp {
                    old_frame,
                    frame,
                    backlerp: 1.0 - frac,
                    raise_frac: (1.0 - i32_to_f32(elapsed_ms) / total_ms).clamp(0.0, 1.0),
                };
            }
        }

        if let Some(start_ms) = self.fire_start_ms {
            let elapsed_ms = now_ms.saturating_sub(start_ms);
            let total_ms = i32_to_f32(HAND_ATTACK_FRAMES) * HAND_ATTACK_FRAME_MS;
            if elapsed_ms >= 0 && i32_to_f32(elapsed_ms) < total_ms {
                let pos = i32_to_f32(elapsed_ms) / HAND_ATTACK_FRAME_MS;
                let step = f32_to_i32_floor(pos).clamp(0, HAND_ATTACK_FRAMES - 1);
                let frac = (pos - i32_to_f32(step)).clamp(0.0, 1.0);
                let old_frame = 1 + step;
                let frame = if step + 1 < HAND_ATTACK_FRAMES {
                    old_frame + 1
                } else {
                    0
                };
                return HandFrameLerp {
                    old_frame,
                    frame,
                    backlerp: 1.0 - frac,
                    raise_frac: 0.0,
                };
            }
        }

        HandFrameLerp::default()
    }

    /// Update and return the spinning barrel roll angle in degrees (`CG_MachinegunSpinAngle`).
    pub(crate) fn update_barrel_spin(&mut self, now_ms: i32, trigger: FireTrigger) -> f32 {
        let is_firing = trigger == FireTrigger::Firing;
        if !self.barrel_active {
            if !is_firing {
                return self.barrel_angle;
            }
            self.barrel_active = true;
            self.barrel_spinning = true;
            self.barrel_time_ms = now_ms;
            return self.barrel_angle;
        }

        let delta = now_ms.saturating_sub(self.barrel_time_ms).max(0);
        let angle = if self.barrel_spinning {
            self.barrel_angle + i32_to_f32(delta) * BARREL_SPIN_SPEED
        } else {
            let clamped = delta.min(BARREL_COAST_TIME_MS);
            let coast_frac =
                i32_to_f32(BARREL_COAST_TIME_MS - clamped) / i32_to_f32(BARREL_COAST_TIME_MS);
            let speed = f32::midpoint(BARREL_SPIN_SPEED, coast_frac);
            self.barrel_angle + i32_to_f32(clamped) * speed
        };

        if self.barrel_spinning != is_firing {
            self.barrel_time_ms = now_ms;
            self.barrel_angle = angle_mod(angle);
            self.barrel_spinning = is_firing;
        }

        angle
    }

    /// Railgun entity color modulation matching `CG_AddPlayerWeapon` refire charge.
    pub(crate) fn railgun_shader_rgba(&self, now_ms: i32) -> [u8; 4] {
        let charge = match self.rail_fire_ms {
            Some(fire_ms) if now_ms >= fire_ms && now_ms - fire_ms < RAILGUN_REFIRE_MS => {
                (i32_to_f32(now_ms - fire_ms) / i32_to_f32(RAILGUN_REFIRE_MS)).clamp(0.0, 1.0)
            }
            _ => 1.0,
        };
        [
            float_to_u8(RAIL_GLOW_RGB[0] * charge),
            float_to_u8(RAIL_GLOW_RGB[1] * charge),
            float_to_u8(RAIL_GLOW_RGB[2] * charge),
            255,
        ]
    }
}

/// Inputs required to position and submit the first-person weapon viewmodel (`CG_AddViewWeapon`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewWeaponParams {
    pub(crate) slot: usize,
    pub(crate) view_origin: [f32; 3],
    pub(crate) view_angles: [f32; 3],
    pub(crate) view_axis: [[f32; 3]; 3],
    pub(crate) bob: BobMetrics,
    pub(crate) land_time_ms: i32,
    pub(crate) land_change: f32,
    pub(crate) gun_offset: [f32; 3],
    pub(crate) cg_fov: f32,
    pub(crate) draw_gun: DrawGunMode,
    pub(crate) trigger: FireTrigger,
    pub(crate) powerups_mask: i32,
    pub(crate) now_ms: i32,
}

/// World-space placement of the rendered `<weapon>.md3` entity for attaching `tag_flash`
/// and lightning beams.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewWeaponPose {
    pub(crate) weapon_model: QHandle,
    pub(crate) origin: [f32; 3],
    pub(crate) axis: [[f32; 3]; 3],
}

/// Position a gun entity onto `hand` via `tag_weapon`, respecting `cg_drawGun` right/left/center
/// placement (`CG_AddPlayerWeapon` in `code/cgame/cg_weapons.c`).
fn attach_gun_to_hand(
    gun: &mut RefEntity,
    hand: &RefEntity,
    lerped: Orientation,
    draw_gun: DrawGunMode,
) {
    let mut origin = vector_ma(&hand.origin, lerped.origin[0], &hand.axis[0]);
    match draw_gun {
        DrawGunMode::Left => {
            origin = vector_ma(&origin, -lerped.origin[1], &hand.axis[1]);
        }
        DrawGunMode::Center | DrawGunMode::Hidden => {}
        DrawGunMode::Right => {
            origin = vector_ma(&origin, lerped.origin[1], &hand.axis[1]);
        }
    }
    origin = vector_ma(&origin, lerped.origin[2], &hand.axis[2]);
    gun.origin = origin;
    gun.axis = matrix_multiply(&lerped.axis, &hand.axis);
    gun.backlerp = hand.backlerp;
}

/// Submit the authentic first-person weapon viewmodel (`gun` + optional spinning `barrel`)
/// onto the invisible `*_hand.md3` tag carrier (`CG_AddViewWeapon` + `CG_AddPlayerWeapon`).
///
/// Returns `Some(ViewWeaponPose)` with the world-space transform of `<weapon>.md3` when drawn,
/// or `None` when `cg_drawGun == 0` (`DrawGunMode::Hidden`) or the weapon model is invalid.
pub(crate) fn submit_view_weapon<R: RefExport>(
    renderer: &mut R,
    models: &ViewWeaponModels,
    anim: &mut ViewWeaponAnimState,
    params: &ViewWeaponParams,
) -> Option<ViewWeaponPose> {
    // Emit authentic player powerup dynamic light (blue Quad glow) even if `cg_drawGun == 0`.
    submit_player_powerup_dlight(
        renderer,
        params.view_origin,
        params.powerups_mask,
        params.now_ms,
    );

    if params.draw_gun == DrawGunMode::Hidden {
        return None;
    }
    let slot_models = models.for_slot(params.slot);
    if !slot_models.weapon.is_valid() {
        return None;
    }

    let renderfx = RF_DEPTHHACK | RF_FIRST_PERSON | RF_MINLIGHT;
    let (hand, lerped_tag) =
        build_view_hand_and_tag(renderer, slot_models.hand, anim, params, renderfx);

    // 3. Position `<weapon>.md3` onto `hand` via `tag_weapon` (`CG_AddPlayerWeapon`).
    let shader_rgba = if WeaponSlot::from_index(params.slot) == Some(WeaponSlot::Railgun) {
        anim.railgun_shader_rgba(params.now_ms)
    } else {
        [255, 255, 255, 255]
    };
    let mut gun = RefEntity {
        re_type: RefEntityType::Model,
        h_model: slot_models.weapon,
        renderfx,
        shader_rgba,
        ..RefEntity::default()
    };
    attach_gun_to_hand(
        &mut gun,
        &hand,
        lerped_tag.unwrap_or_default(),
        params.draw_gun,
    );
    gun.oldorigin = gun.origin;
    add_weapon_with_powerups(
        renderer,
        &gun,
        params.powerups_mask,
        &models.powerup_shaders,
    );

    // 4. Optional spinning `<weapon>_barrel.md3` attached to `gun` via `tag_barrel`.
    submit_view_weapon_barrel(
        renderer,
        slot_models,
        &gun,
        renderfx,
        anim,
        params,
        &models.powerup_shaders,
    );

    Some(ViewWeaponPose {
        weapon_model: gun.h_model,
        origin: gun.origin,
        axis: gun.axis,
    })
}

fn build_view_hand_and_tag<R: RefExport>(
    renderer: &R,
    hand_model: QHandle,
    anim: &ViewWeaponAnimState,
    params: &ViewWeaponParams,
    renderfx: i32,
) -> (RefEntity, Option<Orientation>) {
    let weapon_xform = calculate_weapon_position(
        params.view_origin,
        params.view_angles,
        params.bob.bob_cycle,
        params.bob.bob_frac_sin,
        params.bob.xyspeed,
        params.land_time_ms,
        params.land_change,
        params.now_ms,
    );
    let mut hand_origin = apply_view_weapon_offset(
        weapon_xform.origin,
        params.view_axis,
        params.gun_offset,
        params.cg_fov,
    );
    let hand_lerp = anim.hand_frames(params.now_ms);
    let hand_axis = angles_to_axis(&weapon_xform.angles);
    let lerped_tag = hand_model
        .is_valid()
        .then(|| {
            renderer.lerp_tag(
                hand_model,
                hand_lerp.old_frame,
                hand_lerp.frame,
                1.0 - hand_lerp.backlerp,
                "tag_weapon",
            )
        })
        .flatten();
    if lerped_tag.is_none() && hand_lerp.raise_frac > 0.0 {
        hand_origin = vector_ma(
            &hand_origin,
            FALLBACK_RAISE_DROP_Z * hand_lerp.raise_frac,
            &params.view_axis[2],
        );
    }
    let hand = RefEntity {
        re_type: RefEntityType::Model,
        h_model: hand_model,
        origin: hand_origin,
        oldorigin: hand_origin,
        axis: hand_axis,
        frame: hand_lerp.frame,
        oldframe: hand_lerp.old_frame,
        backlerp: hand_lerp.backlerp,
        renderfx,
        ..RefEntity::default()
    };
    (hand, lerped_tag)
}

fn submit_view_weapon_barrel<R: RefExport>(
    renderer: &mut R,
    slot_models: WeaponSlotModels,
    gun: &RefEntity,
    renderfx: i32,
    anim: &mut ViewWeaponAnimState,
    params: &ViewWeaponParams,
    powerup_shaders: &PowerupShaders,
) {
    if !slot_models.barrel.is_valid() {
        return;
    }
    let spin_deg = anim.update_barrel_spin(params.now_ms, params.trigger);
    let mut barrel = RefEntity {
        re_type: RefEntityType::Model,
        h_model: slot_models.barrel,
        axis: angles_to_axis(&[0.0, 0.0, spin_deg]),
        renderfx,
        ..RefEntity::default()
    };
    let _ = position_rotated_entity_on_tag(
        &mut barrel,
        gun,
        slot_models.weapon,
        "tag_barrel",
        renderer,
    );
    barrel.oldorigin = barrel.origin;
    add_weapon_with_powerups(renderer, &barrel, params.powerups_mask, powerup_shaders);
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::q_math::{axis_clear, dot_product, vector_length};
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::model::Md3Model;
    use ioq3_renderer::{Q3Renderer, StereoFrame};

    use super::*;

    #[test]
    fn calc_fov_matches_q3a_4x3_and_preserves_widescreen_aspect() {
        // 4:3 (640x480) with cg_fov = 90 -> exact vanilla Q3A (90.0, 73.73979).
        let (horiz_43, vert_43) = calc_fov_xy(90.0, 640, 480);
        assert!(
            (horiz_43 - 90.0).abs() < 1e-4,
            "4:3 fov_x must equal 90.0, got {horiz_43}"
        );
        let expected_vert = 2.0_f32 * (0.75_f32).atan().to_degrees();
        assert!(
            (vert_43 - expected_vert).abs() < 1e-3,
            "4:3 fov_y must equal {expected_vert}, got {vert_43}"
        );

        // 16:9 (1280x720) with cg_fov = 90 -> Hor+ preserves vertical FOV 73.74 and widens fov_x to 106.26.
        let (horiz_169, vert_169) = calc_fov_xy(90.0, 1280, 720);
        assert!(
            (vert_169 - vert_43).abs() < 1e-3,
            "16:9 vertical FOV must match 4:3 ({vert_43}), got {vert_169}"
        );
        let expected_horiz_169 = 2.0_f32 * (4.0_f32 / 3.0_f32).atan().to_degrees();
        assert!(
            (horiz_169 - expected_horiz_169).abs() < 1e-3,
            "16:9 fov_x must equal {expected_horiz_169}, got {horiz_169}"
        );

        // Aspect ratio invariant: tan(fov_x / 2) / tan(fov_y / 2) == width / height.
        let ratio = (horiz_169 * 0.5).to_radians().tan() / (vert_169 * 0.5).to_radians().tan();
        assert!(
            (ratio - (1280.0 / 720.0)).abs() < 1e-4,
            "tan(fov_x/2)/tan(fov_y/2) must equal 16/9, got {ratio}"
        );

        // Clamping to Q3A CG_CalcFov bounds (1..=160) and non-finite fallback to 90.
        let (horiz_nan, vert_nan) = calc_fov_xy(f32::NAN, 640, 480);
        assert!(
            (horiz_nan - 90.0).abs() < 1e-4 && (vert_nan - expected_vert).abs() < 1e-3,
            "NaN cg_fov must fall back to 90.0"
        );
        let (horiz_hi, _) = calc_fov_xy(250.0, 640, 480);
        assert!(
            (horiz_hi - 160.0).abs() < 1e-3,
            "cg_fov above 160 must clamp to 160, got {horiz_hi}"
        );
    }

    #[test]
    fn calculate_weapon_position_applies_bob_landing_and_idle_drift() {
        let view_org = [100.0, 200.0, 50.0];
        let view_angles = [0.0, 90.0, 0.0];

        // Even vs odd bob cycle inverts roll and yaw bob signs while keeping pitch bob positive.
        let even = calculate_weapon_position(view_org, view_angles, 0, 1.0, 320.0, -1000, 0.0, 0);
        let odd = calculate_weapon_position(view_org, view_angles, 1, 1.0, 320.0, -1000, 0.0, 0);
        assert!(
            (even.angles[2] - 1.6).abs() < 1e-4 && (odd.angles[2] + 1.6).abs() < 1e-4,
            "bob roll must invert on odd cycle: even={}, odd={}",
            even.angles[2],
            odd.angles[2]
        );
        assert!(
            (even.angles[1] - 93.2).abs() < 1e-4 && (odd.angles[1] - 86.8).abs() < 1e-4,
            "bob yaw must invert on odd cycle: even={}, odd={}",
            even.angles[1],
            odd.angles[1]
        );
        assert!(
            (even.angles[0] - 1.6).abs() < 1e-4 && (odd.angles[0] - 1.6).abs() < 1e-4,
            "bob pitch must remain positive on both cycles"
        );

        // Landing deflects weapon Z downward at peak (delta = 150 ms) by land_change * 0.25.
        let landed =
            calculate_weapon_position(view_org, view_angles, 0, 0.0, 0.0, 1000, -16.0, 1150);
        assert!(
            (landed.origin[2] - (view_org[2] - 4.0)).abs() < 1e-4,
            "peak landing drop must be -4.0 units, got {}",
            landed.origin[2] - view_org[2]
        );

        // Idle drift at rest (xyspeed = 0) at time = 1571 ms (sin(1.571) ~= 1.0) -> +0.4 deg.
        let idle = calculate_weapon_position(view_org, view_angles, 0, 0.0, 0.0, -1000, 0.0, 1571);
        assert!(
            (idle.angles[0] - 0.4).abs() < 1e-2,
            "idle pitch drift must be ~0.4 deg, got {}",
            idle.angles[0]
        );
    }

    #[test]
    fn hand_animation_and_barrel_spin_follow_q3a_timings() {
        let mut anim = ViewWeaponAnimState::new();
        assert_eq!(
            anim.hand_frames(1000),
            HandFrameLerp::default(),
            "idle hand must sit at frame 0"
        );

        anim.record_fire(WeaponSlot::Machinegun, 1000);
        let f_start = anim.hand_frames(1000);
        assert_eq!(f_start.old_frame, 1, "fire starts at hand frame 1");
        assert_eq!(f_start.frame, 2, "fire lerps toward frame 2");
        let f_mid = anim.hand_frames(1200);
        assert!(
            (1..=6).contains(&f_mid.old_frame),
            "mid-fire stays inside frames 1..=6, got {}",
            f_mid.old_frame
        );
        assert_eq!(
            anim.hand_frames(1450).frame,
            0,
            "hand returns to idle frame 0 after 400 ms attack"
        );

        anim.record_weapon_switch(2000);
        let r_start = anim.hand_frames(2000);
        assert_eq!(r_start.old_frame, 11, "weapon raise starts at frame 11");
        assert!(r_start.raise_frac > 0.9, "raise_frac starts near 1.0");
        assert_eq!(
            anim.hand_frames(2300).frame,
            0,
            "weapon raise finishes at frame 0 after 250 ms"
        );

        // Barrel spin accelerates while firing and coasts for 1000 ms after release.
        let mut spin_anim = ViewWeaponAnimState::new();
        assert!(
            spin_anim.update_barrel_spin(1000, FireTrigger::Idle).abs() < 1e-5,
            "unfired barrel must remain stationary at 0 deg"
        );
        let a0 = spin_anim.update_barrel_spin(1000, FireTrigger::Firing);
        let a1 = spin_anim.update_barrel_spin(1100, FireTrigger::Firing);
        assert!(
            (a1 - a0 - 90.0).abs() < 1e-3,
            "firing barrel must spin at 0.9 deg/ms (90 deg per 100 ms), got {}",
            a1 - a0
        );
        let a_release = spin_anim.update_barrel_spin(1200, FireTrigger::Idle);
        let a_coast = spin_anim.update_barrel_spin(1700, FireTrigger::Idle);
        assert!(
            a_coast > a_release,
            "barrel must coast forward after fire release"
        );
        let a_stop1 = spin_anim.update_barrel_spin(2500, FireTrigger::Idle);
        let a_stop2 = spin_anim.update_barrel_spin(3000, FireTrigger::Idle);
        assert!(
            (a_stop2 - a_stop1).abs() < 1e-4,
            "barrel must come to a full stop after 1000 ms coast"
        );
    }

    #[test]
    fn draw_gun_modes_and_fov_offset_behave_authentically() {
        let base_origin = [0.0, 0.0, 0.0];
        let view_axis = axis_clear();
        let at_90 = apply_view_weapon_offset(base_origin, view_axis, [0.0, 0.0, 0.0], 90.0);
        assert_eq!(at_90, [0.0, 0.0, 0.0], "cg_fov 90 applies zero fovOffset");
        let at_110 = apply_view_weapon_offset(base_origin, view_axis, [1.0, -2.0, 3.0], 110.0);
        assert!(
            (at_110[0] - 1.0).abs() < 1e-5
                && (at_110[1] + 2.0).abs() < 1e-5
                && (at_110[2] - (3.0 - 4.0)).abs() < 1e-5,
            "cg_gunX/Y/Z and -0.2*(110-90) = -4.0 must combine cleanly, got {at_110:?}"
        );

        let hand = RefEntity {
            origin: [10.0, 20.0, 30.0],
            axis: axis_clear(),
            ..RefEntity::default()
        };
        let tag = Orientation {
            origin: [2.0, -4.0, -10.0],
            axis: axis_clear(),
        };
        let mut right_gun = RefEntity::default();
        attach_gun_to_hand(&mut right_gun, &hand, tag, DrawGunMode::Right);
        assert_eq!(right_gun.origin, [12.0, 16.0, 20.0], "right-handed offset");

        let mut left_gun = RefEntity::default();
        attach_gun_to_hand(&mut left_gun, &hand, tag, DrawGunMode::Left);
        assert_eq!(left_gun.origin, [12.0, 24.0, 20.0], "left-handed mirrors Y");

        let mut center_gun = RefEntity::default();
        attach_gun_to_hand(&mut center_gun, &hand, tag, DrawGunMode::Center);
        assert_eq!(center_gun.origin, [12.0, 20.0, 20.0], "centered omits Y");
    }

    struct RecordingRenderer {
        inner: Q3Renderer<MockGl>,
        entities: Vec<RefEntity>,
        lights: Vec<([f32; 3], f32, [f32; 3])>,
    }

    impl RefExport for RecordingRenderer {
        fn begin_registration(&mut self) -> ioq3_renderer::GlConfig {
            self.inner.begin_registration()
        }
        fn register_model(&mut self, name: &str) -> QHandle {
            self.inner.register_model(name)
        }
        fn register_skin(&mut self, name: &str) -> QHandle {
            self.inner.register_skin(name)
        }
        fn register_shader(&mut self, name: &str) -> QHandle {
            self.inner.register_shader(name)
        }
        fn register_shader_no_mip(&mut self, name: &str) -> QHandle {
            self.inner.register_shader_no_mip(name)
        }
        fn load_world(&mut self, name: &str) {
            self.inner.load_world(name);
        }
        fn end_registration(&mut self) {
            self.inner.end_registration();
        }
        fn clear_scene(&mut self) {
            self.entities.clear();
            self.lights.clear();
            self.inner.clear_scene();
        }
        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.entities.push(*entity);
            self.inner.add_ref_entity_to_scene(entity);
        }
        fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[ioq3_renderer::PolyVert]) {
            self.inner.add_poly_to_scene(shader, verts);
        }
        fn light_for_point(&self, point: [f32; 3]) -> Option<ioq3_renderer::EntityLight> {
            self.inner.light_for_point(point)
        }
        fn add_light_to_scene(&mut self, origin: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((origin, intensity, rgb));
            self.inner.add_light_to_scene(origin, intensity, rgb);
        }
        fn add_additive_light_to_scene(&mut self, origin: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.inner
                .add_additive_light_to_scene(origin, intensity, rgb);
        }
        fn render_scene(&mut self, refdef: &ioq3_renderer::RefDef) {
            self.inner.render_scene(refdef);
        }
        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            self.inner.set_color(rgba);
        }
        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            s1: f32,
            t1: f32,
            s2: f32,
            t2: f32,
            shader: QHandle,
        ) {
            self.inner
                .draw_stretch_pic(x, y, w, h, s1, t1, s2, t2, shader);
        }
        fn begin_frame(&mut self, stereo: StereoFrame) {
            self.inner.begin_frame(stereo);
        }
        fn end_frame(&mut self) -> (i32, i32) {
            self.inner.end_frame()
        }
        fn mark_fragments(
            &self,
            points: &[[f32; 3]],
            projection: [f32; 3],
            max_points: usize,
            max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::MarkFragment>) {
            self.inner
                .mark_fragments(points, projection, max_points, max_fragments)
        }
        fn lerp_tag(
            &self,
            model: QHandle,
            start_frame: i32,
            end_frame: i32,
            frac: f32,
            tag_name: &str,
        ) -> Option<Orientation> {
            self.inner
                .lerp_tag(model, start_frame, end_frame, frac, tag_name)
        }
        fn model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
            self.inner.model_bounds(model)
        }
        fn remap_shader(&mut self, old: &str, new: &str, time_offset: &str) {
            self.inner.remap_shader(old, new, time_offset);
        }
        fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
            self.inner.in_pvs(p1, p2)
        }
    }

    fn verify_hand_md3_tags(
        paks: &PakSet,
        renderer: &Q3Renderer<MockGl>,
        slot_models: WeaponSlotModels,
        slot: WeaponSlot,
    ) {
        let Some(hand_bytes) = paks
            .read_file(hand_model_for_slot(slot.index()))
            .ok()
            .flatten()
        else {
            panic!("hand md3 must exist in baseq3 paks for {}", slot.name());
        };
        let Ok(hand_md3) = Md3Model::parse(&hand_bytes) else {
            panic!("hand md3 must parse cleanly for {}", slot.name());
        };
        assert_eq!(
            hand_md3.surfaces.len(),
            0,
            "{} hand MD3 must be an invisible 0-surface tag carrier",
            slot.name()
        );
        assert!(
            hand_md3.frames.len() >= 15,
            "{} hand MD3 must have idle/fire/drop/raise frames, got {}",
            slot.name(),
            hand_md3.frames.len()
        );
        let Some(idle_tag) = renderer.lerp_tag(slot_models.hand, 0, 0, 0.0, "tag_weapon") else {
            panic!(
                "every weapon *_hand.md3 must contain tag_weapon: {}",
                slot.name()
            );
        };
        assert!(
            idle_tag.origin[2] < -5.0 && idle_tag.origin[2] > -20.0,
            "{} tag_weapon Z offset must sit below eye (-20..-5), got {:?}",
            slot.name(),
            idle_tag.origin
        );
        for axis_vec in &idle_tag.axis {
            assert!(
                (vector_length(axis_vec) - 1.0).abs() < 1e-2,
                "{} tag_weapon axis must be unit length",
                slot.name()
            );
        }
    }

    fn verify_weapon_slot_attachment(
        paks: &PakSet,
        renderer: &mut Q3Renderer<MockGl>,
        models: &ViewWeaponModels,
        slot: WeaponSlot,
    ) {
        let idx = slot.index();
        let slot_models = models.for_slot(idx);
        assert!(
            slot_models.weapon.is_valid(),
            "weapon model must register for {}",
            slot.name()
        );
        assert!(
            slot_models.hand.is_valid(),
            "hand tag-carrier model must register for {}",
            slot.name()
        );
        verify_hand_md3_tags(paks, renderer, slot_models, slot);

        let expects_barrel = matches!(
            slot,
            WeaponSlot::Gauntlet | WeaponSlot::Machinegun | WeaponSlot::Bfg10k
        );
        assert_eq!(
            slot_models.barrel.is_valid(),
            expects_barrel,
            "{} barrel model presence mismatch",
            slot.name()
        );
        if expects_barrel {
            assert!(
                renderer
                    .lerp_tag(slot_models.weapon, 0, 0, 0.0, "tag_barrel")
                    .is_some(),
                "{} weapon MD3 must expose tag_barrel",
                slot.name()
            );
        }

        let Some(flash_tag) = renderer.lerp_tag(slot_models.weapon, 0, 0, 0.0, "tag_flash") else {
            panic!("every weapon MD3 must expose tag_flash: {}", slot.name());
        };

        renderer.begin_frame(StereoFrame::Center);
        renderer.clear_scene();
        let mut anim = ViewWeaponAnimState::new();
        let params = ViewWeaponParams {
            slot: idx,
            view_origin: [0.0, 0.0, 0.0],
            view_angles: [0.0, 0.0, 0.0],
            view_axis: axis_clear(),
            bob: BobMetrics::default(),
            land_time_ms: -1000,
            land_change: 0.0,
            gun_offset: [0.0, 0.0, 0.0],
            cg_fov: 90.0,
            draw_gun: DrawGunMode::Right,
            trigger: FireTrigger::Idle,
            powerups_mask: 0,
            now_ms: 0,
        };
        let Some(pose) = submit_view_weapon(renderer, models, &mut anim, &params) else {
            panic!(
                "submit_view_weapon must return pose when draw_gun is Right for {}",
                slot.name()
            );
        };
        assert_eq!(
            pose.weapon_model, slot_models.weapon,
            "pose weapon_model must match registered weapon handle"
        );

        let mut muzzle = pose.origin;
        for i in 0..3 {
            muzzle = vector_ma(&muzzle, flash_tag.origin[i], &pose.axis[i]);
        }
        assert!(
            muzzle[0] > 8.0 && muzzle[0] < 32.0,
            "{} muzzle forward distance must be 8..32 units, got {muzzle:?}",
            slot.name()
        );
        assert!(
            muzzle[2] < -4.0 && muzzle[2] > -18.0,
            "{} muzzle height must sit below eye level (-18..-4), got {muzzle:?}",
            slot.name()
        );
        assert!(
            dot_product(&pose.axis[0], &[1.0, 0.0, 0.0]) > 0.8,
            "{} gun forward axis must point generally forward (+X), got {:?}",
            slot.name(),
            pose.axis[0]
        );
    }

    #[test]
    fn asset_all_nine_weapons_attach_via_real_hand_tag_weapon_and_barrels() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping baseq3 viewmodel asset test: {DEFAULT_BASEDIR} missing");
            return;
        }
        let Ok(paks) = PakSet::open(basedir) else {
            eprintln!("skipping baseq3 viewmodel asset test: failed to open pak set");
            return;
        };
        let paks = Arc::new(paks);
        let Ok(mut renderer) =
            Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 1280, 720)
        else {
            panic!("Q3Renderer::from_pak_set must succeed when baseq3 is present");
        };
        let _ = renderer.begin_registration();
        let models = ViewWeaponModels::register(&mut renderer);
        renderer.end_registration();

        for slot in WeaponSlot::ALL {
            verify_weapon_slot_attachment(&paks, &mut renderer, &models, slot);
        }
    }

    #[test]
    fn asset_machinegun_submits_both_receiver_and_spinning_barrel_on_tag_barrel() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping machinegun barrel test: {DEFAULT_BASEDIR} missing");
            return;
        }
        let Ok(paks) = PakSet::open(basedir) else {
            eprintln!("skipping machinegun barrel test: failed to open pak set");
            return;
        };
        let paks = Arc::new(paks);
        let Ok(mut inner) = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 1280, 720)
        else {
            panic!("Q3Renderer::from_pak_set must succeed when baseq3 is present");
        };
        let _ = inner.begin_registration();
        let mut rec = RecordingRenderer {
            inner,
            entities: Vec::new(),
            lights: Vec::new(),
        };
        let models = ViewWeaponModels::register(&mut rec);
        rec.end_registration();

        let mg_slot = WeaponSlot::Machinegun.index();
        let mg = models.for_slot(mg_slot);
        assert!(mg.weapon.is_valid(), "machinegun.md3 must load");
        assert!(mg.hand.is_valid(), "machinegun_hand.md3 must load");
        assert!(mg.barrel.is_valid(), "machinegun_barrel.md3 must load");

        let mut anim = ViewWeaponAnimState::new();
        let base_params = ViewWeaponParams {
            slot: mg_slot,
            view_origin: [0.0, 0.0, 0.0],
            view_angles: [0.0, 0.0, 0.0],
            view_axis: axis_clear(),
            bob: BobMetrics::default(),
            land_time_ms: -1000,
            land_change: 0.0,
            gun_offset: [0.0, 0.0, 0.0],
            cg_fov: 90.0,
            draw_gun: DrawGunMode::Right,
            trigger: FireTrigger::Firing,
            powerups_mask: 0,
            now_ms: 1000,
        };
        rec.clear_scene();
        let _ = submit_view_weapon(&mut rec, &models, &mut anim, &base_params);
        assert_eq!(
            rec.entities.len(),
            2,
            "Machinegun must submit both receiver (machinegun.md3) and barrel (machinegun_barrel.md3), never hand"
        );
        let gun_ent = rec.entities[0];
        let barrel_ent0 = rec.entities[1];
        assert_eq!(
            gun_ent.h_model, mg.weapon,
            "first entity must be machinegun.md3"
        );
        assert_eq!(
            barrel_ent0.h_model, mg.barrel,
            "second entity must be machinegun_barrel.md3"
        );
        let expected_rf = RF_DEPTHHACK | RF_FIRST_PERSON | RF_MINLIGHT;
        assert_eq!(
            gun_ent.renderfx, expected_rf,
            "gun must carry RF_DEPTHHACK | RF_FIRST_PERSON | RF_MINLIGHT"
        );
        assert_eq!(
            barrel_ent0.renderfx, expected_rf,
            "barrel must carry RF_DEPTHHACK | RF_FIRST_PERSON | RF_MINLIGHT"
        );
        assert!(
            (barrel_ent0.origin[0] - gun_ent.origin[0] - 9.84).abs() < 0.25,
            "barrel must attach ahead of receiver at tag_barrel (+9.84 X), got delta {}",
            barrel_ent0.origin[0] - gun_ent.origin[0]
        );

        let firing_params = ViewWeaponParams {
            now_ms: 1100,
            ..base_params
        };
        rec.clear_scene();
        let _ = submit_view_weapon(&mut rec, &models, &mut anim, &firing_params);
        let barrel_ent1 = rec.entities[1];
        assert!(
            dot_product(&barrel_ent0.axis[1], &barrel_ent1.axis[1]).abs() < 0.15,
            "firing for 100 ms must rotate barrel ~90 deg around forward axis"
        );
    }

    #[test]
    fn quad_viewmodel_submits_quad_weapon_overlay_and_blue_dlight() {
        let mut rec = RecordingRenderer {
            inner: Q3Renderer::headless(MockGl::new(), 640, 480),
            entities: Vec::new(),
            lights: Vec::new(),
        };
        let _ = rec.begin_registration();
        let mut models = ViewWeaponModels::register(&mut rec);
        let quad_weapon_shader = models.powerup_shaders().quad_weapon;
        let battle_weapon_shader = models.powerup_shaders().battle_weapon;
        let invis_shader = models.powerup_shaders().invis;
        assert!(
            quad_weapon_shader.is_valid(),
            "powerups/quadWeapon must register"
        );
        assert!(
            battle_weapon_shader.is_valid(),
            "powerups/battleWeapon must register"
        );
        assert!(
            invis_shader.is_valid(),
            "powerups/invisibility must register"
        );

        // Populate synthetic valid handles for receiver + barrel so headless tests run without pak0.pk3.
        let mg_slot = WeaponSlot::Machinegun.index();
        models.slots[mg_slot] = WeaponSlotModels {
            weapon: QHandle::new(10),
            hand: QHandle::INVALID,
            barrel: QHandle::new(11),
        };

        let mut anim = ViewWeaponAnimState::new();
        let base_params = ViewWeaponParams {
            slot: mg_slot,
            view_origin: [100.0, 200.0, 50.0],
            view_angles: [0.0, 0.0, 0.0],
            view_axis: axis_clear(),
            bob: BobMetrics::default(),
            land_time_ms: -1000,
            land_change: 0.0,
            gun_offset: [0.0, 0.0, 0.0],
            cg_fov: 90.0,
            draw_gun: DrawGunMode::Right,
            trigger: FireTrigger::Idle,
            powerups_mask: 0,
            now_ms: 5_000,
        };

        // 1. Without Quad: 2 entities (gun + barrel), zero custom shaders, zero blue dlight.
        rec.clear_scene();
        let _ = submit_view_weapon(&mut rec, &models, &mut anim, &base_params);
        assert_eq!(rec.entities.len(), 2);
        assert!(rec.entities.iter().all(|e| !e.custom_shader.is_valid()));
        assert_eq!(rec.lights.len(), 0);

        // 2. With PW_QUAD active: receiver + barrel each get base + powerups/quadWeapon pass,
        //    plus authentic blue dynamic light (200..=231, RGB [0.2, 0.2, 1.0]).
        let mut ps = PlayerState::default();
        ps.powerups[PW_QUAD] = 35_000;
        let quad_mask = powerups_bitmask_from_ps(&ps, 5_000);
        assert_ne!(quad_mask & (1 << PW_QUAD), 0);

        rec.clear_scene();
        let quad_params = ViewWeaponParams {
            powerups_mask: quad_mask,
            ..base_params
        };
        let _ = submit_view_weapon(&mut rec, &models, &mut anim, &quad_params);
        assert_eq!(
            rec.entities.len(),
            4,
            "Quad must submit base + quadWeapon overlay for both receiver and barrel"
        );
        let quad_overlays: Vec<&RefEntity> = rec
            .entities
            .iter()
            .filter(|e| e.custom_shader == quad_weapon_shader)
            .collect();
        assert_eq!(quad_overlays.len(), 2);
        assert_eq!(quad_overlays[0].h_model, QHandle::new(10));
        assert_eq!(quad_overlays[1].h_model, QHandle::new(11));

        assert_eq!(rec.lights.len(), 1, "Quad must emit 1 blue dynamic light");
        let (light_org, intensity, rgb) = rec.lights[0];
        assert_eq!(light_org, base_params.view_origin);
        assert!(
            (200.0..=231.0).contains(&intensity),
            "Quad dlight intensity must be 200..=231, got {intensity}"
        );
        assert_eq!(rgb, QUAD_DLIGHT_RGB);

        // 3. Even with cg_drawGun == 0 (Hidden), blue Quad dlight still illuminates the room.
        rec.clear_scene();
        let hidden_quad = ViewWeaponParams {
            draw_gun: DrawGunMode::Hidden,
            ..quad_params
        };
        assert!(submit_view_weapon(&mut rec, &models, &mut anim, &hidden_quad).is_none());
        assert_eq!(rec.entities.len(), 0);
        assert_eq!(rec.lights.len(), 1);
        assert_eq!(rec.lights[0].2, QUAD_DLIGHT_RGB);

        // 4. With PW_INVIS: replaces base meshes with powerups/invisibility (2 entities total).
        rec.clear_scene();
        let invis_params = ViewWeaponParams {
            powerups_mask: 1 << PW_INVIS,
            ..base_params
        };
        let _ = submit_view_weapon(&mut rec, &models, &mut anim, &invis_params);
        assert_eq!(rec.entities.len(), 2);
        assert!(rec.entities.iter().all(|e| e.custom_shader == invis_shader));
        assert_eq!(rec.lights.len(), 0);
    }
}
