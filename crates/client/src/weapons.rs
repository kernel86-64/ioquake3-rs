//! Quake III Arena weapon firing, projectiles, splash knockback, beams, muzzle flashes,
//! and impact wall decals backed by `ioq3-game` and `ioq3-renderer`.

use std::f32::consts::TAU;

#[cfg(test)]
use ioq3_game::bg_misc::eval;
use ioq3_game::bg_misc::{TR_STATIONARY, delta};
use ioq3_game::bg_pmove::PmoveHost;
use ioq3_game::bg_public::{
    MASK_SHOT, WP_BFG, WP_GAUNTLET, WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_PLASMAGUN,
    WP_RAILGUN, WP_ROCKET_LAUNCHER, WP_SHOTGUN,
};
use ioq3_game::g_client::{GT_FFA, GT_TEAM, MACHINEGUN_AMMO_FFA, MACHINEGUN_AMMO_TEAM};
#[cfg(test)]
use ioq3_game::g_combat;
use ioq3_game::g_combat::{
    DAMAGE_RADIUS, DEFAULT_PLAYER_MASS, can_damage, compute_damage, radius_damage_points,
};
use ioq3_game::g_missile::{
    self, MissileSpec, MissileStepOutcome, fire_bfg, fire_grenade, fire_plasma, fire_rocket,
};
use ioq3_game::g_utils::GEntity;
use ioq3_game::g_weapon::{
    ClipMapHost, GAUNTLET_DISTANCE, MACHINEGUN_SPREAD, MUZZLE_FORWARD_OFFSET, SURF_NOIMPACT,
    lightning_trace_endpoint, machinegun_spread_end, railgun_trace_endpoints, shotgun_pattern,
    snap_vector,
};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::q_math::{
    angles_to_axis, axis_clear, cross_product, dot_product, matrix_multiply, perpendicular_vector,
    q_crandom, q_rand, q_random, rotate_around_direction, rotate_point_around_vector, vector_add,
    vector_ma, vector_normalize, vector_normalize2, vector_scale, vector_subtract,
};
use ioq3_renderer::marks::MAX_VERTS_ON_POLY;
use ioq3_renderer::{
    Orientation, PolyVert, QHandle, RF_DEPTHHACK, RF_FIRST_PERSON, RF_MINLIGHT, RF_NOSHADOW,
    RefEntity, RefEntityType, RefExport,
};

use crate::weapon_select::WEAPON_SLOT_COUNT;

/// Maximum ammo count for any finite Quake III weapon (`bg_misc.c`).
pub(crate) const MAX_AMMO: i32 = 200;
/// Sentinel ammo value for infinite-ammo weapons (Gauntlet).
pub(crate) const INFINITE_AMMO: i32 = -1;
/// Persistent lifetime for railgun core + rings trails in milliseconds.
pub(crate) const RAIL_TRAIL_DURATION_MS: i32 = 600;
/// Active visibility window for a continuous lightning bolt tick in milliseconds.
pub(crate) const LIGHTNING_BOLT_DURATION_MS: i32 = 100;
/// Total lifetime for wall impact marks in milliseconds (`MARK_TOTAL_TIME`).
pub(crate) const MARK_TOTAL_TIME_MS: i32 = 10_000;
/// Fade-out tail for wall impact marks in milliseconds (`MARK_FADE_TIME`).
pub(crate) const MARK_FADE_TIME_MS: i32 = 1_000;
/// Hard cap on simultaneously stored wall decal fragments.
pub(crate) const MAX_WALL_MARKS: usize = 128;
/// Default probability that a bullet spawns a visible tracer (`cg_tracerChance` in `cg_main.c`).
pub(crate) const DEFAULT_TRACER_CHANCE: f32 = 0.4;
/// Default half-width of a bullet tracer ribbon in world units (`cg_tracerWidth` in `cg_main.c`).
pub(crate) const DEFAULT_TRACER_WIDTH: f32 = 1.0;
/// Default length of a bullet tracer streak in world units (`cg_tracerLength` in `cg_main.c`).
pub(crate) const DEFAULT_TRACER_LENGTH: f32 = 100.0;
/// Minimum distance past the muzzle before a tracer ribbon starts (keeps the streak clear
/// of the near clip plane and barrel tip while visibly launching right out of the gun barrel).
pub(crate) const TRACER_MUZZLE_CLEARANCE: f32 = 8.0;
/// Travel speed of an active bullet tracer along the shot ray in world units/sec.
pub(crate) const TRACER_SPEED: f32 = 1_600.0;
/// Maximum lifetime for a single active tracer streak in milliseconds.
pub(crate) const TRACER_MAX_LIFETIME_MS: i32 = 320;
/// Hard cap on simultaneously active bullet tracers.
pub(crate) const MAX_ACTIVE_TRACERS: usize = 64;

const TRACER_MIN_VISIBLE_LEN: f32 = 8.0;

const MAX_MARK_FRAGMENTS_PER_IMPACT: usize = 32;
const MAX_MARK_POINTS_PER_IMPACT: usize = 256;
const MARK_PROJECTION_DEPTH: f32 = 20.0;
const RAIL_COLOR: [f32; 3] = [0.25, 0.80, 1.0];

/// All 9 Quake III Arena weapon slots matching [`crate::weapon_select`] key order (`1`..=`9`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WeaponSlot {
    /// Slot 0 (key `1`, `WP_GAUNTLET`).
    Gauntlet = 0,
    /// Slot 1 (key `2`, `WP_MACHINEGUN`).
    Machinegun = 1,
    /// Slot 2 (key `3`, `WP_SHOTGUN`).
    Shotgun = 2,
    /// Slot 3 (key `4`, `WP_GRENADE_LAUNCHER`).
    GrenadeLauncher = 3,
    /// Slot 4 (key `5`, `WP_ROCKET_LAUNCHER`).
    RocketLauncher = 4,
    /// Slot 5 (key `6`, `WP_RAILGUN`).
    Railgun = 5,
    /// Slot 6 (key `7`, `WP_LIGHTNING`).
    LightningGun = 6,
    /// Slot 7 (key `8`, `WP_PLASMAGUN`).
    PlasmaGun = 7,
    /// Slot 8 (key `9`, `WP_BFG`).
    Bfg10k = 8,
}

impl WeaponSlot {
    /// All 9 weapon slots in key order `0..9`.
    pub(crate) const ALL: [Self; WEAPON_SLOT_COUNT] = [
        Self::Gauntlet,
        Self::Machinegun,
        Self::Shotgun,
        Self::GrenadeLauncher,
        Self::RocketLauncher,
        Self::Railgun,
        Self::LightningGun,
        Self::PlasmaGun,
        Self::Bfg10k,
    ];

    /// Resolve a `0..9` slot index to a [`WeaponSlot`].
    pub(crate) fn from_index(slot: usize) -> Option<Self> {
        Self::ALL.get(slot).copied()
    }

    /// Zero-based slot index matching `weapon_select.rs`.
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Gauntlet => 0,
            Self::Machinegun => 1,
            Self::Shotgun => 2,
            Self::GrenadeLauncher => 3,
            Self::RocketLauncher => 4,
            Self::Railgun => 5,
            Self::LightningGun => 6,
            Self::PlasmaGun => 7,
            Self::Bfg10k => 8,
        }
    }

    /// Resolve a `bg_public::WP_*` weapon identifier to a [`WeaponSlot`].
    pub(crate) const fn from_wp_id(wp_id: usize) -> Option<Self> {
        match wp_id {
            WP_GAUNTLET => Some(Self::Gauntlet),
            WP_MACHINEGUN => Some(Self::Machinegun),
            WP_SHOTGUN => Some(Self::Shotgun),
            WP_GRENADE_LAUNCHER => Some(Self::GrenadeLauncher),
            WP_ROCKET_LAUNCHER => Some(Self::RocketLauncher),
            WP_RAILGUN => Some(Self::Railgun),
            WP_LIGHTNING => Some(Self::LightningGun),
            WP_PLASMAGUN => Some(Self::PlasmaGun),
            WP_BFG => Some(Self::Bfg10k),
            _ => None,
        }
    }

    /// Corresponding `bg_public::WP_*` identifier.
    pub(crate) const fn wp_id(self) -> usize {
        match self {
            Self::Gauntlet => WP_GAUNTLET,
            Self::Machinegun => WP_MACHINEGUN,
            Self::Shotgun => WP_SHOTGUN,
            Self::GrenadeLauncher => WP_GRENADE_LAUNCHER,
            Self::RocketLauncher => WP_ROCKET_LAUNCHER,
            Self::Railgun => WP_RAILGUN,
            Self::LightningGun => WP_LIGHTNING,
            Self::PlasmaGun => WP_PLASMAGUN,
            Self::Bfg10k => WP_BFG,
        }
    }

    /// Bit flag for `STAT_WEAPONS` (`1 << WP_*`).
    pub(crate) const fn wp_bit(self) -> i32 {
        match self {
            Self::Gauntlet => 1 << WP_GAUNTLET,
            Self::Machinegun => 1 << WP_MACHINEGUN,
            Self::Shotgun => 1 << WP_SHOTGUN,
            Self::GrenadeLauncher => 1 << WP_GRENADE_LAUNCHER,
            Self::RocketLauncher => 1 << WP_ROCKET_LAUNCHER,
            Self::Railgun => 1 << WP_RAILGUN,
            Self::LightningGun => 1 << WP_LIGHTNING,
            Self::PlasmaGun => 1 << WP_PLASMAGUN,
            Self::Bfg10k => 1 << WP_BFG,
        }
    }

    /// Human-readable Quake III weapon display name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Gauntlet => "Gauntlet",
            Self::Machinegun => "Machinegun",
            Self::Shotgun => "Shotgun",
            Self::GrenadeLauncher => "Grenade Launcher",
            Self::RocketLauncher => "Rocket Launcher",
            Self::Railgun => "Railgun",
            Self::LightningGun => "Lightning Gun",
            Self::PlasmaGun => "Plasma Gun",
            Self::Bfg10k => "BFG10K",
        }
    }

    /// Authentic Quake III fire cooldown interval in milliseconds (`bg_pmove.c`).
    pub(crate) const fn fire_interval_ms(self) -> i32 {
        match self {
            Self::Gauntlet => 400,
            Self::Machinegun | Self::PlasmaGun => 100,
            Self::Shotgun => 1000,
            Self::GrenadeLauncher | Self::RocketLauncher => 800,
            Self::Railgun => 1500,
            Self::LightningGun => 50,
            Self::Bfg10k => 200,
        }
    }

    /// Starting ammo count (`-1` for infinite Gauntlet).
    pub(crate) const fn starting_ammo(self) -> i32 {
        match self {
            Self::Gauntlet => INFINITE_AMMO,
            Self::Machinegun | Self::LightningGun => 100,
            Self::Shotgun | Self::GrenadeLauncher | Self::RocketLauncher | Self::Railgun => 10,
            Self::PlasmaGun => 50,
            Self::Bfg10k => 20,
        }
    }

    /// Returns `true` when this weapon never consumes ammo.
    pub(crate) const fn has_infinite_ammo(self) -> bool {
        matches!(self, Self::Gauntlet)
    }

    /// Muzzle flash MD3 asset path matching `baseq3/pak0.pk3` (`cg_weapons.c`).
    pub(crate) const fn flash_model_path(self) -> &'static str {
        match self {
            Self::Gauntlet => "models/weapons2/gauntlet/gauntlet_flash.md3",
            Self::Machinegun => "models/weapons2/machinegun/machinegun_flash.md3",
            Self::Shotgun => "models/weapons2/shotgun/shotgun_flash.md3",
            Self::GrenadeLauncher => "models/weapons2/grenadel/grenadel_flash.md3",
            Self::RocketLauncher => "models/weapons2/rocketl/rocketl_flash.md3",
            Self::Railgun => "models/weapons2/railgun/railgun_flash.md3",
            Self::LightningGun => "models/weapons2/lightning/lightning_flash.md3",
            Self::PlasmaGun => "models/weapons2/plasma/plasma_flash.md3",
            Self::Bfg10k => "models/weapons2/bfg/bfg_flash.md3",
        }
    }

    /// Muzzle flash dynamic light RGB color matching `CG_RegisterWeapon`.
    pub(crate) const fn flash_dlight_color(self) -> [f32; 3] {
        match self {
            Self::Gauntlet | Self::LightningGun | Self::PlasmaGun => [0.6, 0.6, 1.0],
            Self::Machinegun | Self::Shotgun => [1.0, 1.0, 0.0],
            Self::GrenadeLauncher => [1.0, 0.70, 0.0],
            Self::RocketLauncher => [1.0, 0.75, 0.0],
            Self::Railgun => [1.0, 0.50, 0.0],
            Self::Bfg10k => [1.0, 0.70, 1.0],
        }
    }

    /// Duration in milliseconds that the muzzle flash stays lit after a shot.
    pub(crate) const fn muzzle_flash_duration_ms(self) -> i32 {
        match self {
            Self::LightningGun => 90,
            Self::Gauntlet => 80,
            _ => 60,
        }
    }
}

/// Registered renderer handles for projectiles, flashes, beams, explosions, and wall marks.
#[derive(Clone, Debug)]
pub(crate) struct WeaponAssets {
    pub(crate) rocket_model: QHandle,
    pub(crate) grenade_model: QHandle,
    pub(crate) bfg_model: QHandle,
    pub(crate) lightning_impact_model: QHandle,
    pub(crate) bullet_flash_model: QHandle,
    pub(crate) flash_models: [QHandle; WEAPON_SLOT_COUNT],
    pub(crate) tracer_shader: QHandle,
    pub(crate) rail_core_shader: QHandle,
    pub(crate) rail_rings_shader: QHandle,
    pub(crate) lightning_shader: QHandle,
    pub(crate) plasma_ball_shader: QHandle,
    pub(crate) rocket_explosion_shader: QHandle,
    pub(crate) grenade_explosion_shader: QHandle,
    pub(crate) plasma_explosion_shader: QHandle,
    pub(crate) rail_explosion_shader: QHandle,
    pub(crate) bullet_explosion_shader: QHandle,
    pub(crate) bfg_explosion_shader: QHandle,
    pub(crate) bullet_mark_shader: QHandle,
    pub(crate) burn_mark_shader: QHandle,
    pub(crate) plasma_mark_shader: QHandle,
    pub(crate) hole_mark_shader: QHandle,
}

impl WeaponAssets {
    /// Register all Quake III weapon projectile models, flash models, beam shaders,
    /// explosion shaders, and impact decal shaders with `renderer`.
    pub(crate) fn register<R: RefExport>(renderer: &mut R) -> Self {
        let flash_models = std::array::from_fn(|idx| {
            WeaponSlot::from_index(idx).map_or(QHandle::INVALID, |slot| {
                renderer.register_model(slot.flash_model_path())
            })
        });
        let lightning_shader = {
            let new_shader = renderer.register_shader("lightningBoltNew");
            if new_shader.is_valid() {
                new_shader
            } else {
                renderer.register_shader("lightningBolt")
            }
        };
        Self {
            rocket_model: renderer.register_model("models/ammo/rocket/rocket.md3"),
            grenade_model: renderer.register_model("models/ammo/grenade1.md3"),
            bfg_model: renderer.register_model("models/weaphits/bfg.md3"),
            lightning_impact_model: renderer.register_model("models/weaphits/crackle.md3"),
            bullet_flash_model: renderer.register_model("models/weaphits/bullet.md3"),
            flash_models,
            // Register `gfx/misc/tracer` without mipmaps so its 16x16 `tracer2.jpg` core
            // stays bright on thin perspective ribbons instead of collapsing to a dark 2x2 mip.
            tracer_shader: renderer.register_shader_no_mip("gfx/misc/tracer"),
            rail_core_shader: renderer.register_shader("railCore"),
            rail_rings_shader: renderer.register_shader("railDisc"),
            lightning_shader,
            plasma_ball_shader: renderer.register_shader("sprites/plasma1"),
            rocket_explosion_shader: renderer.register_shader("rocketExplosion"),
            grenade_explosion_shader: renderer.register_shader("grenadeExplosion"),
            plasma_explosion_shader: renderer.register_shader("plasmaExplosion"),
            rail_explosion_shader: renderer.register_shader("railExplosion"),
            bullet_explosion_shader: renderer.register_shader("bulletExplosion"),
            bfg_explosion_shader: renderer.register_shader("bfgExplosion"),
            bullet_mark_shader: renderer.register_shader("gfx/damage/bullet_mrk"),
            burn_mark_shader: renderer.register_shader("gfx/damage/burn_med_mrk"),
            plasma_mark_shader: renderer.register_shader("gfx/damage/plasma_mrk"),
            hole_mark_shader: renderer.register_shader("gfx/damage/hole_lg_mrk"),
        }
    }

    fn explosion_shader(&self, kind: ExplosionKind) -> QHandle {
        match kind {
            ExplosionKind::Bullet => self.bullet_explosion_shader,
            ExplosionKind::Rocket => self.rocket_explosion_shader,
            ExplosionKind::Grenade => self.grenade_explosion_shader,
            ExplosionKind::Plasma => self.plasma_explosion_shader,
            ExplosionKind::Rail => self.rail_explosion_shader,
            ExplosionKind::Bfg => self.bfg_explosion_shader,
        }
    }

    fn mark_shader(&self, kind: MarkKind) -> QHandle {
        match kind {
            MarkKind::Bullet => self.bullet_mark_shader,
            MarkKind::Burn => self.burn_mark_shader,
            MarkKind::Plasma => self.plasma_mark_shader,
            MarkKind::Hole => self.hole_mark_shader,
        }
    }
}

/// Ballistic projectile family simulated via `ioq3_game::g_missile`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ProjectileKind {
    Grenade,
    Rocket,
    Plasma,
    Bfg,
}

/// Active in-flight or bouncing projectile backed by [`GEntity`] and [`MissileSpec`].
#[derive(Clone, Debug)]
pub(crate) struct ActiveProjectile {
    pub(crate) slot: WeaponSlot,
    pub(crate) kind: ProjectileKind,
    pub(crate) entity: GEntity,
    pub(crate) spec: MissileSpec,
    pub(crate) damage_scale: f32,
    pub(crate) bounce_count: u32,
}

/// Active powerup modifiers applied at weapon fire time (`g_weapon.c` / `bg_pmove.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WeaponFireModifiers {
    /// Damage and knockback multiplier (`g_quadfactor` when `PW_QUAD` is active, else `1.0`).
    pub(crate) damage_scale: f32,
    /// Whether `PW_HASTE` is active (divides weapon fire interval by `1.3`).
    pub(crate) haste_active: bool,
}

impl Default for WeaponFireModifiers {
    fn default() -> Self {
        Self {
            damage_scale: 1.0,
            haste_active: false,
        }
    }
}

/// World-space bounding box of a live target (e.g. arena bot) for direct projectile hits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProjectileTargetBox {
    pub(crate) target_id: usize,
    pub(crate) mins: [f32; 3],
    pub(crate) maxs: [f32; 3],
}

#[cfg(test)]
impl ActiveProjectile {
    /// Current world origin of the projectile.
    pub(crate) const fn current_origin(&self) -> [f32; 3] {
        self.entity.current_origin
    }
}

/// Runtime bullet tracer parameters mirrored from `cg_tracerChance`, `cg_tracerWidth`,
/// and `cg_tracerLength` (`code/cgame/cg_main.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TracerConfig {
    pub(crate) chance: f32,
    pub(crate) width: f32,
    pub(crate) length: f32,
}

impl Default for TracerConfig {
    fn default() -> Self {
        Self {
            chance: DEFAULT_TRACER_CHANCE,
            width: DEFAULT_TRACER_WIDTH,
            length: DEFAULT_TRACER_LENGTH,
        }
    }
}

impl TracerConfig {
    fn sanitized(self) -> Self {
        Self {
            chance: if self.chance.is_finite() {
                self.chance.clamp(0.0, 1.0)
            } else {
                DEFAULT_TRACER_CHANCE
            },
            width: if self.width.is_finite() {
                self.width.clamp(0.0, 32.0)
            } else {
                DEFAULT_TRACER_WIDTH
            },
            length: if self.length.is_finite() {
                self.length.clamp(0.0, 2_048.0)
            } else {
                DEFAULT_TRACER_LENGTH
            },
        }
    }
}

/// Active advancing camera-facing bullet tracer streak (`CG_Tracer` in `cg_weapons.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ActiveTracer {
    pub(crate) source: [f32; 3],
    pub(crate) dir: [f32; 3],
    pub(crate) total_len: f32,
    pub(crate) initial_begin: f32,
    pub(crate) width: f32,
    pub(crate) length: f32,
    pub(crate) start_time_ms: i32,
    pub(crate) expires_at_ms: i32,
}

impl ActiveTracer {
    /// Computes the active world-space `(start, finish)` endpoints of this tracer at `now_ms`,
    /// advancing along `dir` at [`TRACER_SPEED`] and clamping `finish` to `total_len`.
    pub(crate) fn segment_at(&self, now_ms: i32) -> Option<([f32; 3], [f32; 3])> {
        if now_ms < self.start_time_ms || now_ms >= self.expires_at_ms {
            return None;
        }
        let elapsed_s = i32_to_f32(now_ms.saturating_sub(self.start_time_ms)) * 0.001;
        let begin = self.initial_begin + elapsed_s * TRACER_SPEED;
        if begin >= self.total_len {
            return None;
        }
        let end = (begin + self.length).min(self.total_len);
        if end <= begin + 1.0e-3 {
            return None;
        }
        let start = vector_ma(&self.source, begin, &self.dir);
        let finish = vector_ma(&self.source, end, &self.dir);
        Some((start, finish))
    }
}

/// Persistent fading railgun beam (`RailCore` + `RailRings`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RailTrail {
    pub(crate) start: [f32; 3],
    pub(crate) end: [f32; 3],
    pub(crate) start_time_ms: i32,
    pub(crate) expires_at_ms: i32,
    pub(crate) color: [f32; 3],
}

/// Active continuous lightning gun beam segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LightningBolt {
    pub(crate) start: [f32; 3],
    pub(crate) end: [f32; 3],
    pub(crate) hit_surface: bool,
    pub(crate) hit_normal: [f32; 3],
    pub(crate) expires_at_ms: i32,
}

/// Visual shader family for an [`ImpactExplosion`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ExplosionKind {
    Bullet,
    Rocket,
    Grenade,
    Plasma,
    Rail,
    Bfg,
}

/// Expanding sprite + dynamic light burst on bullet/projectile/rail impact.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ImpactExplosion {
    pub(crate) kind: ExplosionKind,
    pub(crate) origin: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) start_time_ms: i32,
    pub(crate) expires_at_ms: i32,
    pub(crate) start_radius: f32,
    pub(crate) end_radius: f32,
    pub(crate) rotation: f32,
    pub(crate) color: [f32; 3],
    pub(crate) light_intensity: f32,
    pub(crate) light_color: [f32; 3],
}

/// Decal shader family for a [`WallMark`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MarkKind {
    Bullet,
    Burn,
    Plasma,
    Hole,
}

/// Fade-out channel convention matching `CG_AddMarks` (`cg_marks.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MarkFadeMode {
    /// Fade RGB color channels toward black (multiplicative / filter blend marks).
    Color,
    /// Fade alpha channel toward zero (additive / plasma energy marks).
    Alpha,
}

/// Clipped decal polygon fragment projected onto BSP world geometry via `RefExport::mark_fragments`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WallMark {
    pub(crate) kind: MarkKind,
    pub(crate) fade_mode: MarkFadeMode,
    pub(crate) spawn_time_ms: i32,
    pub(crate) expires_at_ms: i32,
    pub(crate) base_color: [f32; 4],
    pub(crate) verts: Vec<PolyVert>,
}

/// Individual detonation event reported by [`WeaponSystem::step`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ExplosionEvent {
    pub(crate) slot: WeaponSlot,
    pub(crate) origin: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) damage_scale: f32,
    pub(crate) direct_hit_id: Option<usize>,
    pub(crate) direct_damage: i32,
    pub(crate) splash_damage: i32,
    pub(crate) splash_radius: f32,
}

/// Immediate outcome returned by [`WeaponSystem::try_fire`] so audio and player physics can react.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FireEvent {
    pub(crate) slot: WeaponSlot,
    pub(crate) wp_id: usize,
    pub(crate) muzzle: [f32; 3],
    pub(crate) hit_positions: Vec<[f32; 3]>,
    pub(crate) explosion_positions: Vec<[f32; 3]>,
    pub(crate) knockback_velocity: [f32; 3],
    pub(crate) self_damage: i32,
    pub(crate) spawned_projectile: bool,
}

/// Frame simulation outcome returned by [`WeaponSystem::step`].
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StepWeaponsOutcome {
    pub(crate) explosions: Vec<ExplosionEvent>,
    pub(crate) bounce_positions: Vec<[f32; 3]>,
    pub(crate) knockback_velocity: [f32; 3],
    pub(crate) self_damage: i32,
}

#[derive(Clone, Copy)]
struct MarkSpec {
    kind: MarkKind,
    fade_mode: MarkFadeMode,
    radius: f32,
    color: [f32; 4],
    fallback: MarkFallback,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum MarkFallback {
    /// Traced solid surface impact: fall back to a flush planar quad when `mark_fragments` returns empty.
    SurfaceQuad,
    /// Mid-air detonation: only emit marks clipped onto nearby world geometry.
    WorldGeometryOnly,
}

#[derive(Clone, Copy)]
enum LightContribution {
    Enabled,
    Disabled,
}

#[derive(Clone, Copy)]
struct PendingDetonation {
    slot: WeaponSlot,
    kind: ProjectileKind,
    spec: MissileSpec,
    damage_scale: f32,
    direct_hit_id: Option<usize>,
    pos: [f32; 3],
    normal: [f32; 3],
    fallback: MarkFallback,
}

/// Wall impact decal rendering mode (`cg_marks`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum WallMarksMode {
    /// Spawn and render wall impact decals (`cg_marks != 0`).
    #[default]
    Enabled,
    /// Skip spawning and rendering wall impact decals (`cg_marks == 0`).
    Disabled,
}

impl WallMarksMode {
    /// Convert the `cg_marks` cvar integer into a [`WallMarksMode`].
    pub(crate) const fn from_cvar(value: i32) -> Self {
        if value == 0 {
            Self::Disabled
        } else {
            Self::Enabled
        }
    }
}

/// Complete client weapon simulation: inventory, ammo, cooldowns, hitscan traces,
/// `g_missile` projectiles, splash knockback, rail/lightning beams, explosions, and wall marks.
#[derive(Clone, Debug)]
pub(crate) struct WeaponSystem {
    ammo: [i32; WEAPON_SLOT_COUNT],
    owned_mask: i32,
    next_fire_ms: i32,
    muzzle_flash_until_ms: i32,
    last_fired_slot: Option<WeaponSlot>,
    rng_seed: i32,
    tracer_config: TracerConfig,
    projectiles: Vec<ActiveProjectile>,
    tracers: Vec<ActiveTracer>,
    rail_trails: Vec<RailTrail>,
    active_lightning: Option<LightningBolt>,
    explosions: Vec<ImpactExplosion>,
    wall_marks: Vec<WallMark>,
    marks_mode: WallMarksMode,
}

impl Default for WeaponSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl WeaponSystem {
    /// Construct a `WeaponSystem` with the authentic Quake III Arena FFA spawn
    /// loadout (Gauntlet + Machinegun with 100 bullets, matching `ClientSpawn`).
    pub(crate) fn new() -> Self {
        Self::starter_loadout()
    }

    /// Construct a classic FFA spawn loadout (Gauntlet + Machinegun with 100 bullets).
    pub(crate) fn starter_loadout() -> Self {
        Self::starter_loadout_for_gametype(GT_FFA)
    }

    /// Construct an authentic Quake III Arena spawn loadout for `gametype`
    /// (`ClientSpawn` in `code/game/g_client.c`):
    /// Gauntlet (`-1` infinite) + Machinegun (`50` in `GT_TEAM`, `100` otherwise).
    pub(crate) fn starter_loadout_for_gametype(gametype: i32) -> Self {
        let mut ammo = [0_i32; WEAPON_SLOT_COUNT];
        ammo[WeaponSlot::Gauntlet.index()] = INFINITE_AMMO;
        ammo[WeaponSlot::Machinegun.index()] = if gametype == GT_TEAM {
            MACHINEGUN_AMMO_TEAM
        } else {
            MACHINEGUN_AMMO_FFA
        };
        Self {
            ammo,
            owned_mask: WeaponSlot::Gauntlet.wp_bit() | WeaponSlot::Machinegun.wp_bit(),
            next_fire_ms: 0,
            muzzle_flash_until_ms: 0,
            last_fired_slot: None,
            rng_seed: 0x1337_cafe,
            tracer_config: TracerConfig::default(),
            projectiles: Vec::new(),
            tracers: Vec::new(),
            rail_trails: Vec::new(),
            active_lightning: None,
            explosions: Vec::new(),
            wall_marks: Vec::new(),
            marks_mode: WallMarksMode::Enabled,
        }
    }

    /// Construct a `WeaponSystem` with all 9 Quake III weapons owned and starting ammo
    /// (for tests exercising arbitrary weapon firing without picking up map items).
    #[cfg(test)]
    pub(crate) fn all_weapons() -> Self {
        let mut owned_mask = 0_i32;
        for slot in WeaponSlot::ALL {
            owned_mask |= slot.wp_bit();
        }
        Self {
            ammo: WeaponSlot::ALL.map(WeaponSlot::starting_ammo),
            owned_mask,
            next_fire_ms: 0,
            muzzle_flash_until_ms: 0,
            last_fired_slot: None,
            rng_seed: 0x1337_cafe,
            tracer_config: TracerConfig::default(),
            projectiles: Vec::new(),
            tracers: Vec::new(),
            rail_trails: Vec::new(),
            active_lightning: None,
            explosions: Vec::new(),
            wall_marks: Vec::new(),
            marks_mode: WallMarksMode::Enabled,
        }
    }

    /// Enable or disable bullet/explosion wall marks (`cg_marks`).
    pub(crate) const fn set_marks_mode(&mut self, mode: WallMarksMode) {
        self.marks_mode = mode;
    }

    /// Current ammo count for `slot` (`-1` for Gauntlet, `0` if out of range).
    pub(crate) fn ammo_for_slot(&self, slot: usize) -> i32 {
        self.ammo.get(slot).copied().unwrap_or(0)
    }

    /// Current ammo count for a `bg_public::WP_*` identifier.
    #[cfg(test)]
    pub(crate) fn ammo_for_wp(&self, wp_id: usize) -> i32 {
        WeaponSlot::from_wp_id(wp_id).map_or(0, |slot| self.ammo[slot.index()])
    }

    /// Q3A `STAT_WEAPONS` owned-weapons bitmask (`1 << WP_*`).
    pub(crate) const fn owned_mask(&self) -> i32 {
        self.owned_mask
    }

    /// Returns `true` if `slot` is valid and owned by the player.
    pub(crate) fn owns_slot(&self, slot: usize) -> bool {
        WeaponSlot::from_index(slot).is_some_and(|w| (self.owned_mask & w.wp_bit()) != 0)
    }

    /// Add `amount` ammo to `slot`, capped at [`MAX_AMMO`]. Returns the resulting ammo count.
    pub(crate) fn give_ammo(&mut self, slot: usize, amount: i32) -> i32 {
        let Some(weapon) = WeaponSlot::from_index(slot) else {
            return 0;
        };
        if weapon.has_infinite_ammo() {
            return INFINITE_AMMO;
        }
        let idx = weapon.index();
        if amount > 0 {
            self.ammo[idx] = self.ammo[idx].saturating_add(amount).min(MAX_AMMO);
        }
        self.ammo[idx]
    }

    /// Add `amount` ammo using a `bg_public::WP_*` weapon id.
    #[cfg(test)]
    pub(crate) fn give_ammo_by_wp(&mut self, wp_id: usize, amount: i32) -> i32 {
        WeaponSlot::from_wp_id(wp_id).map_or(0, |w| self.give_ammo(w.index(), amount))
    }

    /// Grant ownership of `slot` and add `ammo` (capped at [`MAX_AMMO`]).
    pub(crate) fn give_weapon(&mut self, slot: usize, ammo: i32) {
        let Some(weapon) = WeaponSlot::from_index(slot) else {
            return;
        };
        self.owned_mask |= weapon.wp_bit();
        if weapon.has_infinite_ammo() {
            self.ammo[weapon.index()] = INFINITE_AMMO;
        } else {
            let _ = self.give_ammo(slot, ammo);
        }
    }

    /// Grant ownership and pickup ammo using a `bg_public::WP_*` weapon id.
    pub(crate) fn give_weapon_by_wp(&mut self, wp_id: usize, ammo: i32) {
        if let Some(weapon) = WeaponSlot::from_wp_id(wp_id) {
            self.give_weapon(weapon.index(), ammo);
        }
    }

    /// Override ammo directly for `slot` (clamped to `0..=MAX_AMMO`; Gauntlet stays `-1`).
    pub(crate) fn set_ammo_for_slot(&mut self, slot: usize, amount: i32) {
        let Some(weapon) = WeaponSlot::from_index(slot) else {
            return;
        };
        if weapon.has_infinite_ammo() {
            self.ammo[weapon.index()] = INFINITE_AMMO;
        } else {
            self.ammo[weapon.index()] = amount.clamp(0, MAX_AMMO);
        }
    }

    /// Returns `true` when `slot` is owned, off cooldown at `now_ms`, and has ammo.
    pub(crate) fn can_fire(&self, slot: usize, now_ms: i32) -> bool {
        let Some(weapon) = WeaponSlot::from_index(slot) else {
            return false;
        };
        if (self.owned_mask & weapon.wp_bit()) == 0 {
            return false;
        }
        if now_ms < self.next_fire_ms {
            return false;
        }
        weapon.has_infinite_ammo() || self.ammo[weapon.index()] > 0
    }

    /// Returns `true` while the muzzle flash is active at `now_ms`.
    #[cfg(test)]
    pub(crate) const fn is_muzzle_flash_active(&self, now_ms: i32) -> bool {
        now_ms < self.muzzle_flash_until_ms && self.last_fired_slot.is_some()
    }

    /// Timestamp in milliseconds when the next shot may be fired.
    #[cfg(test)]
    pub(crate) const fn next_fire_ms(&self) -> i32 {
        self.next_fire_ms
    }

    /// Slice of currently active flying/bouncing projectiles.
    pub(crate) fn active_projectiles(&self) -> &[ActiveProjectile] {
        &self.projectiles
    }

    /// Slice of currently active railgun trails.
    #[cfg(test)]
    pub(crate) fn rail_trails(&self) -> &[RailTrail] {
        &self.rail_trails
    }

    /// Update live bullet tracer settings (`cg_tracerChance`, `cg_tracerWidth`, `cg_tracerLength`).
    pub(crate) fn set_tracer_config(&mut self, config: TracerConfig) {
        self.tracer_config = config.sanitized();
    }

    /// Current live bullet tracer configuration.
    #[cfg(test)]
    pub(crate) const fn tracer_config(&self) -> TracerConfig {
        self.tracer_config
    }

    /// Slice of currently active bullet tracers.
    #[cfg(test)]
    pub(crate) fn active_tracers(&self) -> &[ActiveTracer] {
        &self.tracers
    }

    /// Probabilistically spawns a bullet tracer streak from `source` toward `dest` matching
    /// `CG_Bullet` + `CG_Tracer` (`cg_weapons.c`), respecting `cg_tracerChance`, `cg_tracerWidth`,
    /// and `cg_tracerLength`. Returns `true` if a tracer was spawned.
    pub(crate) fn maybe_spawn_tracer(
        &mut self,
        source: [f32; 3],
        dest: [f32; 3],
        now_ms: i32,
    ) -> bool {
        let cfg = self.tracer_config;
        if cfg.chance <= 0.0 || cfg.width <= 0.0 || cfg.length <= 0.0 {
            return false;
        }
        let delta = vector_subtract(&dest, &source);
        let (total_len, dir) = vector_normalize2(&delta);
        if !total_len.is_finite() || total_len < TRACER_MUZZLE_CLEARANCE + TRACER_MIN_VISIBLE_LEN {
            return false;
        }
        if cfg.chance < 1.0 && q_random(&mut self.rng_seed) >= cfg.chance {
            return false;
        }

        let initial_begin = TRACER_MUZZLE_CLEARANCE;
        let travel_dist = (total_len - initial_begin).max(0.0);
        let travel_ms = f32_to_i32_trunc((travel_dist / TRACER_SPEED * 1000.0).ceil())
            .clamp(1, TRACER_MAX_LIFETIME_MS);

        self.tracers.push(ActiveTracer {
            source,
            dir,
            total_len,
            initial_begin,
            width: cfg.width,
            length: cfg.length,
            start_time_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(travel_ms),
        });
        if self.tracers.len() > MAX_ACTIVE_TRACERS {
            let excess = self.tracers.len() - MAX_ACTIVE_TRACERS;
            self.tracers.drain(..excess);
        }
        true
    }

    /// Spawns a bullet impact flash (`models/weaphits/bullet.md3` + `bulletExplosion`) and
    /// bullet-hole decal (`gfx/damage/bullet_mrk`) on a wall hit (matching `CG_Bullet`).
    pub(crate) fn spawn_bullet_impact(
        &mut self,
        pos: [f32; 3],
        normal: [f32; 3],
        now_ms: i32,
        renderer: &dyn RefExport,
    ) {
        self.spawn_bullet_spark(pos, normal, now_ms, 6.0, 16.0, LightContribution::Enabled);
        self.project_wall_mark(
            renderer,
            pos,
            normal,
            now_ms,
            MarkSpec {
                kind: MarkKind::Bullet,
                fade_mode: MarkFadeMode::Color,
                radius: 8.0,
                color: [1.0, 1.0, 1.0, 1.0],
                fallback: MarkFallback::SurfaceQuad,
            },
        );
    }

    /// Slice of currently expanding impact explosions.
    #[cfg(test)]
    pub(crate) fn explosions(&self) -> &[ImpactExplosion] {
        &self.explosions
    }

    /// Slice of projected wall impact decal fragments.
    #[cfg(test)]
    pub(crate) fn wall_marks(&self) -> &[WallMark] {
        &self.wall_marks
    }

    /// Attempt to fire weapon `slot` at `now_ms` from camera `eye` and orthonormal `(forward, right, up)`.
    ///
    /// Returns `None` if `slot` is invalid, unowned, on cooldown, or out of ammo.
    #[cfg(test)]
    #[expect(
        clippy::too_many_arguments,
        reason = "weapon fire entry point receives slot, camera eye/basis vectors, clock, ClipMap, and RefExport"
    )]
    pub(crate) fn try_fire(
        &mut self,
        slot: usize,
        eye: [f32; 3],
        forward: [f32; 3],
        right: [f32; 3],
        up: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
    ) -> Option<FireEvent> {
        self.try_fire_with_modifiers(
            slot,
            eye,
            forward,
            right,
            up,
            now_ms,
            clip,
            renderer,
            WeaponFireModifiers::default(),
        )
    }

    /// Attempt to fire weapon `slot` with active powerup modifiers (`PW_QUAD` damage scale
    /// and `PW_HASTE` 1.3x fire-rate boost).
    #[expect(
        clippy::too_many_arguments,
        reason = "weapon fire entry point receives slot, camera eye/basis vectors, clock, ClipMap, RefExport, and powerup modifiers"
    )]
    pub(crate) fn try_fire_with_modifiers(
        &mut self,
        slot: usize,
        eye: [f32; 3],
        forward: [f32; 3],
        right: [f32; 3],
        up: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
        modifiers: WeaponFireModifiers,
    ) -> Option<FireEvent> {
        let weapon = WeaponSlot::from_index(slot)?;
        if !self.can_fire(slot, now_ms) {
            return None;
        }

        if !weapon.has_infinite_ammo() {
            let idx = weapon.index();
            self.ammo[idx] = self.ammo[idx].saturating_sub(1);
        }
        let base_interval = weapon.fire_interval_ms();
        let interval = if modifiers.haste_active {
            f32_to_i32_trunc(i32_to_f32(base_interval) / 1.3_f32).max(1)
        } else {
            base_interval
        };
        let damage_scale = if modifiers.damage_scale.is_finite() && modifiers.damage_scale > 0.0 {
            modifiers.damage_scale
        } else {
            1.0
        };
        self.next_fire_ms = if self.last_fired_slot == Some(weapon)
            && self.next_fire_ms > 0
            && now_ms.saturating_sub(self.next_fire_ms) < interval
        {
            self.next_fire_ms.saturating_add(interval)
        } else {
            now_ms.saturating_add(interval)
        };
        self.muzzle_flash_until_ms = now_ms.saturating_add(weapon.muzzle_flash_duration_ms());
        self.last_fired_slot = Some(weapon);

        let (_, unit_forward) = vector_normalize2(&forward);
        let muzzle = compute_muzzle_origin(eye, unit_forward, right, up, clip);

        let mut event = FireEvent {
            slot: weapon,
            wp_id: weapon.wp_id(),
            muzzle,
            hit_positions: Vec::new(),
            explosion_positions: Vec::new(),
            knockback_velocity: [0.0; 3],
            self_damage: 0,
            spawned_projectile: false,
        };

        match weapon {
            WeaponSlot::Gauntlet => {
                self.fire_gauntlet(eye, unit_forward, now_ms, clip, renderer, &mut event);
            }
            WeaponSlot::Machinegun => {
                self.fire_machinegun(
                    eye,
                    unit_forward,
                    right,
                    up,
                    now_ms,
                    clip,
                    renderer,
                    &mut event,
                );
            }
            WeaponSlot::Shotgun => {
                self.fire_shotgun(eye, unit_forward, now_ms, clip, renderer, &mut event);
            }
            WeaponSlot::Railgun => {
                self.fire_railgun(
                    muzzle,
                    unit_forward,
                    right,
                    up,
                    now_ms,
                    clip,
                    renderer,
                    &mut event,
                );
            }
            WeaponSlot::LightningGun => {
                self.fire_lightning(
                    eye,
                    muzzle,
                    unit_forward,
                    now_ms,
                    clip,
                    renderer,
                    &mut event,
                );
            }
            WeaponSlot::GrenadeLauncher
            | WeaponSlot::RocketLauncher
            | WeaponSlot::PlasmaGun
            | WeaponSlot::Bfg10k => {
                self.fire_projectile_weapon(
                    weapon,
                    muzzle,
                    unit_forward,
                    now_ms,
                    damage_scale,
                    &mut event,
                );
            }
        }

        Some(event)
    }

    fn fire_projectile_weapon(
        &mut self,
        slot: WeaponSlot,
        muzzle: [f32; 3],
        unit_forward: [f32; 3],
        now_ms: i32,
        damage_scale: f32,
        event: &mut FireEvent,
    ) {
        let (kind, mut spec, entity) = match slot {
            WeaponSlot::GrenadeLauncher => {
                let mut launch_dir = unit_forward;
                launch_dir[2] += 0.2;
                let _ = vector_normalize(&mut launch_dir);
                (
                    ProjectileKind::Grenade,
                    MissileSpec::GRENADE,
                    fire_grenade(0, muzzle, launch_dir, now_ms),
                )
            }
            WeaponSlot::RocketLauncher => (
                ProjectileKind::Rocket,
                MissileSpec::ROCKET,
                fire_rocket(0, muzzle, unit_forward, now_ms),
            ),
            WeaponSlot::PlasmaGun => (
                ProjectileKind::Plasma,
                MissileSpec::PLASMA,
                fire_plasma(0, muzzle, unit_forward, now_ms),
            ),
            WeaponSlot::Bfg10k => (
                ProjectileKind::Bfg,
                MissileSpec::BFG,
                fire_bfg(0, muzzle, unit_forward, now_ms),
            ),
            _ => return,
        };
        if (damage_scale - 1.0).abs() > f32::EPSILON {
            if spec.damage > 0 {
                spec.damage = f32_to_i32_trunc(i32_to_f32(spec.damage) * damage_scale).max(1);
            }
            if spec.splash_damage > 0 {
                spec.splash_damage =
                    f32_to_i32_trunc(i32_to_f32(spec.splash_damage) * damage_scale).max(1);
            }
        }
        self.projectiles.push(ActiveProjectile {
            slot,
            kind,
            entity,
            spec,
            damage_scale,
            bounce_count: 0,
        });
        event.spawned_projectile = true;
    }

    /// Advance all active projectiles, resolve bounces/impacts/fuses, compute player splash
    /// knockback & self-damage (enabling rocket jumping), project wall marks, and expire old effects.
    #[cfg(test)]
    pub(crate) fn step(
        &mut self,
        now_ms: i32,
        player_origin: [f32; 3],
        player_mins: [f32; 3],
        player_maxs: [f32; 3],
        clip: &ClipMap,
        renderer: &dyn RefExport,
    ) -> StepWeaponsOutcome {
        self.step_with_targets(
            now_ms,
            player_origin,
            player_mins,
            player_maxs,
            &[],
            clip,
            renderer,
        )
    }

    /// Advance all active projectiles against both BSP world geometry and live target boxes
    /// (for direct rocket/grenade/plasma/BFG hits), compute player splash knockback &
    /// self-damage, project wall marks, and expire old effects.
    #[expect(
        clippy::too_many_arguments,
        reason = "weapon step threads clock, player bounds, live target boxes, ClipMap, and RefExport"
    )]
    pub(crate) fn step_with_targets(
        &mut self,
        now_ms: i32,
        player_origin: [f32; 3],
        player_mins: [f32; 3],
        player_maxs: [f32; 3],
        targets: &[ProjectileTargetBox],
        clip: &ClipMap,
        renderer: &dyn RefExport,
    ) -> StepWeaponsOutcome {
        let mut outcome = StepWeaponsOutcome::default();
        let mut surviving = Vec::with_capacity(self.projectiles.len());
        let mut detonations: Vec<PendingDetonation> = Vec::new();

        for mut proj in self.projectiles.drain(..) {
            let prev_origin = proj.entity.current_origin;
            let mut host = ClipMapHost::new(clip);
            let clipmask = proj.spec.clipmask;
            let step_result = g_missile::step_missile(&mut proj.entity, now_ms, |start, end| {
                host.trace(start, end, [0.0; 3], [0.0; 3], 0, clipmask)
            });

            let seg_end = match step_result {
                MissileStepOutcome::InFlight { pos }
                | MissileStepOutcome::Bounced { pos, .. }
                | MissileStepOutcome::Impact { pos, .. }
                | MissileStepOutcome::NoImpact { pos, .. }
                | MissileStepOutcome::Expired { pos } => pos,
            };

            if let Some((target_id, hit_pos, hit_normal)) =
                find_projectile_target_hit(prev_origin, seg_end, targets)
            {
                detonations.push(PendingDetonation {
                    slot: proj.slot,
                    kind: proj.kind,
                    spec: proj.spec,
                    damage_scale: proj.damage_scale,
                    direct_hit_id: Some(target_id),
                    pos: hit_pos,
                    normal: hit_normal,
                    fallback: MarkFallback::WorldGeometryOnly,
                });
                continue;
            }

            match step_result {
                MissileStepOutcome::InFlight { .. } => {
                    surviving.push(proj);
                }
                MissileStepOutcome::Bounced { pos, .. } => {
                    proj.bounce_count = proj.bounce_count.saturating_add(1);
                    outcome.bounce_positions.push(pos);
                    surviving.push(proj);
                }
                MissileStepOutcome::NoImpact { .. } => {
                    // Struck sky (`SURF_NOIMPACT`); remove cleanly without explosion.
                }
                MissileStepOutcome::Impact { pos, normal, .. } => {
                    detonations.push(PendingDetonation {
                        slot: proj.slot,
                        kind: proj.kind,
                        spec: proj.spec,
                        damage_scale: proj.damage_scale,
                        direct_hit_id: None,
                        pos,
                        normal,
                        fallback: MarkFallback::SurfaceQuad,
                    });
                }
                MissileStepOutcome::Expired { pos } => {
                    detonations.push(PendingDetonation {
                        slot: proj.slot,
                        kind: proj.kind,
                        spec: proj.spec,
                        damage_scale: proj.damage_scale,
                        direct_hit_id: None,
                        pos,
                        normal: [0.0, 0.0, 1.0],
                        fallback: MarkFallback::WorldGeometryOnly,
                    });
                }
            }
        }
        self.projectiles = surviving;

        self.resolve_projectile_detonations(
            detonations,
            now_ms,
            player_origin,
            player_mins,
            player_maxs,
            clip,
            renderer,
            &mut outcome,
        );
        self.expire_visual_effects(now_ms);
        outcome
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "detonation resolver threads pending detonations, clock, player bounds, ClipMap, RefExport, and outcome"
    )]
    fn resolve_projectile_detonations(
        &mut self,
        detonations: Vec<PendingDetonation>,
        now_ms: i32,
        player_origin: [f32; 3],
        player_mins: [f32; 3],
        player_maxs: [f32; 3],
        clip: &ClipMap,
        renderer: &dyn RefExport,
        outcome: &mut StepWeaponsOutcome,
    ) {
        for det in detonations {
            self.spawn_projectile_detonation(
                det.kind,
                det.pos,
                det.normal,
                det.fallback,
                now_ms,
                renderer,
            );
            apply_splash_to_player(
                det.pos,
                det.normal,
                det.spec,
                player_origin,
                player_mins,
                player_maxs,
                clip,
                outcome,
            );
            outcome.explosions.push(ExplosionEvent {
                slot: det.slot,
                origin: det.pos,
                normal: det.normal,
                damage_scale: det.damage_scale,
                direct_hit_id: det.direct_hit_id,
                direct_damage: det.spec.damage,
                splash_damage: det.spec.splash_damage,
                splash_radius: i32_to_f32(det.spec.splash_radius),
            });
        }
    }

    fn expire_visual_effects(&mut self, now_ms: i32) {
        self.tracers.retain(|tracer| now_ms < tracer.expires_at_ms);
        self.explosions.retain(|exp| now_ms < exp.expires_at_ms);
        self.rail_trails
            .retain(|trail| now_ms < trail.expires_at_ms);
        if self
            .active_lightning
            .is_some_and(|bolt| now_ms >= bolt.expires_at_ms)
        {
            self.active_lightning = None;
        }
        self.wall_marks.retain(|mark| now_ms < mark.expires_at_ms);
        self.enforce_wall_mark_cap();
    }

    /// Submit active projectiles, bullet tracers, railgun trails, lightning bolt, explosions,
    /// wall decals, and `tag_flash` muzzle flash + dynamic light to `renderer`.
    #[expect(
        clippy::too_many_arguments,
        reason = "scene submission threads renderer, assets, clock, camera eye for tracer orientation, and viewmodel pose"
    )]
    pub(crate) fn submit_to_renderer<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
        view_origin: [f32; 3],
        viewmodel_handle: QHandle,
        vm_origin: [f32; 3],
        vm_axis: [[f32; 3]; 3],
    ) {
        self.submit_projectiles(renderer, assets, now_ms);
        self.submit_tracers(renderer, assets, now_ms, view_origin);
        self.submit_rail_trails(renderer, assets, now_ms);
        self.submit_lightning(
            renderer,
            assets,
            now_ms,
            viewmodel_handle,
            vm_origin,
            vm_axis,
        );
        self.submit_explosions(renderer, assets, now_ms);
        self.submit_wall_marks(renderer, assets, now_ms);
        self.submit_muzzle_flash(
            renderer,
            assets,
            now_ms,
            viewmodel_handle,
            vm_origin,
            vm_axis,
        );
    }

    fn fire_gauntlet(
        &mut self,
        eye: [f32; 3],
        forward: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
        event: &mut FireEvent,
    ) {
        let mut host = ClipMapHost::new(clip);
        let end = vector_ma(&eye, GAUNTLET_DISTANCE, &forward);
        let (tr, _) = host.trace(eye, end, [0.0; 3], [0.0; 3], 0, MASK_SHOT);
        if tr.fraction < 1.0 && !tr.startsolid && (tr.surface_flags & SURF_NOIMPACT) == 0 {
            event.hit_positions.push(tr.endpos);
            event.explosion_positions.push(tr.endpos);
            self.spawn_bullet_spark(
                tr.endpos,
                tr.plane.normal,
                now_ms,
                5.0,
                12.0,
                LightContribution::Enabled,
            );
            self.project_wall_mark(
                renderer,
                tr.endpos,
                tr.plane.normal,
                now_ms,
                MarkSpec {
                    kind: MarkKind::Bullet,
                    fade_mode: MarkFadeMode::Color,
                    radius: 4.0,
                    color: [1.0, 1.0, 1.0, 1.0],
                    fallback: MarkFallback::SurfaceQuad,
                },
            );
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "machinegun hitscan helper needs camera basis, clock, clipmap, renderer, and event sink"
    )]
    fn fire_machinegun(
        &mut self,
        eye: [f32; 3],
        forward: [f32; 3],
        right: [f32; 3],
        up: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
        event: &mut FireEvent,
    ) {
        let theta = q_random(&mut self.rng_seed) * TAU;
        let spread_r = theta.cos() * q_crandom(&mut self.rng_seed);
        let spread_u = theta.sin() * q_crandom(&mut self.rng_seed);
        let end = machinegun_spread_end(
            eye,
            forward,
            right,
            up,
            MACHINEGUN_SPREAD,
            spread_r,
            spread_u,
        );

        let mut host = ClipMapHost::new(clip);
        let (tr, _) = host.trace(eye, end, [0.0; 3], [0.0; 3], 0, MASK_SHOT);
        let tracer_dest = if tr.fraction < 1.0 && !tr.startsolid {
            tr.endpos
        } else {
            end
        };
        // Launch first-person bullet tracers from the visible lower-right gun barrel offset
        // so streaks angle cleanly from the Machine Gun barrel into the crosshair impact point.
        let tracer_source = compute_tracer_muzzle_origin(eye, forward, right, up, clip);
        let _ = self.maybe_spawn_tracer(tracer_source, tracer_dest, now_ms);

        if tr.fraction < 1.0 && !tr.startsolid && (tr.surface_flags & SURF_NOIMPACT) == 0 {
            event.hit_positions.push(tr.endpos);
            event.explosion_positions.push(tr.endpos);
            self.spawn_bullet_impact(tr.endpos, tr.plane.normal, now_ms, renderer);
        }
    }

    fn fire_shotgun(
        &mut self,
        eye: [f32; 3],
        forward: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
        event: &mut FireEvent,
    ) {
        let mut origin2 = vector_scale(&forward, 4096.0);
        snap_vector(&mut origin2);
        let seed = q_rand(&mut self.rng_seed) & 255;
        let pellets = shotgun_pattern(eye, origin2, seed);

        let mut host = ClipMapHost::new(clip);
        let mut emitted_light = false;
        for pellet_end in pellets {
            let (tr, _) = host.trace(eye, pellet_end, [0.0; 3], [0.0; 3], 0, MASK_SHOT);
            if tr.fraction < 1.0 && !tr.startsolid && (tr.surface_flags & SURF_NOIMPACT) == 0 {
                event.hit_positions.push(tr.endpos);
                event.explosion_positions.push(tr.endpos);
                let light_mode = if emitted_light {
                    LightContribution::Disabled
                } else {
                    emitted_light = true;
                    LightContribution::Enabled
                };
                self.spawn_bullet_spark(tr.endpos, tr.plane.normal, now_ms, 4.0, 10.0, light_mode);
                self.project_wall_mark(
                    renderer,
                    tr.endpos,
                    tr.plane.normal,
                    now_ms,
                    MarkSpec {
                        kind: MarkKind::Bullet,
                        fade_mode: MarkFadeMode::Color,
                        radius: 4.0,
                        color: [1.0, 1.0, 1.0, 1.0],
                        fallback: MarkFallback::SurfaceQuad,
                    },
                );
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "railgun hitscan helper needs muzzle, camera basis, clock, clipmap, renderer, and event sink"
    )]
    fn fire_railgun(
        &mut self,
        muzzle: [f32; 3],
        forward: [f32; 3],
        right: [f32; 3],
        up: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
        event: &mut FireEvent,
    ) {
        let mut host = ClipMapHost::new(clip);
        let rail = railgun_trace_endpoints(&mut host, muzzle, forward, right, up, 0);

        self.rail_trails.push(RailTrail {
            start: rail.trail_start,
            end: rail.end,
            start_time_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(RAIL_TRAIL_DURATION_MS),
            color: RAIL_COLOR,
        });

        if rail.final_trace.fraction < 1.0 && !rail.final_trace.startsolid && !rail.no_impact {
            let impact_pos = rail.final_trace.endpos;
            let normal = rail.final_trace.plane.normal;
            event.hit_positions.push(impact_pos);
            event.explosion_positions.push(impact_pos);

            let rotation = self.next_random_angle_deg();
            self.explosions.push(ImpactExplosion {
                kind: ExplosionKind::Rail,
                origin: vector_ma(&impact_pos, 4.0, &normal),
                normal,
                start_time_ms: now_ms,
                expires_at_ms: now_ms.saturating_add(450),
                start_radius: 10.0,
                end_radius: 28.0,
                rotation,
                color: RAIL_COLOR,
                light_intensity: 200.0,
                light_color: RAIL_COLOR,
            });
            self.project_wall_mark(
                renderer,
                impact_pos,
                normal,
                now_ms,
                MarkSpec {
                    kind: MarkKind::Plasma,
                    fade_mode: MarkFadeMode::Alpha,
                    radius: 24.0,
                    color: [RAIL_COLOR[0], RAIL_COLOR[1], RAIL_COLOR[2], 1.0],
                    fallback: MarkFallback::SurfaceQuad,
                },
            );
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "lightning hitscan helper needs eye, muzzle, forward, clock, clipmap, renderer, and event sink"
    )]
    fn fire_lightning(
        &mut self,
        eye: [f32; 3],
        muzzle: [f32; 3],
        forward: [f32; 3],
        now_ms: i32,
        clip: &ClipMap,
        renderer: &dyn RefExport,
        event: &mut FireEvent,
    ) {
        let mut host = ClipMapHost::new(clip);
        let lg = lightning_trace_endpoint(&mut host, eye, forward, 0);
        let hit_surface = lg.trace.fraction < 1.0
            && !lg.trace.startsolid
            && (lg.trace.surface_flags & SURF_NOIMPACT) == 0;

        self.active_lightning = Some(LightningBolt {
            start: muzzle,
            end: lg.end,
            hit_surface,
            hit_normal: lg.trace.plane.normal,
            expires_at_ms: now_ms.saturating_add(LIGHTNING_BOLT_DURATION_MS),
        });

        if hit_surface {
            event.hit_positions.push(lg.end);
            self.project_wall_mark(
                renderer,
                lg.end,
                lg.trace.plane.normal,
                now_ms,
                MarkSpec {
                    kind: MarkKind::Hole,
                    fade_mode: MarkFadeMode::Color,
                    radius: 12.0,
                    color: [1.0, 1.0, 1.0, 1.0],
                    fallback: MarkFallback::SurfaceQuad,
                },
            );
        }
    }

    fn spawn_bullet_spark(
        &mut self,
        pos: [f32; 3],
        normal: [f32; 3],
        now_ms: i32,
        start_radius: f32,
        end_radius: f32,
        light_mode: LightContribution,
    ) {
        let rotation = self.next_random_angle_deg();
        let light_intensity = match light_mode {
            LightContribution::Enabled => 90.0,
            LightContribution::Disabled => 0.0,
        };
        self.explosions.push(ImpactExplosion {
            kind: ExplosionKind::Bullet,
            origin: vector_ma(&pos, 1.0, &normal),
            normal,
            start_time_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(250),
            start_radius,
            end_radius,
            rotation,
            color: [1.0, 0.90, 0.55],
            light_intensity,
            light_color: [1.0, 0.85, 0.35],
        });
    }

    fn spawn_projectile_detonation(
        &mut self,
        kind: ProjectileKind,
        pos: [f32; 3],
        normal: [f32; 3],
        fallback: MarkFallback,
        now_ms: i32,
        renderer: &dyn RefExport,
    ) {
        let (exp_kind, duration_ms, start_r, end_r, color, light, light_color, mark_spec) =
            match kind {
                ProjectileKind::Rocket => (
                    ExplosionKind::Rocket,
                    700,
                    16.0,
                    64.0,
                    [1.0, 0.85, 0.45],
                    300.0,
                    [1.0, 0.75, 0.1],
                    MarkSpec {
                        kind: MarkKind::Burn,
                        fade_mode: MarkFadeMode::Color,
                        radius: 64.0,
                        color: [1.0, 1.0, 1.0, 1.0],
                        fallback,
                    },
                ),
                ProjectileKind::Grenade => (
                    ExplosionKind::Grenade,
                    700,
                    16.0,
                    64.0,
                    [1.0, 0.80, 0.40],
                    300.0,
                    [1.0, 0.70, 0.1],
                    MarkSpec {
                        kind: MarkKind::Burn,
                        fade_mode: MarkFadeMode::Color,
                        radius: 64.0,
                        color: [1.0, 1.0, 1.0, 1.0],
                        fallback,
                    },
                ),
                ProjectileKind::Plasma => (
                    ExplosionKind::Plasma,
                    300,
                    8.0,
                    24.0,
                    [0.45, 0.80, 1.0],
                    160.0,
                    [0.35, 0.75, 1.0],
                    MarkSpec {
                        kind: MarkKind::Plasma,
                        fade_mode: MarkFadeMode::Alpha,
                        radius: 16.0,
                        color: [1.0, 1.0, 1.0, 1.0],
                        fallback,
                    },
                ),
                ProjectileKind::Bfg => (
                    ExplosionKind::Bfg,
                    800,
                    24.0,
                    96.0,
                    [0.50, 1.0, 0.55],
                    350.0,
                    [0.35, 1.0, 0.45],
                    MarkSpec {
                        kind: MarkKind::Burn,
                        fade_mode: MarkFadeMode::Color,
                        radius: 32.0,
                        color: [1.0, 1.0, 1.0, 1.0],
                        fallback,
                    },
                ),
            };

        let rotation = self.next_random_angle_deg();
        self.explosions.push(ImpactExplosion {
            kind: exp_kind,
            origin: vector_ma(&pos, 6.0, &normal),
            normal,
            start_time_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(duration_ms),
            start_radius: start_r,
            end_radius: end_r,
            rotation,
            color,
            light_intensity: light,
            light_color,
        });

        self.project_wall_mark(renderer, pos, normal, now_ms, mark_spec);
    }

    fn project_wall_mark(
        &mut self,
        renderer: &dyn RefExport,
        origin: [f32; 3],
        normal: [f32; 3],
        now_ms: i32,
        spec: MarkSpec,
    ) {
        if self.marks_mode == WallMarksMode::Disabled || spec.radius <= 0.0 {
            return;
        }
        let (norm_len, axis0) = vector_normalize2(&normal);
        if norm_len <= 0.0 {
            return;
        }

        let orientation_deg = self.next_random_angle_deg();
        let perp = perpendicular_vector(&axis0);
        let axis2 = rotate_point_around_vector(&axis0, &perp, orientation_deg);
        let axis1 = cross_product(&axis0, &axis2);

        let original_points = build_decal_quad(origin, axis1, axis2, spec.radius);
        let projection = vector_scale(&axis0, -MARK_PROJECTION_DEPTH);

        let (points, fragments) = renderer.mark_fragments(
            &original_points,
            projection,
            MAX_MARK_POINTS_PER_IMPACT,
            MAX_MARK_FRAGMENTS_PER_IMPACT,
        );

        let tex_coord_scale = 0.5 / spec.radius;
        let base_modulate = [
            float_to_u8(spec.color[0]),
            float_to_u8(spec.color[1]),
            float_to_u8(spec.color[2]),
            float_to_u8(spec.color[3]),
        ];

        if fragments.is_empty() {
            if spec.fallback == MarkFallback::SurfaceQuad {
                self.push_fallback_wall_quad(original_points, axis0, base_modulate, now_ms, spec);
            }
            return;
        }

        for frag in fragments {
            let vert_count = frag.num_points.min(MAX_VERTS_ON_POLY);
            if vert_count < 3 {
                continue;
            }
            let Some(end_idx) = frag.first_point.checked_add(vert_count) else {
                continue;
            };
            let Some(frag_points) = points.get(frag.first_point..end_idx) else {
                continue;
            };

            let mut verts = Vec::with_capacity(vert_count);
            for &xyz in frag_points {
                let d = vector_subtract(&xyz, &origin);
                let s = 0.5 + dot_product(&d, &axis1) * tex_coord_scale;
                let t = 0.5 + dot_product(&d, &axis2) * tex_coord_scale;
                verts.push(PolyVert {
                    xyz,
                    st: [s, t],
                    modulate: base_modulate,
                });
            }

            self.wall_marks.push(WallMark {
                kind: spec.kind,
                fade_mode: spec.fade_mode,
                spawn_time_ms: now_ms,
                expires_at_ms: now_ms.saturating_add(MARK_TOTAL_TIME_MS),
                base_color: spec.color,
                verts,
            });
        }

        self.enforce_wall_mark_cap();
    }

    fn push_fallback_wall_quad(
        &mut self,
        original_points: [[f32; 3]; 4],
        axis0: [f32; 3],
        base_modulate: [u8; 4],
        now_ms: i32,
        spec: MarkSpec,
    ) {
        let quad_uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let verts: Vec<PolyVert> = original_points
            .iter()
            .zip(quad_uvs)
            .map(|(pt, st)| PolyVert {
                xyz: vector_ma(pt, 0.25, &axis0),
                st,
                modulate: base_modulate,
            })
            .collect();
        self.wall_marks.push(WallMark {
            kind: spec.kind,
            fade_mode: spec.fade_mode,
            spawn_time_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(MARK_TOTAL_TIME_MS),
            base_color: spec.color,
            verts,
        });
        self.enforce_wall_mark_cap();
    }

    fn enforce_wall_mark_cap(&mut self) {
        if self.wall_marks.len() > MAX_WALL_MARKS {
            let excess = self.wall_marks.len() - MAX_WALL_MARKS;
            self.wall_marks.drain(..excess);
        }
    }

    fn next_random_angle_deg(&mut self) -> f32 {
        q_random(&mut self.rng_seed) * 360.0
    }

    fn submit_projectiles<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
    ) {
        for proj in &self.projectiles {
            let origin = proj.entity.current_origin;
            let vel = delta(&proj.entity.s.pos, now_ms);
            let mut axis = axis_clear();
            let (speed, dir) = vector_normalize2(&vel);
            if speed > 0.0 {
                axis[0] = dir;
            } else {
                axis[0] = [0.0, 0.0, 1.0];
            }
            let spin = if proj.entity.s.pos.tr_type == TR_STATIONARY {
                i32_to_f32(proj.entity.s.time)
            } else {
                i32_to_f32(now_ms / 4)
            };
            rotate_around_direction(&mut axis, spin);

            match proj.kind {
                ProjectileKind::Plasma => {
                    renderer.add_ref_entity_to_scene(&RefEntity {
                        re_type: RefEntityType::Sprite,
                        origin,
                        oldorigin: origin,
                        radius: 16.0,
                        custom_shader: assets.plasma_ball_shader,
                        shader_rgba: [255, 255, 255, 255],
                        ..RefEntity::default()
                    });
                    renderer.add_light_to_scene(origin, 150.0, [0.35, 0.70, 1.0]);
                }
                ProjectileKind::Rocket => {
                    if assets.rocket_model.is_valid() {
                        renderer.add_ref_entity_to_scene(&RefEntity {
                            re_type: RefEntityType::Model,
                            h_model: assets.rocket_model,
                            origin,
                            oldorigin: origin,
                            axis,
                            renderfx: RF_NOSHADOW,
                            ..RefEntity::default()
                        });
                    } else {
                        renderer.add_ref_entity_to_scene(&RefEntity {
                            re_type: RefEntityType::Sprite,
                            origin,
                            oldorigin: origin,
                            radius: 12.0,
                            custom_shader: assets.rocket_explosion_shader,
                            ..RefEntity::default()
                        });
                    }
                    renderer.add_light_to_scene(origin, 200.0, [1.0, 0.75, 0.0]);
                }
                ProjectileKind::Grenade => {
                    if assets.grenade_model.is_valid() {
                        renderer.add_ref_entity_to_scene(&RefEntity {
                            re_type: RefEntityType::Model,
                            h_model: assets.grenade_model,
                            origin,
                            oldorigin: origin,
                            axis,
                            renderfx: RF_NOSHADOW,
                            ..RefEntity::default()
                        });
                    } else {
                        renderer.add_ref_entity_to_scene(&RefEntity {
                            re_type: RefEntityType::Sprite,
                            origin,
                            oldorigin: origin,
                            radius: 10.0,
                            custom_shader: assets.grenade_explosion_shader,
                            ..RefEntity::default()
                        });
                    }
                }
                ProjectileKind::Bfg => {
                    if assets.bfg_model.is_valid() {
                        renderer.add_ref_entity_to_scene(&RefEntity {
                            re_type: RefEntityType::Model,
                            h_model: assets.bfg_model,
                            origin,
                            oldorigin: origin,
                            axis,
                            renderfx: RF_NOSHADOW,
                            ..RefEntity::default()
                        });
                    } else {
                        renderer.add_ref_entity_to_scene(&RefEntity {
                            re_type: RefEntityType::Sprite,
                            origin,
                            oldorigin: origin,
                            radius: 20.0,
                            custom_shader: assets.bfg_explosion_shader,
                            ..RefEntity::default()
                        });
                    }
                    renderer.add_light_to_scene(origin, 240.0, [0.35, 1.0, 0.45]);
                }
            }
        }
    }

    fn submit_tracers<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
        view_origin: [f32; 3],
    ) {
        if !assets.tracer_shader.is_valid() {
            return;
        }
        for tracer in &self.tracers {
            let Some((start, finish)) = tracer.segment_at(now_ms) else {
                continue;
            };
            // Submit a stretched 3-segment additive ribbon (tail taper, full-brightness core shaft,
            // head taper) in two concentric additive passes (outer golden glow + hot inner core)
            // using the authentic `gfx/misc/tracer` (`tracer2.jpg`, `GL_ONE GL_ONE`) shader so
            // bullet streaks remain crisp and unmistakably visible at both close and long range.
            for scale in [TRACER_GLOW_WIDTH_SCALE, TRACER_CORE_WIDTH_SCALE] {
                let Some(segments) = build_tracer_ribbon_segments(
                    start,
                    finish,
                    tracer.dir,
                    tracer.width * scale,
                    view_origin,
                ) else {
                    continue;
                };
                for quad in &segments {
                    renderer.add_poly_to_scene(assets.tracer_shader, quad);
                }
            }
        }
    }

    fn submit_rail_trails<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
    ) {
        for trail in &self.rail_trails {
            if now_ms >= trail.expires_at_ms {
                continue;
            }
            let duration = trail
                .expires_at_ms
                .saturating_sub(trail.start_time_ms)
                .max(1);
            let remaining = trail.expires_at_ms.saturating_sub(now_ms).max(0);
            let fade = (i32_to_f32(remaining) / i32_to_f32(duration)).clamp(0.0, 1.0);
            let rgba = [
                float_to_u8(trail.color[0] * fade),
                float_to_u8(trail.color[1] * fade),
                float_to_u8(trail.color[2] * fade),
                255,
            ];
            let shader_time = i32_to_f32(trail.start_time_ms) * 0.001;

            renderer.add_ref_entity_to_scene(&RefEntity {
                re_type: RefEntityType::RailCore,
                origin: trail.start,
                oldorigin: trail.end,
                custom_shader: assets.rail_core_shader,
                shader_rgba: rgba,
                shader_time,
                radius: 4.0,
                ..RefEntity::default()
            });
            renderer.add_ref_entity_to_scene(&RefEntity {
                re_type: RefEntityType::RailRings,
                origin: trail.start,
                oldorigin: trail.end,
                custom_shader: assets.rail_rings_shader,
                shader_rgba: rgba,
                shader_time,
                radius: 8.0,
                ..RefEntity::default()
            });
        }
    }

    fn submit_lightning<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
        viewmodel_handle: QHandle,
        vm_origin: [f32; 3],
        vm_axis: [[f32; 3]; 3],
    ) {
        let Some(bolt) = self.active_lightning else {
            return;
        };
        if now_ms >= bolt.expires_at_ms {
            return;
        }

        let beam_start = if self.last_fired_slot == Some(WeaponSlot::LightningGun) {
            if viewmodel_handle.is_valid()
                && let Some(tag) = renderer.lerp_tag(viewmodel_handle, 0, 0, 0.0, "tag_flash")
            {
                position_on_tag(vm_origin, vm_axis, tag).0
            } else if !viewmodel_handle.is_valid() {
                // `cg_drawGun 0` special case (`CG_AddViewWeapon` in `cg_weapons.c`).
                vector_ma(&vm_origin, -8.0, &vm_axis[2])
            } else {
                bolt.start
            }
        } else {
            bolt.start
        };

        renderer.add_ref_entity_to_scene(&RefEntity {
            re_type: RefEntityType::Lightning,
            origin: beam_start,
            oldorigin: bolt.end,
            custom_shader: assets.lightning_shader,
            shader_rgba: [255, 255, 255, 255],
            ..RefEntity::default()
        });

        if bolt.hit_surface {
            renderer.add_light_to_scene(bolt.end, 160.0, [0.55, 0.70, 1.0]);
            if assets.lightning_impact_model.is_valid() {
                let (_, beam_dir) = vector_normalize2(&vector_subtract(&bolt.end, &beam_start));
                let crackle_origin = vector_ma(&bolt.end, -12.0, &beam_dir);
                let spin_deg = i32_to_f32((now_ms.wrapping_mul(3)) % 360);
                let crackle_axis = angles_to_axis(&[spin_deg, spin_deg * 0.5, 0.0]);
                renderer.add_ref_entity_to_scene(&RefEntity {
                    re_type: RefEntityType::Model,
                    h_model: assets.lightning_impact_model,
                    origin: crackle_origin,
                    oldorigin: crackle_origin,
                    axis: crackle_axis,
                    renderfx: RF_NOSHADOW,
                    ..RefEntity::default()
                });
            }
        }
    }

    fn submit_explosions<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
    ) {
        for exp in &self.explosions {
            if now_ms >= exp.expires_at_ms {
                continue;
            }
            let duration = exp.expires_at_ms.saturating_sub(exp.start_time_ms).max(1);
            let elapsed = now_ms.saturating_sub(exp.start_time_ms).max(0);
            let frac = (i32_to_f32(elapsed) / i32_to_f32(duration)).clamp(0.0, 1.0);
            let radius = exp.start_radius + (exp.end_radius - exp.start_radius) * frac;
            let fade = (1.0 - frac).clamp(0.0, 1.0);
            let rgba = [
                float_to_u8(exp.color[0] * fade),
                float_to_u8(exp.color[1] * fade),
                float_to_u8(exp.color[2] * fade),
                float_to_u8(fade),
            ];
            let shader = assets.explosion_shader(exp.kind);

            if exp.kind == ExplosionKind::Bullet && assets.bullet_flash_model.is_valid() {
                let mut axis = axis_clear();
                let (norm_len, unit_normal) = vector_normalize2(&exp.normal);
                if norm_len > 0.0 {
                    axis[0] = unit_normal;
                    rotate_around_direction(&mut axis, exp.rotation);
                }
                renderer.add_ref_entity_to_scene(&RefEntity {
                    re_type: RefEntityType::Model,
                    h_model: assets.bullet_flash_model,
                    origin: exp.origin,
                    oldorigin: exp.origin,
                    axis,
                    custom_shader: shader,
                    shader_rgba: rgba,
                    shader_time: i32_to_f32(exp.start_time_ms) * 0.001,
                    renderfx: RF_NOSHADOW,
                    ..RefEntity::default()
                });
            } else {
                renderer.add_ref_entity_to_scene(&RefEntity {
                    re_type: RefEntityType::Sprite,
                    origin: exp.origin,
                    oldorigin: exp.origin,
                    radius,
                    rotation: exp.rotation,
                    custom_shader: shader,
                    shader_rgba: rgba,
                    shader_time: i32_to_f32(exp.start_time_ms) * 0.001,
                    ..RefEntity::default()
                });
            }

            if exp.light_intensity > 0.0 {
                let intensity = exp.light_intensity * fade;
                if intensity > 1.0 {
                    renderer.add_light_to_scene(exp.origin, intensity, exp.light_color);
                }
            }
        }
    }

    fn submit_wall_marks<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
    ) {
        if self.marks_mode == WallMarksMode::Disabled {
            return;
        }
        for mark in &self.wall_marks {
            if now_ms >= mark.expires_at_ms || mark.verts.len() < 3 {
                continue;
            }
            let shader = assets.mark_shader(mark.kind);
            if !shader.is_valid() {
                continue;
            }
            let remaining = mark.expires_at_ms.saturating_sub(now_ms).max(0);
            if remaining >= MARK_FADE_TIME_MS {
                renderer.add_poly_to_scene(shader, &mark.verts);
            } else {
                let fade = (i32_to_f32(remaining) / i32_to_f32(MARK_FADE_TIME_MS)).clamp(0.0, 1.0);
                let faded: Vec<PolyVert> = mark
                    .verts
                    .iter()
                    .map(|vert| {
                        let mut v = *vert;
                        match mark.fade_mode {
                            MarkFadeMode::Alpha => {
                                v.modulate[3] = float_to_u8(mark.base_color[3] * fade);
                            }
                            MarkFadeMode::Color => {
                                v.modulate[0] = float_to_u8(mark.base_color[0] * fade);
                                v.modulate[1] = float_to_u8(mark.base_color[1] * fade);
                                v.modulate[2] = float_to_u8(mark.base_color[2] * fade);
                            }
                        }
                        v
                    })
                    .collect();
                renderer.add_poly_to_scene(shader, &faded);
            }
        }
    }

    fn submit_muzzle_flash<R: RefExport>(
        &self,
        renderer: &mut R,
        assets: &WeaponAssets,
        now_ms: i32,
        viewmodel_handle: QHandle,
        vm_origin: [f32; 3],
        vm_axis: [[f32; 3]; 3],
    ) {
        if now_ms >= self.muzzle_flash_until_ms || !viewmodel_handle.is_valid() {
            return;
        }
        let Some(slot) = self.last_fired_slot else {
            return;
        };

        let mut roll_seed = now_ms.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let roll_deg = q_crandom(&mut roll_seed) * 10.0_f32;
        let roll_axis = angles_to_axis(&[0.0, 0.0, roll_deg]);

        let (flash_origin, flash_axis) =
            if let Some(tag) = renderer.lerp_tag(viewmodel_handle, 0, 0, 0.0, "tag_flash") {
                let mut origin = vm_origin;
                for i in 0..3 {
                    origin = vector_ma(&origin, tag.origin[i], &vm_axis[i]);
                }
                let temp_axis = matrix_multiply(&roll_axis, &tag.axis);
                let axis = matrix_multiply(&temp_axis, &vm_axis);
                (origin, axis)
            } else {
                (
                    vector_ma(&vm_origin, 16.0, &vm_axis[0]),
                    matrix_multiply(&roll_axis, &vm_axis),
                )
            };

        let flash_model = assets.flash_models[slot.index()];
        if flash_model.is_valid() {
            let shader_rgba = if slot == WeaponSlot::Railgun {
                [
                    float_to_u8(RAIL_COLOR[0]),
                    float_to_u8(RAIL_COLOR[1]),
                    float_to_u8(RAIL_COLOR[2]),
                    255,
                ]
            } else {
                [255, 255, 255, 255]
            };
            renderer.add_ref_entity_to_scene(&RefEntity {
                re_type: RefEntityType::Model,
                h_model: flash_model,
                origin: flash_origin,
                oldorigin: flash_origin,
                axis: flash_axis,
                renderfx: RF_DEPTHHACK | RF_FIRST_PERSON | RF_MINLIGHT | RF_NOSHADOW,
                shader_rgba,
                ..RefEntity::default()
            });
        }

        renderer.add_light_to_scene(flash_origin, 300.0, slot.flash_dlight_color());
    }
}

/// Outer additive glow width multiplier relative to `cg_tracerWidth`.
const TRACER_GLOW_WIDTH_SCALE: f32 = 0.75;
/// Inner incandescent core width multiplier relative to `cg_tracerWidth`.
const TRACER_CORE_WIDTH_SCALE: f32 = 0.35;

/// Computes the world-space first-person Machine Gun barrel origin for bullet tracers
/// (`eye + forward*18 + right*3.5 - up*7.5`), pulling back cleanly if geometry sits closer.
fn compute_tracer_muzzle_origin(
    eye: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    clip: &ClipMap,
) -> [f32; 3] {
    let desired = vector_ma(
        &vector_ma(&vector_ma(&eye, 18.0, &forward), 3.5, &right),
        -7.5,
        &up,
    );
    let mut host = ClipMapHost::new(clip);
    let (tr, _) = host.trace(eye, desired, [0.0; 3], [0.0; 3], 0, MASK_SHOT);
    if tr.fraction < 1.0 && !tr.startsolid {
        let mut dir = vector_subtract(&desired, &eye);
        if vector_normalize(&mut dir) > 0.0 {
            return vector_ma(&tr.endpos, -1.0, &dir);
        }
        return tr.endpos;
    }
    desired
}

/// Computes the world-space projectile muzzle origin (`eye + forward*14 + right*4 - up*3`),
/// pulling back cleanly along the eye-to-muzzle trace if an obstacle sits closer than 14 units.
fn compute_muzzle_origin(
    eye: [f32; 3],
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    clip: &ClipMap,
) -> [f32; 3] {
    let desired = vector_ma(
        &vector_ma(
            &vector_ma(&eye, MUZZLE_FORWARD_OFFSET, &forward),
            4.0,
            &right,
        ),
        -3.0,
        &up,
    );
    let mut host = ClipMapHost::new(clip);
    let (tr, _) = host.trace(eye, desired, [0.0; 3], [0.0; 3], 0, MASK_SHOT);
    if tr.fraction < 1.0 && !tr.startsolid {
        let mut dir = vector_subtract(&desired, &eye);
        if vector_normalize(&mut dir) > 0.0 {
            return vector_ma(&tr.endpos, -1.0, &dir);
        }
        return tr.endpos;
    }
    desired
}

#[expect(
    clippy::too_many_arguments,
    reason = "splash damage helper threads detonation geometry, MissileSpec, player hull, ClipMap, and outcome accumulator"
)]
fn apply_splash_to_player(
    explosion_origin: [f32; 3],
    impact_normal: [f32; 3],
    spec: MissileSpec,
    player_origin: [f32; 3],
    player_mins: [f32; 3],
    player_maxs: [f32; 3],
    clip: &ClipMap,
    outcome: &mut StepWeaponsOutcome,
) {
    if spec.splash_damage <= 0 || spec.splash_radius <= 0 {
        return;
    }
    let Some((points, dir)) = radius_damage_points(
        explosion_origin,
        player_origin,
        player_mins,
        player_maxs,
        i32_to_f32(spec.splash_damage),
        i32_to_f32(spec.splash_radius),
    ) else {
        return;
    };

    let absmin = vector_add(&player_origin, &player_mins);
    let absmax = vector_add(&player_origin, &player_maxs);
    let mut host = ClipMapHost::new(clip);
    let has_los = can_damage(&mut host, 0, absmin, absmax, explosion_origin)
        || (vector_normalize2(&impact_normal).0 > 0.0
            && can_damage(
                &mut host,
                0,
                absmin,
                absmax,
                vector_ma(&explosion_origin, 1.0, &impact_normal),
            ));
    if !has_los {
        return;
    }

    let raw_points = f32_to_i32_trunc(points).max(0);
    // Authentic Q3A `G_Damage`: full `raw_points` drives rocket-jump knockback,
    // while self-damage is halved (`damage *= 0.5`, minimum 1).
    let self_damage_input = raw_points / 2;
    let dmg = compute_damage(
        1000,
        0,
        self_damage_input,
        raw_points,
        dir,
        DAMAGE_RADIUS,
        DEFAULT_PLAYER_MASS,
    );
    outcome.knockback_velocity = vector_add(&outcome.knockback_velocity, &dmg.knockback_vel);
    outcome.self_damage = outcome
        .self_damage
        .saturating_add(dmg.health_delta.saturating_neg());
}

fn find_projectile_target_hit(
    start: [f32; 3],
    end: [f32; 3],
    targets: &[ProjectileTargetBox],
) -> Option<(usize, [f32; 3], [f32; 3])> {
    if targets.is_empty() {
        return None;
    }
    let dir = vector_subtract(&end, &start);
    let mut best: Option<(usize, f32, [f32; 3], [f32; 3])> = None;
    for target in targets {
        let Some((t, hit_pos)) = segment_aabb_hit(start, dir, target.mins, target.maxs) else {
            continue;
        };
        if best.is_none_or(|(_, best_t, _, _)| t < best_t) {
            let (len, unit_dir) = vector_normalize2(&dir);
            let normal = if len > 1.0e-5 {
                [-unit_dir[0], -unit_dir[1], -unit_dir[2]]
            } else {
                [0.0, 0.0, 1.0]
            };
            best = Some((target.target_id, t, hit_pos, normal));
        }
    }
    best.map(|(id, _, pos, normal)| (id, pos, normal))
}

fn segment_aabb_hit(
    start: [f32; 3],
    dir: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> Option<(f32, [f32; 3])> {
    let mut tmin = 0.0_f32;
    let mut tmax = 1.0_f32;
    for axis in 0..3 {
        if dir[axis].abs() < 1.0e-6 {
            if start[axis] < mins[axis] || start[axis] > maxs[axis] {
                return None;
            }
        } else {
            let inv_d = 1.0 / dir[axis];
            let mut t1 = (mins[axis] - start[axis]) * inv_d;
            let mut t2 = (maxs[axis] - start[axis]) * inv_d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return None;
            }
        }
    }
    let hit = vector_ma(&start, tmin, &dir);
    Some((tmin, hit))
}

/// Builds a 3-segment camera-facing ribbon (tail fade, bright stretched core shaft, head taper)
/// sampling the bright golden center band of `gfx/misc/tracer2.jpg` (`16x16` radial glow)
/// smoothly across the full streak length.
fn build_tracer_ribbon_segments(
    start: [f32; 3],
    finish: [f32; 3],
    dir: [f32; 3],
    width: f32,
    view_origin: [f32; 3],
) -> Option<[[PolyVert; 4]; 3]> {
    const S_MIN: f32 = 0.08;
    const S_MAX: f32 = 0.92;

    if !width.is_finite() || width <= 0.0 {
        return None;
    }
    let (dir_len, unit_dir) = vector_normalize2(&dir);
    if dir_len <= 0.0 {
        return None;
    }
    let mid = [
        f32::midpoint(start[0], finish[0]),
        f32::midpoint(start[1], finish[1]),
        f32::midpoint(start[2], finish[2]),
    ];
    let to_camera = vector_subtract(&view_origin, &mid);
    let raw_right = cross_product(&to_camera, &unit_dir);
    let (right_len, unit_right) = vector_normalize2(&raw_right);
    let right = if right_len > 1.0e-5 {
        unit_right
    } else {
        perpendicular_vector(&unit_dir)
    };

    let span = vector_subtract(&finish, &start);
    let p0 = start;
    let p1 = vector_ma(&start, 0.22, &span);
    let p2 = vector_ma(&start, 0.78, &span);
    let p3 = finish;

    let modulate = [255, 255, 255, 255];

    let make_seg = |a: [f32; 3], b: [f32; 3], t0: f32, t1: f32| -> [PolyVert; 4] {
        [
            PolyVert {
                xyz: vector_ma(&a, width, &right),
                st: [S_MIN, t0],
                modulate,
            },
            PolyVert {
                xyz: vector_ma(&a, -width, &right),
                st: [S_MAX, t0],
                modulate,
            },
            PolyVert {
                xyz: vector_ma(&b, -width, &right),
                st: [S_MAX, t1],
                modulate,
            },
            PolyVert {
                xyz: vector_ma(&b, width, &right),
                st: [S_MIN, t1],
                modulate,
            },
        ]
    };

    Some([
        make_seg(p0, p1, 0.05, 0.46),
        make_seg(p1, p2, 0.46, 0.54),
        make_seg(p2, p3, 0.54, 0.95),
    ])
}

/// Builds the camera-facing 4-vertex ribbon quad matching `CG_Tracer` (`cg_weapons.c`).
///
/// The ribbon lateral axis is `right = normalize(cross(view_origin - start, dir))` (falling back
/// to an arbitrary perpendicular to `dir` when the camera lies directly on the shot ray), so the
/// quad normal faces `view_origin`.
#[cfg(test)]
pub(crate) fn build_tracer_quad(
    start: [f32; 3],
    finish: [f32; 3],
    dir: [f32; 3],
    width: f32,
    view_origin: [f32; 3],
) -> Option<[PolyVert; 4]> {
    // `gfx/misc/tracer2.jpg` is a 16x16 radial glow whose outer ~2px border is pure black;
    // framing UVs to `[0.15, 0.85]` preserves the smooth fade to zero at all edges while
    // filling the ribbon with the bright golden tracer core.
    const UV_MIN: f32 = 0.15;
    const UV_MAX: f32 = 0.85;

    if !width.is_finite() || width <= 0.0 {
        return None;
    }
    let (dir_len, unit_dir) = vector_normalize2(&dir);
    if dir_len <= 0.0 {
        return None;
    }
    let to_camera = vector_subtract(&view_origin, &start);
    let raw_right = cross_product(&to_camera, &unit_dir);
    let (right_len, unit_right) = vector_normalize2(&raw_right);
    let right = if right_len > 1.0e-5 {
        unit_right
    } else {
        perpendicular_vector(&unit_dir)
    };

    let modulate = [255, 255, 255, 255];
    Some([
        PolyVert {
            xyz: vector_ma(&start, width, &right),
            st: [UV_MIN, UV_MIN],
            modulate,
        },
        PolyVert {
            xyz: vector_ma(&start, -width, &right),
            st: [UV_MAX, UV_MIN],
            modulate,
        },
        PolyVert {
            xyz: vector_ma(&finish, -width, &right),
            st: [UV_MAX, UV_MAX],
            modulate,
        },
        PolyVert {
            xyz: vector_ma(&finish, width, &right),
            st: [UV_MIN, UV_MAX],
            modulate,
        },
    ])
}

/// Builds the 4-corner planar decal quad matching `CG_ImpactMark`.
fn build_decal_quad(origin: [f32; 3], axis1: [f32; 3], axis2: [f32; 3], r: f32) -> [[f32; 3]; 4] {
    [
        [
            origin[0] - r * axis1[0] - r * axis2[0],
            origin[1] - r * axis1[1] - r * axis2[1],
            origin[2] - r * axis1[2] - r * axis2[2],
        ],
        [
            origin[0] + r * axis1[0] - r * axis2[0],
            origin[1] + r * axis1[1] - r * axis2[1],
            origin[2] + r * axis1[2] - r * axis2[2],
        ],
        [
            origin[0] + r * axis1[0] + r * axis2[0],
            origin[1] + r * axis1[1] + r * axis2[1],
            origin[2] + r * axis1[2] + r * axis2[2],
        ],
        [
            origin[0] - r * axis1[0] + r * axis2[0],
            origin[1] - r * axis1[1] + r * axis2[1],
            origin[2] - r * axis1[2] + r * axis2[2],
        ],
    ]
}

/// Transform a local MD3 tag [`Orientation`] into world space on a parent entity (`CG_PositionEntityOnTag`).
fn position_on_tag(
    parent_origin: [f32; 3],
    parent_axis: [[f32; 3]; 3],
    tag: Orientation,
) -> ([f32; 3], [[f32; 3]; 3]) {
    let mut origin = parent_origin;
    for i in 0..3 {
        origin = vector_ma(&origin, tag.origin[i], &parent_axis[i]);
    }
    let axis = matrix_multiply(&tag.axis, &parent_axis);
    (origin, axis)
}

/// Lossless-style split conversion from `i32` to `f32` without `as` casts.
fn i32_to_f32(value: i32) -> f32 {
    let hi = i16::try_from(value >> 16).unwrap_or(0);
    let lo = u16::try_from(value & 0xffff).unwrap_or(0);
    f32::from(hi) * 65536.0 + f32::from(lo)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "bounded finite splash damage points truncated to i32 matching C (int)points"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(-1_000_000.0, 1_000_000.0).trunc() as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped [0.0, 1.0] color channel scaled to u8"
)]
fn float_to_u8(channel: f32) -> u8 {
    if !channel.is_finite() {
        return 255;
    }
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Public helper exposing current projectile position evaluation for diagnostics/tests.
#[cfg(test)]
pub(crate) fn evaluate_projectile_origin(projectile: &ActiveProjectile, now_ms: i32) -> [f32; 3] {
    eval(&projectile.entity.s.pos, now_ms)
}

/// Public helper exposing Q3A combat radius damage constants for callers.
#[cfg(test)]
pub(crate) const fn splash_knockback_scale() -> f32 {
    g_combat::DEFAULT_KNOCKBACK_SCALE
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_game::bg_misc::{TR_GRAVITY, TR_LINEAR};
    use ioq3_game::bg_pmove::PmoveHost;
    use ioq3_game::bg_public::{
        DEFAULT_VIEWHEIGHT, EF_BOUNCE_HALF, MASK_SOLID, MINS_Z, PLAYER_WIDTH, WP_BFG, WP_GAUNTLET,
        WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_PLASMAGUN, WP_RAILGUN,
        WP_ROCKET_LAUNCHER, WP_SHOTGUN,
    };
    use ioq3_game::g_spawn::{parse_entity_lump, spawn_vector};
    use ioq3_game::g_weapon::ClipMapHost;
    use ioq3_qcommon::cm_load::ClipMap;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::q_math::{
        angle_vectors, axis_clear, cross_product, dot_product, vector_length, vector_normalize2,
        vector_subtract,
    };
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::{
        EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, Q3Renderer, QHandle, RefDef,
        RefEntity, RefEntityType, RefExport, StereoFrame,
    };

    use super::{
        DEFAULT_TRACER_CHANCE, DEFAULT_TRACER_LENGTH, DEFAULT_TRACER_WIDTH, ExplosionKind,
        INFINITE_AMMO, MARK_TOTAL_TIME_MS, MAX_AMMO, MAX_WALL_MARKS, MarkFadeMode, MarkKind,
        RAIL_TRAIL_DURATION_MS, TRACER_MAX_LIFETIME_MS, TRACER_MUZZLE_CLEARANCE, TracerConfig,
        WallMark, WeaponAssets, WeaponSlot, WeaponSystem, build_tracer_quad,
        evaluate_projectile_origin, position_on_tag, splash_knockback_scale,
    };
    use crate::weapon_select::{WEAPON_SLOT_COUNT, model_for_slot};

    const PLAYER_MINS: [f32; 3] = [-PLAYER_WIDTH, -PLAYER_WIDTH, MINS_Z];
    const PLAYER_MAXS: [f32; 3] = [PLAYER_WIDTH, PLAYER_WIDTH, 32.0];

    /// Transparent `RefExport` wrapper around `Q3Renderer<MockGl>` that records submitted
    /// scene entities, wall mark polygons, and dynamic lights while exercising the real renderer.
    struct RecordingRenderer {
        inner: Q3Renderer<MockGl>,
        entities: Vec<RefEntity>,
        polys: Vec<(QHandle, Vec<PolyVert>)>,
        lights: Vec<([f32; 3], f32, [f32; 3])>,
    }

    impl RecordingRenderer {
        fn new(inner: Q3Renderer<MockGl>) -> Self {
            Self {
                inner,
                entities: Vec::new(),
                polys: Vec::new(),
                lights: Vec::new(),
            }
        }

        fn clear_recorded(&mut self) {
            self.entities.clear();
            self.polys.clear();
            self.lights.clear();
        }
    }

    impl RefExport for RecordingRenderer {
        fn begin_registration(&mut self) -> GlConfig {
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
            self.clear_recorded();
            self.inner.clear_scene();
        }
        fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
            self.entities.push(*entity);
            self.inner.add_ref_entity_to_scene(entity);
        }
        fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert]) {
            self.polys.push((shader, verts.to_vec()));
            self.inner.add_poly_to_scene(shader, verts);
        }
        fn light_for_point(&self, point: [f32; 3]) -> Option<EntityLight> {
            self.inner.light_for_point(point)
        }
        fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((org, intensity, rgb));
            self.inner.add_light_to_scene(org, intensity, rgb);
        }
        fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((org, intensity, rgb));
            self.inner.add_additive_light_to_scene(org, intensity, rgb);
        }
        fn render_scene(&mut self, refdef: &RefDef) {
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
        fn begin_frame(&mut self, stereo_frame: StereoFrame) {
            self.inner.begin_frame(stereo_frame);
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
        ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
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
        fn remap_shader(&mut self, old_shader: &str, new_shader: &str, time_offset: &str) {
            self.inner.remap_shader(old_shader, new_shader, time_offset);
        }
        fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
            self.inner.in_pvs(p1, p2)
        }
    }

    struct Q3Dm1Fixture {
        clip: ClipMap,
        renderer: RecordingRenderer,
        assets: WeaponAssets,
        player_origin: [f32; 3],
        eye: [f32; 3],
    }

    fn load_q3dm1_fixture() -> Option<Q3Dm1Fixture> {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!("skipping q3dm1 weapons test: {DEFAULT_BASEDIR} missing");
            return None;
        }
        let paks = Arc::new(PakSet::open(basedir).expect("open baseq3 pak set"));
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load maps/q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("parse q3dm1 ClipMap");
        let mut inner =
            Q3Renderer::from_pak_set(MockGl::new(), paks, 640, 480).expect("init Q3Renderer");
        inner
            .load_world_bytes(&bsp_bytes)
            .expect("load q3dm1 into Q3Renderer");
        let mut renderer = RecordingRenderer::new(inner);
        let assets = WeaponAssets::register(&mut renderer);

        // Locate a real info_player_deathmatch spawn and drop to floor.
        let spawn = parse_entity_lump(&clip.entity_string)
            .into_iter()
            .find_map(|vars| {
                let classname = vars.get("classname")?;
                if classname.eq_ignore_ascii_case("info_player_deathmatch") {
                    let (origin, has) = spawn_vector(&vars, "origin", "0 0 0");
                    has.then_some(origin)
                } else {
                    None
                }
            })
            .expect("q3dm1 must have an info_player_deathmatch spawn");

        let mut host = ClipMapHost::new(&clip);
        let lifted = [spawn[0], spawn[1], spawn[2] + 9.0];
        let (floor_tr, _) = host.trace(
            lifted,
            [lifted[0], lifted[1], lifted[2] - 256.0],
            PLAYER_MINS,
            PLAYER_MAXS,
            0,
            MASK_SOLID,
        );
        assert!(
            !floor_tr.startsolid && floor_tr.fraction < 1.0,
            "q3dm1 spawn {spawn:?} must drop cleanly onto solid floor (got {floor_tr:?})"
        );
        let player_origin = floor_tr.endpos;
        let eye = [
            player_origin[0],
            player_origin[1],
            player_origin[2] + DEFAULT_VIEWHEIGHT,
        ];

        Some(Q3Dm1Fixture {
            clip,
            renderer,
            assets,
            player_origin,
            eye,
        })
    }

    /// Find an unobstructed horizontal yaw angle facing a solid wall within `min_dist..=max_dist`.
    fn find_wall_aim(clip: &ClipMap, eye: [f32; 3], min_dist: f32, max_dist: f32) -> (f32, f32) {
        let mut host = ClipMapHost::new(clip);
        for step in 0..36 {
            let yaw = f32::from(u16::try_from(step * 10).expect("yaw fits u16"));
            let (fwd, _, _) = angle_vectors(&[0.0, yaw, 0.0]);
            let end = [
                eye[0] + fwd[0] * 4096.0,
                eye[1] + fwd[1] * 4096.0,
                eye[2] + fwd[2] * 4096.0,
            ];
            let (tr, _) = host.trace(eye, end, [0.0; 3], [0.0; 3], 0, MASK_SOLID);
            if tr.fraction < 1.0 && !tr.startsolid && (tr.surface_flags & 0x10) == 0 {
                let dist = vector_length(&vector_subtract(&tr.endpos, &eye));
                if dist >= min_dist && dist <= max_dist {
                    return (yaw, dist);
                }
            }
        }
        panic!("expected a solid wall within {min_dist}..={max_dist} units of spawn {eye:?}");
    }

    #[test]
    fn weapon_slots_match_q3a_specs_and_wp_mapping() {
        let expected_rates = [400, 100, 1000, 800, 800, 1500, 50, 100, 200];
        let expected_ammo = [-1, 100, 10, 10, 10, 10, 100, 50, 20];
        let expected_wp = [
            WP_GAUNTLET,
            WP_MACHINEGUN,
            WP_SHOTGUN,
            WP_GRENADE_LAUNCHER,
            WP_ROCKET_LAUNCHER,
            WP_RAILGUN,
            WP_LIGHTNING,
            WP_PLASMAGUN,
            WP_BFG,
        ];

        assert_eq!(
            WeaponSlot::ALL.len(),
            WEAPON_SLOT_COUNT,
            "WeaponSlot::ALL must match WEAPON_SLOT_COUNT"
        );
        assert!(
            (splash_knockback_scale() - 1000.0).abs() < 1e-3,
            "Q3A g_knockback scale should be 1000"
        );

        for idx in 0..WEAPON_SLOT_COUNT {
            let slot = WeaponSlot::from_index(idx).expect("valid slot index");
            assert_eq!(slot.index(), idx, "slot index mismatch at {idx}");
            assert_eq!(
                slot.fire_interval_ms(),
                expected_rates[idx],
                "fire rate mismatch for {}",
                slot.name()
            );
            assert_eq!(
                slot.starting_ammo(),
                expected_ammo[idx],
                "starting ammo mismatch for {}",
                slot.name()
            );
            assert_eq!(
                slot.wp_id(),
                expected_wp[idx],
                "WP_* id mismatch for {}",
                slot.name()
            );
            assert_eq!(
                WeaponSlot::from_wp_id(expected_wp[idx]),
                Some(slot),
                "from_wp_id roundtrip mismatch for {}",
                slot.name()
            );
            assert!(
                !model_for_slot(idx).is_empty(),
                "weapon_select path must be non-empty for slot {idx}"
            );
            assert!(
                slot.flash_model_path().ends_with("_flash.md3"),
                "flash model path should end with _flash.md3 for {}",
                slot.name()
            );
        }
        assert_eq!(WeaponSlot::from_index(9), None, "slot 9 is out of range");
        assert_eq!(WeaponSlot::from_wp_id(0), None, "WP_NONE maps to None");
    }

    #[test]
    fn cooldown_and_ammo_deduction() {
        let clip = ClipMap::default();
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let (fwd, right, up) = angle_vectors(&[0.0, 0.0, 0.0]);
        let eye = [0.0, 0.0, 50.0];

        let mut ws = WeaponSystem::all_weapons();
        assert_eq!(
            ws.ammo_for_slot(WeaponSlot::Gauntlet.index()),
            INFINITE_AMMO,
            "gauntlet starts with infinite ammo"
        );
        assert_eq!(
            ws.ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            10,
            "rocket launcher starts with 10 rockets"
        );
        assert_eq!(
            ws.ammo_for_wp(WP_RAILGUN),
            10,
            "railgun ammo lookup by WP_RAILGUN"
        );
        assert_eq!(
            ws.ammo_for_wp(WP_LIGHTNING),
            100,
            "lightning ammo lookup by WP_LIGHTNING"
        );

        let ev = ws
            .try_fire(
                WeaponSlot::RocketLauncher.index(),
                eye,
                fwd,
                right,
                up,
                1000,
                &clip,
                &renderer,
            )
            .expect("rocket launcher should fire at t=1000");
        assert_eq!(ev.slot, WeaponSlot::RocketLauncher, "event slot");
        assert_eq!(ev.wp_id, WP_ROCKET_LAUNCHER, "event WP id");
        assert!(ev.spawned_projectile, "rocket spawns projectile");
        assert_eq!(
            ws.ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            9,
            "rocket ammo should decrement to 9"
        );
        assert_eq!(ws.next_fire_ms(), 1800, "rocket cooldown is 800ms");
        assert!(
            ws.is_muzzle_flash_active(1020),
            "muzzle flash active right after shot"
        );
        assert!(
            !ws.is_muzzle_flash_active(1100),
            "muzzle flash expires promptly"
        );

        assert!(
            !ws.can_fire(WeaponSlot::RocketLauncher.index(), 1799),
            "cannot fire 1ms before cooldown ends"
        );
        assert!(
            ws.try_fire(
                WeaponSlot::RocketLauncher.index(),
                eye,
                fwd,
                right,
                up,
                1799,
                &clip,
                &renderer,
            )
            .is_none(),
            "try_fire returns None during cooldown"
        );

        assert!(
            ws.try_fire(
                WeaponSlot::RocketLauncher.index(),
                eye,
                fwd,
                right,
                up,
                1800,
                &clip,
                &renderer,
            )
            .is_some(),
            "rocket launcher fires again at t=1800"
        );
        assert_eq!(
            ws.ammo_for_slot(WeaponSlot::RocketLauncher.index()),
            8,
            "rocket ammo should decrement to 8"
        );
    }

    #[test]
    fn empty_ammo_refusal_infinite_gauntlet_and_starter_loadout() {
        let clip = ClipMap::default();
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let (fwd, right, up) = angle_vectors(&[0.0, 0.0, 0.0]);
        let eye = [0.0, 0.0, 50.0];
        let mut ws = WeaponSystem::all_weapons();

        ws.set_ammo_for_slot(WeaponSlot::Railgun.index(), 0);
        assert!(
            !ws.can_fire(WeaponSlot::Railgun.index(), 5000),
            "railgun cannot fire with 0 ammo"
        );
        assert!(
            ws.try_fire(
                WeaponSlot::Railgun.index(),
                eye,
                fwd,
                right,
                up,
                5000,
                &clip,
                &renderer,
            )
            .is_none(),
            "empty railgun refuses fire"
        );

        let refilled = ws.give_ammo(WeaponSlot::Railgun.index(), 999);
        assert_eq!(refilled, MAX_AMMO, "give_ammo caps at MAX_AMMO");
        assert_eq!(
            ws.give_ammo_by_wp(WP_GAUNTLET, 50),
            INFINITE_AMMO,
            "gauntlet stays at INFINITE_AMMO"
        );

        for i in 0..5 {
            let t = 6000 + i * 400;
            let g_ev = ws
                .try_fire(
                    WeaponSlot::Gauntlet.index(),
                    eye,
                    fwd,
                    right,
                    up,
                    t,
                    &clip,
                    &renderer,
                )
                .expect("gauntlet should always fire off cooldown");
            assert_eq!(g_ev.slot, WeaponSlot::Gauntlet, "gauntlet event slot");
            assert_eq!(
                ws.ammo_for_slot(WeaponSlot::Gauntlet.index()),
                INFINITE_AMMO,
                "gauntlet ammo never decrements"
            );
        }

        let mut starter = WeaponSystem::starter_loadout();
        assert!(
            starter.owns_slot(WeaponSlot::Gauntlet.index()),
            "starter owns gauntlet"
        );
        assert!(
            starter.owns_slot(WeaponSlot::Machinegun.index()),
            "starter owns machinegun"
        );
        assert!(
            !starter.owns_slot(WeaponSlot::Railgun.index()),
            "starter does not own railgun"
        );
        assert_eq!(
            starter.owned_mask(),
            WeaponSlot::Gauntlet.wp_bit() | WeaponSlot::Machinegun.wp_bit(),
            "starter owned_mask bits"
        );
        assert!(
            !starter.can_fire(WeaponSlot::Railgun.index(), 100),
            "cannot fire unowned railgun"
        );
        starter.give_weapon_by_wp(WP_RAILGUN, 10);
        assert!(
            starter.owns_slot(WeaponSlot::Railgun.index()),
            "owns railgun after give_weapon_by_wp"
        );
        assert!(
            starter.can_fire(WeaponSlot::Railgun.index(), 100),
            "can fire railgun once owned with ammo"
        );
    }

    #[test]
    fn default_weapon_system_and_tdm_loadout_match_q3a_client_spawn() {
        for default_ws in [WeaponSystem::new(), WeaponSystem::default()] {
            assert_eq!(
                default_ws.owned_mask(),
                WeaponSlot::Gauntlet.wp_bit() | WeaponSlot::Machinegun.wp_bit(),
                "default WeaponSystem must only own Gauntlet + Machinegun"
            );
            assert_eq!(
                default_ws.ammo_for_slot(WeaponSlot::Gauntlet.index()),
                INFINITE_AMMO
            );
            assert_eq!(
                default_ws.ammo_for_slot(WeaponSlot::Machinegun.index()),
                100
            );
            for slot in &WeaponSlot::ALL[2..] {
                assert!(
                    !default_ws.owns_slot(slot.index()),
                    "default WeaponSystem must not own {}",
                    slot.name()
                );
                assert_eq!(
                    default_ws.ammo_for_slot(slot.index()),
                    0,
                    "unowned {} must start with 0 ammo",
                    slot.name()
                );
            }
        }

        // TDM starter loadout grants 50 Machinegun bullets instead of 100 (`ClientSpawn`).
        let tdm = WeaponSystem::starter_loadout_for_gametype(super::GT_TEAM);
        assert_eq!(
            tdm.owned_mask(),
            WeaponSlot::Gauntlet.wp_bit() | WeaponSlot::Machinegun.wp_bit()
        );
        assert_eq!(
            tdm.ammo_for_slot(WeaponSlot::Gauntlet.index()),
            INFINITE_AMMO
        );
        assert_eq!(tdm.ammo_for_slot(WeaponSlot::Machinegun.index()), 50);
    }

    #[test]
    fn wall_marks_cap_and_tag_position_math() {
        let clip = ClipMap::default();
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let mut ws = WeaponSystem::new();
        for i in 0..(MAX_WALL_MARKS + 25) {
            let t = i32::try_from(i).expect("index fits i32");
            ws.wall_marks.push(WallMark {
                kind: MarkKind::Bullet,
                fade_mode: MarkFadeMode::Color,
                spawn_time_ms: t,
                expires_at_ms: t + MARK_TOTAL_TIME_MS,
                base_color: [1.0; 4],
                verts: vec![PolyVert::default(); 3],
            });
            ws.enforce_wall_mark_cap();
        }
        assert_eq!(
            ws.wall_marks().len(),
            MAX_WALL_MARKS,
            "wall marks must stay capped at MAX_WALL_MARKS"
        );
        assert_eq!(
            ws.wall_marks()[0].spawn_time_ms,
            25,
            "oldest wall marks should be evicted first"
        );

        let _ = ws.step(
            MARK_TOTAL_TIME_MS + 10_000,
            [0.0; 3],
            PLAYER_MINS,
            PLAYER_MAXS,
            &clip,
            &renderer,
        );
        assert!(
            ws.wall_marks().is_empty(),
            "all wall marks should expire after MARK_TOTAL_TIME_MS"
        );

        let tag = Orientation {
            origin: [10.0, 2.0, -1.0],
            axis: axis_clear(),
        };
        let (world_org, world_axis) = position_on_tag([100.0, 200.0, 300.0], axis_clear(), tag);
        assert_eq!(
            world_org,
            [110.0, 202.0, 299.0],
            "identity parent axis translates tag origin directly"
        );
        assert_eq!(
            world_axis,
            axis_clear(),
            "identity parent * identity tag stays identity"
        );
    }

    #[test]
    fn q3dm1_register_weapon_assets_loads_real_models_and_shaders() {
        let Some(mut fx) = load_q3dm1_fixture() else {
            return;
        };
        assert!(
            fx.assets.rocket_model.is_valid(),
            "rocket.md3 must load from baseq3"
        );
        assert!(
            fx.assets.grenade_model.is_valid(),
            "grenade1.md3 must load from baseq3"
        );
        assert!(
            fx.assets.bfg_model.is_valid(),
            "bfg.md3 must load from baseq3"
        );
        assert!(
            fx.assets.lightning_impact_model.is_valid(),
            "crackle.md3 must load from baseq3"
        );
        assert!(
            fx.assets.bullet_flash_model.is_valid(),
            "models/weaphits/bullet.md3 must load from baseq3"
        );
        for (idx, &handle) in fx.assets.flash_models.iter().enumerate() {
            assert!(
                handle.is_valid(),
                "flash model for slot {idx} must load from baseq3"
            );
        }
        assert!(
            fx.assets.tracer_shader.is_valid(),
            "gfx/misc/tracer shader valid"
        );
        assert!(
            fx.assets.rail_core_shader.is_valid(),
            "railCore shader valid"
        );
        assert!(
            fx.assets.rail_rings_shader.is_valid(),
            "railDisc shader valid"
        );
        assert!(
            fx.assets.lightning_shader.is_valid(),
            "lightningBoltNew shader valid"
        );
        assert!(
            fx.assets.plasma_ball_shader.is_valid(),
            "sprites/plasma1 shader valid"
        );
        assert!(
            fx.assets.rocket_explosion_shader.is_valid(),
            "rocketExplosion shader valid"
        );
        assert!(
            fx.assets.bullet_explosion_shader.is_valid(),
            "bulletExplosion shader valid"
        );
        assert!(
            fx.assets.bfg_explosion_shader.is_valid(),
            "bfgExplosion shader valid"
        );
        assert!(
            fx.assets.bullet_mark_shader.is_valid(),
            "bullet_mrk shader valid"
        );
        assert!(
            fx.assets.burn_mark_shader.is_valid(),
            "burn_med_mrk shader valid"
        );
        assert!(
            fx.assets.plasma_mark_shader.is_valid(),
            "plasma_mrk shader valid"
        );
        assert!(
            fx.assets.hole_mark_shader.is_valid(),
            "hole_lg_mrk shader valid"
        );

        let rl_vm = fx
            .renderer
            .register_model(model_for_slot(WeaponSlot::RocketLauncher.index()));
        assert!(rl_vm.is_valid(), "rocketl.md3 viewmodel loads");
        assert!(
            fx.renderer
                .lerp_tag(rl_vm, 0, 0, 0.0, "tag_flash")
                .is_some(),
            "rocketl.md3 must expose tag_flash"
        );
    }

    fn step_until_explosion(
        ws: &mut WeaponSystem,
        fx: &Q3Dm1Fixture,
        start_ms: i32,
        step_ms: i32,
        max_steps: i32,
    ) -> Option<(i32, super::StepWeaponsOutcome)> {
        (1..=max_steps).find_map(|idx| {
            let t = start_ms + idx * step_ms;
            let out = ws.step(
                t,
                fx.player_origin,
                PLAYER_MINS,
                PLAYER_MAXS,
                &fx.clip,
                &fx.renderer,
            );
            (!out.explosions.is_empty()).then_some((t, out))
        })
    }

    fn submit_fixture_scene(
        ws: &WeaponSystem,
        fx: &mut Q3Dm1Fixture,
        now_ms: i32,
        vm_handle: QHandle,
    ) {
        fx.renderer.clear_scene();
        ws.submit_to_renderer(
            &mut fx.renderer,
            &fx.assets,
            now_ms,
            fx.eye,
            vm_handle,
            fx.eye,
            axis_clear(),
        );
    }

    #[test]
    fn q3dm1_rocket_flight_wall_impact_and_explosion() {
        let Some(mut fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::all_weapons();
        let rl_vm = fx
            .renderer
            .register_model(model_for_slot(WeaponSlot::RocketLauncher.index()));

        let (wall_yaw, _) = find_wall_aim(&fx.clip, fx.eye, 120.0, 900.0);
        let (fwd, right, up) = angle_vectors(&[0.0, wall_yaw, 0.0]);
        let fire_ev = ws
            .try_fire(
                WeaponSlot::RocketLauncher.index(),
                fx.eye,
                fwd,
                right,
                up,
                1000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("fire horizontal rocket");
        assert!(fire_ev.spawned_projectile, "rocket spawned projectile");
        assert_eq!(
            ws.active_projectiles()[0].entity.s.pos.tr_type,
            TR_LINEAR,
            "rocket uses TR_LINEAR trajectory"
        );

        let initial_pos = ws.active_projectiles()[0].current_origin();
        let step1 = ws.step(
            1016,
            fx.player_origin,
            PLAYER_MINS,
            PLAYER_MAXS,
            &fx.clip,
            &fx.renderer,
        );
        assert!(step1.explosions.is_empty(), "rocket still mid-flight");
        let mid_pos = evaluate_projectile_origin(&ws.active_projectiles()[0], 1016);
        assert!(
            vector_length(&vector_subtract(&mid_pos, &initial_pos)) > 20.0,
            "rocket advances along forward trajectory"
        );

        submit_fixture_scene(&ws, &mut fx, 1016, rl_vm);
        assert!(
            fx.renderer
                .entities
                .iter()
                .any(|e| e.re_type == RefEntityType::Model && e.h_model == fx.assets.rocket_model),
            "in-flight rocket submits rocket.md3"
        );
        assert!(
            fx.renderer.lights.len() >= 2,
            "in-flight rocket + muzzle flash submit dynamic lights"
        );

        let (impact_time, impact_outcome) = step_until_explosion(&mut ws, &fx, 1016, 16, 120)
            .expect("rocket must hit q3dm1 wall and explode");
        assert!(ws.active_projectiles().is_empty(), "rocket removed on hit");
        assert_eq!(
            impact_outcome.explosions[0].slot,
            WeaponSlot::RocketLauncher,
            "explosion reports RocketLauncher"
        );
        assert!(
            ws.explosions()
                .iter()
                .any(|e| e.kind == ExplosionKind::Rocket),
            "rocket explosion visual spawned"
        );
        assert!(
            !ws.wall_marks().is_empty(),
            "rocket impact leaves burn mark"
        );

        submit_fixture_scene(&ws, &mut fx, impact_time + 16, rl_vm);
        assert!(
            fx.renderer.entities.iter().any(|e| {
                e.re_type == RefEntityType::Sprite
                    && e.custom_shader == fx.assets.rocket_explosion_shader
            }),
            "rocket explosion sprite submitted"
        );
        assert!(
            !fx.renderer.polys.is_empty(),
            "burn wall mark polygon submitted via add_poly_to_scene"
        );
    }

    #[test]
    fn q3dm1_rocket_jump_knockback_and_self_damage() {
        let Some(fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::all_weapons();
        let (down_fwd, down_right, down_up) = angle_vectors(&[89.0, 0.0, 0.0]);
        let _ = ws
            .try_fire(
                WeaponSlot::RocketLauncher.index(),
                fx.eye,
                down_fwd,
                down_right,
                down_up,
                1000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("fire rocket at feet");

        let (_t, rj) = step_until_explosion(&mut ws, &fx, 1000, 16, 20)
            .expect("rocket fired at feet must detonate on floor");
        assert!(
            rj.knockback_velocity[2] > 300.0,
            "rocket jump must launch player strongly upward, got knockback {:?}",
            rj.knockback_velocity
        );
        assert!(
            rj.self_damage > 0 && rj.self_damage <= 50,
            "rocket jump self-damage must be halved (1..=50), got {}",
            rj.self_damage
        );
    }

    #[test]
    fn q3dm1_grenade_bounces_and_detonates_on_fuse() {
        let Some(fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::all_weapons();
        let (wall_yaw, _) = find_wall_aim(&fx.clip, fx.eye, 100.0, 900.0);
        let (fwd, right, up) = angle_vectors(&[20.0, wall_yaw, 0.0]);

        let _ = ws
            .try_fire(
                WeaponSlot::GrenadeLauncher.index(),
                fx.eye,
                fwd,
                right,
                up,
                1000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("fire grenade");
        assert_eq!(ws.active_projectiles().len(), 1, "one grenade spawned");
        assert_eq!(
            ws.active_projectiles()[0].entity.s.pos.tr_type,
            TR_GRAVITY,
            "grenade uses TR_GRAVITY"
        );
        assert_ne!(
            ws.active_projectiles()[0].entity.s.e_flags & EF_BOUNCE_HALF,
            0,
            "grenade has EF_BOUNCE_HALF"
        );

        let mut total_bounces = 0_usize;
        let mut exploded_at = None;
        for step_idx in 1..=160 {
            let t = 1000 + step_idx * 20;
            let outcome = ws.step(
                t,
                fx.player_origin,
                PLAYER_MINS,
                PLAYER_MAXS,
                &fx.clip,
                &fx.renderer,
            );
            total_bounces += outcome.bounce_positions.len();
            if !outcome.explosions.is_empty() {
                exploded_at = Some((t, outcome));
                break;
            }
        }
        assert!(
            total_bounces >= 1,
            "grenade must bounce off q3dm1 floor/walls before exploding"
        );
        let (det_time, det_outcome) = exploded_at.expect("grenade must detonate at 2500ms fuse");
        assert!(
            det_time >= 3500,
            "grenade should explode on 2500ms fuse (>= 3500ms), exploded at {det_time}"
        );
        assert_eq!(
            det_outcome.explosions[0].slot,
            WeaponSlot::GrenadeLauncher,
            "explosion reports GrenadeLauncher"
        );
        assert!(
            ws.active_projectiles().is_empty(),
            "grenade removed after fuse detonation"
        );
    }

    #[test]
    fn q3dm1_railgun_trail_and_burn_mark() {
        let Some(mut fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::all_weapons();
        let (wall_yaw, _) = find_wall_aim(&fx.clip, fx.eye, 64.0, 1200.0);
        let (fwd, right, up) = angle_vectors(&[0.0, wall_yaw, 0.0]);

        let ev = ws
            .try_fire(
                WeaponSlot::Railgun.index(),
                fx.eye,
                fwd,
                right,
                up,
                2000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("fire railgun");
        assert!(!ev.hit_positions.is_empty(), "railgun must hit q3dm1 wall");
        assert_eq!(ws.rail_trails().len(), 1, "one rail trail created");
        assert_eq!(
            ws.rail_trails()[0].expires_at_ms - ws.rail_trails()[0].start_time_ms,
            RAIL_TRAIL_DURATION_MS,
            "rail trail lasts 600ms"
        );
        assert!(
            !ws.wall_marks().is_empty(),
            "railgun impact projects glowing plasma burn mark"
        );

        fx.renderer.clear_scene();
        ws.submit_to_renderer(
            &mut fx.renderer,
            &fx.assets,
            2100,
            fx.eye,
            QHandle::INVALID,
            fx.eye,
            axis_clear(),
        );
        assert!(
            fx.renderer.entities.iter().any(|e| {
                e.re_type == RefEntityType::RailCore
                    && e.custom_shader == fx.assets.rail_core_shader
            }),
            "railgun must submit RailCore entity"
        );
        assert!(
            fx.renderer.entities.iter().any(|e| {
                e.re_type == RefEntityType::RailRings
                    && e.custom_shader == fx.assets.rail_rings_shader
            }),
            "railgun must submit RailRings entity"
        );
        assert!(
            !fx.renderer.polys.is_empty(),
            "railgun wall mark polygon submitted"
        );

        let _ = ws.step(
            2000 + RAIL_TRAIL_DURATION_MS,
            fx.player_origin,
            PLAYER_MINS,
            PLAYER_MAXS,
            &fx.clip,
            &fx.renderer,
        );
        assert!(
            ws.rail_trails().is_empty(),
            "rail trail expires cleanly at 600ms"
        );
    }

    #[test]
    fn q3dm1_shotgun_11_pellets_create_wall_marks() {
        let Some(fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::all_weapons();
        let (wall_yaw, _) = find_wall_aim(&fx.clip, fx.eye, 40.0, 600.0);
        let (fwd, right, up) = angle_vectors(&[0.0, wall_yaw, 0.0]);

        let ev = ws
            .try_fire(
                WeaponSlot::Shotgun.index(),
                fx.eye,
                fwd,
                right,
                up,
                1000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("fire shotgun");
        assert_eq!(
            ev.hit_positions.len(),
            11,
            "all 11 shotgun pellets should trace against q3dm1 geometry"
        );
        assert!(
            !ws.wall_marks().is_empty(),
            "shotgun pellets must project bullet wall marks via mark_fragments"
        );
    }

    #[test]
    fn q3dm1_all_nine_weapons_fire_and_render() {
        let Some(mut fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::all_weapons();
        let (wall_yaw, _) = find_wall_aim(&fx.clip, fx.eye, 60.0, 600.0);
        let (fwd, right, up) = angle_vectors(&[0.0, wall_yaw, 0.0]);
        let view_axis = [fwd, [-right[0], -right[1], -right[2]], up];

        let mut now_ms = 1000_i32;
        for slot in WeaponSlot::ALL {
            let vm_handle = fx.renderer.register_model(model_for_slot(slot.index()));
            let ev = ws
                .try_fire(
                    slot.index(),
                    fx.eye,
                    fwd,
                    right,
                    up,
                    now_ms,
                    &fx.clip,
                    &fx.renderer,
                )
                .expect("every Q3A weapon must fire cleanly");
            assert_eq!(ev.slot, slot, "fired event matches slot");

            let _ = ws.step(
                now_ms + 16,
                fx.player_origin,
                PLAYER_MINS,
                PLAYER_MAXS,
                &fx.clip,
                &fx.renderer,
            );
            fx.renderer.begin_frame(StereoFrame::Center);
            fx.renderer.clear_scene();
            ws.submit_to_renderer(
                &mut fx.renderer,
                &fx.assets,
                now_ms + 16,
                fx.eye,
                vm_handle,
                fx.eye,
                view_axis,
            );
            if slot == WeaponSlot::LightningGun {
                assert!(
                    fx.renderer.entities.iter().any(|e| {
                        e.re_type == RefEntityType::Lightning
                            && e.custom_shader == fx.assets.lightning_shader
                    }),
                    "lightning gun submits RefEntityType::Lightning"
                );
            }
            if slot == WeaponSlot::PlasmaGun {
                assert!(
                    fx.renderer.entities.iter().any(|e| {
                        e.re_type == RefEntityType::Sprite
                            && e.custom_shader == fx.assets.plasma_ball_shader
                    }),
                    "plasma gun submits sprites/plasma1 projectile sprite"
                );
            }
            let refdef = RefDef {
                width: 640,
                height: 480,
                vieworg: fx.eye,
                viewaxis: view_axis,
                time: now_ms + 16,
                ..RefDef::default()
            };
            fx.renderer.render_scene(&refdef);
            let _ = fx.renderer.end_frame();
            assert!(
                fx.renderer.inner.last_frame_stats().triangles_drawn > 0,
                "Q3Renderer must render q3dm1 + {} effects cleanly",
                slot.name()
            );

            now_ms += slot.fire_interval_ms() + 100;
        }
    }

    #[test]
    fn q3dm1_gauntlet_melee_and_positive_x_mark_fragments() {
        let Some(fx) = load_q3dm1_fixture() else {
            return;
        };
        let mut ws = WeaponSystem::new();
        let (down_fwd, down_right, down_up) = angle_vectors(&[89.0, 0.0, 0.0]);
        let close_eye = [
            fx.player_origin[0],
            fx.player_origin[1],
            fx.player_origin[2] - 4.0,
        ];
        let g_hit = ws
            .try_fire(
                WeaponSlot::Gauntlet.index(),
                close_eye,
                down_fwd,
                down_right,
                down_up,
                1000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("close gauntlet swing fires");
        assert!(
            !g_hit.hit_positions.is_empty(),
            "gauntlet 32u trace hits floor 20u away"
        );

        // Aim West (-X, yaw = 180) at a +X-facing wall in q3dm1 so renderer.mark_fragments
        // directly clips BSP face triangles without needing the surface-quad fallback.
        let (west_fwd, west_right, west_up) = angle_vectors(&[0.0, 180.0, 0.0]);
        let mut host = ClipMapHost::new(&fx.clip);
        let west_end = [fx.eye[0] - 2048.0, fx.eye[1], fx.eye[2]];
        let (tr, _) = host.trace(fx.eye, west_end, [0.0; 3], [0.0; 3], 0, MASK_SOLID);
        if tr.fraction < 1.0 && tr.plane.normal[0] > 0.9 {
            let quad = super::build_decal_quad(tr.endpos, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], 16.0);
            let (_pts, frags) = fx
                .renderer
                .mark_fragments(&quad, [-20.0, 0.0, 0.0], 256, 32);
            assert!(
                !frags.is_empty(),
                "renderer.mark_fragments clips real q3dm1 +X BSP faces"
            );
        }

        let mg_ev = ws
            .try_fire(
                WeaponSlot::Machinegun.index(),
                fx.eye,
                west_fwd,
                west_right,
                west_up,
                2000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("machinegun fires west");
        assert!(
            !mg_ev.hit_positions.is_empty(),
            "machinegun traces against q3dm1 wall"
        );
    }

    #[test]
    fn all_9_weapons_match_authentic_bg_pmove_fire_intervals() {
        assert_eq!(WeaponSlot::Gauntlet.fire_interval_ms(), 400);
        assert_eq!(WeaponSlot::Machinegun.fire_interval_ms(), 100);
        assert_eq!(WeaponSlot::Shotgun.fire_interval_ms(), 1000);
        assert_eq!(WeaponSlot::GrenadeLauncher.fire_interval_ms(), 800);
        assert_eq!(WeaponSlot::RocketLauncher.fire_interval_ms(), 800);
        assert_eq!(WeaponSlot::Railgun.fire_interval_ms(), 1500);
        assert_eq!(WeaponSlot::LightningGun.fire_interval_ms(), 50);
        assert_eq!(WeaponSlot::PlasmaGun.fire_interval_ms(), 100);
        assert_eq!(WeaponSlot::Bfg10k.fire_interval_ms(), 200);
    }

    #[test]
    fn machinegun_cadence_stays_locked_to_100ms_without_frame_drift() {
        let clip = ClipMap::default();
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let (fwd, right, up) = angle_vectors(&[0.0, 0.0, 0.0]);
        let eye = [0.0, 0.0, 50.0];

        let mut ws = WeaponSystem::new();
        let mut shot_times = Vec::new();
        // Simulate 1 second of 16 ms frames (62.5 FPS) while holding fire.
        for frame in 0..=63_i32 {
            let now_ms = 1000 + frame * 16;
            if ws
                .try_fire(
                    WeaponSlot::Machinegun.index(),
                    eye,
                    fwd,
                    right,
                    up,
                    now_ms,
                    &clip,
                    &renderer,
                )
                .is_some()
            {
                shot_times.push(now_ms);
            }
        }

        // At 100 ms interval across [1000, 2008], authentic `bg_pmove.c` cadence fires 11 shots
        // (at ~1000, 1112, 1208, 1304, 1400, 1512, 1608, 1704, 1800, 1912, 2008), never drifting
        // down to 9 shots (112 ms/shot) as naive `now_ms + interval` would.
        assert_eq!(
            shot_times.len(),
            11,
            "MG must maintain 10 shots/sec without 16ms frame-remainder drift: {shot_times:?}"
        );
        for window in shot_times.windows(2) {
            let gap = window[1] - window[0];
            assert!(
                (96..=112).contains(&gap),
                "unexpected MG inter-shot gap {gap} ms in {shot_times:?}"
            );
        }
    }

    #[test]
    fn cg_marks_zero_disables_spawning_wall_marks() {
        use super::{MarkFallback, MarkSpec, WallMarksMode};

        let mut ws = WeaponSystem::new();
        ws.set_marks_mode(WallMarksMode::from_cvar(0));
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        ws.project_wall_mark(
            &renderer,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            1000,
            MarkSpec {
                kind: MarkKind::Bullet,
                fade_mode: MarkFadeMode::Color,
                radius: 8.0,
                color: [1.0, 1.0, 1.0, 1.0],
                fallback: MarkFallback::SurfaceQuad,
            },
        );
        assert!(
            ws.wall_marks().is_empty(),
            "cg_marks 0 must prevent spawning new wall marks"
        );
        ws.set_marks_mode(WallMarksMode::from_cvar(1));
        ws.project_wall_mark(
            &renderer,
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            1000,
            MarkSpec {
                kind: MarkKind::Bullet,
                fade_mode: MarkFadeMode::Color,
                radius: 8.0,
                color: [1.0, 1.0, 1.0, 1.0],
                fallback: MarkFallback::SurfaceQuad,
            },
        );
        assert!(
            !ws.wall_marks().is_empty(),
            "cg_marks 1 must spawn wall marks normally"
        );
    }

    #[test]
    fn tracer_quad_geometry_camera_facing_width_and_degenerate_fallback() {
        let start = [50.0, 0.0, 0.0];
        let finish = [150.0, 0.0, 0.0];
        let dir = [1.0, 0.0, 0.0];
        let view_origin = [0.0, 12.0, 24.0];
        let half_width = 2.5_f32;

        let quad = build_tracer_quad(start, finish, dir, half_width, view_origin)
            .expect("valid tracer quad");

        // Width across start and finish edges equals 2 * cg_tracerWidth.
        let start_span = vector_subtract(&quad[0].xyz, &quad[1].xyz);
        let finish_span = vector_subtract(&quad[3].xyz, &quad[2].xyz);
        assert!(
            (vector_length(&start_span) - 2.0 * half_width).abs() < 1e-4,
            "start edge width must be 2 * cg_tracerWidth"
        );
        assert!(
            (vector_length(&finish_span) - 2.0 * half_width).abs() < 1e-4,
            "finish edge width must be 2 * cg_tracerWidth"
        );

        // Length along ray equals distance(start, finish) = 100.
        let along = vector_subtract(&quad[3].xyz, &quad[0].xyz);
        assert!(
            (vector_length(&along) - 100.0).abs() < 1e-4,
            "quad length must equal finish - start"
        );

        // Lateral axis `right` is perpendicular to both `dir` and `view_origin - start`.
        let (_, right_axis) = vector_normalize2(&start_span);
        let to_cam = vector_subtract(&view_origin, &start);
        assert!(
            dot_product(&right_axis, &dir).abs() < 1e-4,
            "tracer right axis must be perpendicular to shot dir"
        );
        assert!(
            dot_product(&right_axis, &to_cam).abs() < 1e-4,
            "tracer right axis must be perpendicular to view vector"
        );

        // Geometric front-face normal faces `view_origin`.
        let e1 = vector_subtract(&quad[1].xyz, &quad[0].xyz);
        let e2 = vector_subtract(&quad[2].xyz, &quad[0].xyz);
        let (_, normal) = vector_normalize2(&cross_product(&e1, &e2));
        assert!(
            dot_product(&normal, &to_cam) > 0.0,
            "tracer quad normal {normal:?} must face camera {to_cam:?}"
        );
        assert!(
            dot_product(&normal, &dir).abs() < 1e-4,
            "tracer quad normal must stay perpendicular to shot dir"
        );

        // Degenerate collinear camera (on the exact shot line) falls back cleanly with no NaNs.
        let collinear_quad = build_tracer_quad(start, finish, dir, DEFAULT_TRACER_WIDTH, [0.0; 3])
            .expect("collinear camera fallback must produce valid quad");
        for v in &collinear_quad {
            assert!(
                v.xyz.iter().all(|c| c.is_finite()),
                "collinear fallback must remain finite"
            );
        }
        let col_span = vector_subtract(&collinear_quad[0].xyz, &collinear_quad[1].xyz);
        assert!(
            (vector_length(&col_span) - 2.0 * DEFAULT_TRACER_WIDTH).abs() < 1e-4,
            "collinear fallback must preserve 2 * width"
        );

        assert!(
            build_tracer_quad(start, finish, dir, 0.0, view_origin).is_none(),
            "zero width returns None"
        );
    }

    #[test]
    fn tracer_length_clamping_muzzle_clearance_and_lifetime_expiry() {
        let clip = ClipMap::default();
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let mut ws = WeaponSystem::new();
        ws.set_tracer_config(TracerConfig {
            chance: 1.0,
            width: DEFAULT_TRACER_WIDTH,
            length: DEFAULT_TRACER_LENGTH,
        });

        // Shot shorter than muzzle clearance does not spawn (never clips into camera eye).
        assert!(
            !ws.maybe_spawn_tracer(
                [0.0, 0.0, 0.0],
                [TRACER_MUZZLE_CLEARANCE * 0.5, 0.0, 0.0],
                1000
            ),
            "shots within muzzle clearance must not spawn tracers"
        );
        assert_eq!(ws.active_tracers(), [], "no tracers should be active");

        // Short shot (90u total): starts at 50u past muzzle, finish clamped cleanly to 90u (length 40 <= 100).
        assert!(
            ws.maybe_spawn_tracer([0.0, 0.0, 0.0], [90.0, 0.0, 0.0], 1000),
            "90u shot spawns clamped tracer"
        );
        let short_tracer = ws.active_tracers()[0];
        let (s0, f0) = short_tracer
            .segment_at(1000)
            .expect("short tracer active at spawn");
        assert!(
            s0[0] >= TRACER_MUZZLE_CLEARANCE - 1e-3,
            "tracer must start at least {TRACER_MUZZLE_CLEARANCE}u past muzzle, got {}",
            s0[0]
        );
        assert!(
            (f0[0] - 90.0).abs() < 1e-3,
            "tracer finish must clamp to hit distance 90u, got {}",
            f0[0]
        );
        assert!(
            vector_length(&vector_subtract(&f0, &s0)) <= DEFAULT_TRACER_LENGTH + 1e-3,
            "clamped tracer length must never exceed cg_tracerLength"
        );

        // Long shot (1200u): starts with full 100u length, advances along dir, and expires via step().
        assert!(
            ws.maybe_spawn_tracer([0.0, 0.0, 0.0], [1200.0, 0.0, 0.0], 2000),
            "1200u shot spawns full-length tracer"
        );
        let long_tracer = *ws.active_tracers().last().expect("long tracer present");
        let (ls0, lf0) = long_tracer
            .segment_at(2000)
            .expect("long tracer active at t=2000");
        let (ls1, lf1) = long_tracer
            .segment_at(2025)
            .expect("long tracer still active at t=2025");
        assert!(
            (vector_length(&vector_subtract(&lf0, &ls0)) - DEFAULT_TRACER_LENGTH).abs() < 1e-2,
            "long shot initial length matches cg_tracerLength=100"
        );
        assert!(
            ls1[0] > ls0[0] + 30.0 && lf1[0] > lf0[0] + 30.0,
            "tracer must advance rapidly along shot ray over 25ms"
        );
        assert!(
            long_tracer
                .segment_at(2000 + TRACER_MAX_LIFETIME_MS)
                .is_none(),
            "tracer must report None once lifetime expires"
        );

        let _ = ws.step(
            2000 + TRACER_MAX_LIFETIME_MS + 10,
            [0.0; 3],
            PLAYER_MINS,
            PLAYER_MAXS,
            &clip,
            &renderer,
        );
        assert!(
            ws.active_tracers().is_empty(),
            "step() must prune all expired tracers"
        );
    }

    #[test]
    fn tracer_chance_zero_vs_one_and_default_rate() {
        let clip = ClipMap::default();
        let renderer = Q3Renderer::headless(MockGl::new(), 320, 240);
        let (fwd, right, up) = angle_vectors(&[0.0, 0.0, 0.0]);
        let eye = [0.0, 0.0, 50.0];

        // cg_tracerChance = 0 -> never spawns tracers on MG fire.
        let mut ws_zero = WeaponSystem::new();
        ws_zero.set_tracer_config(TracerConfig {
            chance: 0.0,
            ..TracerConfig::default()
        });
        assert!((ws_zero.tracer_config().chance - 0.0).abs() < 1e-6);
        for i in 0..20 {
            let t = 1000 + i * 200;
            let _ = ws_zero
                .try_fire(
                    WeaponSlot::Machinegun.index(),
                    eye,
                    fwd,
                    right,
                    up,
                    t,
                    &clip,
                    &renderer,
                )
                .expect("mg fires");
        }
        assert!(
            ws_zero.active_tracers().is_empty(),
            "cg_tracerChance=0 must produce zero tracers"
        );

        // cg_tracerChance = 1 -> spawns a tracer on every single MG shot.
        let mut ws_one = WeaponSystem::new();
        ws_one.set_tracer_config(TracerConfig {
            chance: 1.0,
            ..TracerConfig::default()
        });
        for i in 0..10 {
            let t = 1000 + i * 200;
            let _ = ws_one
                .try_fire(
                    WeaponSlot::Machinegun.index(),
                    eye,
                    fwd,
                    right,
                    up,
                    t,
                    &clip,
                    &renderer,
                )
                .expect("mg fires");
        }
        assert_eq!(
            ws_one.active_tracers().len(),
            10,
            "cg_tracerChance=1 must spawn a tracer on every MG shot"
        );

        // Default cg_tracerChance = 0.4 -> spawns partial fraction across 50 MG shots.
        let mut ws_default = WeaponSystem::new();
        assert!((ws_default.tracer_config().chance - DEFAULT_TRACER_CHANCE).abs() < 1e-6);
        for i in 0..50 {
            let t = 1000 + i * 200;
            let _ = ws_default
                .try_fire(
                    WeaponSlot::Machinegun.index(),
                    eye,
                    fwd,
                    right,
                    up,
                    t,
                    &clip,
                    &renderer,
                )
                .expect("mg fires");
        }
        let spawned = ws_default.active_tracers().len();
        assert!(
            spawned > 5 && spawned < 45,
            "default cg_tracerChance=0.4 should spawn ~40% of 50 shots, got {spawned}"
        );
    }

    #[test]
    fn q3dm1_machinegun_submits_tracer_poly_and_bullet_flash_model() {
        let Some(mut fx) = load_q3dm1_fixture() else {
            return;
        };
        assert!(
            fx.assets.tracer_shader.is_valid(),
            "real pak0.pk3 must register gfx/misc/tracer"
        );
        assert!(
            fx.assets.bullet_flash_model.is_valid(),
            "real pak0.pk3 must register models/weaphits/bullet.md3"
        );

        let mut ws = WeaponSystem::new();
        ws.set_tracer_config(TracerConfig {
            chance: 1.0,
            width: DEFAULT_TRACER_WIDTH,
            length: DEFAULT_TRACER_LENGTH,
        });
        let (wall_yaw, _) = find_wall_aim(&fx.clip, fx.eye, 140.0, 900.0);
        let (fwd, right, up) = angle_vectors(&[0.0, wall_yaw, 0.0]);

        let ev = ws
            .try_fire(
                WeaponSlot::Machinegun.index(),
                fx.eye,
                fwd,
                right,
                up,
                1000,
                &fx.clip,
                &fx.renderer,
            )
            .expect("machinegun fires at q3dm1 wall");
        assert!(!ev.hit_positions.is_empty(), "MG hits q3dm1 wall");
        assert_eq!(ws.active_tracers().len(), 1, "MG spawned active tracer");

        fx.renderer.clear_scene();
        ws.submit_to_renderer(
            &mut fx.renderer,
            &fx.assets,
            1000,
            fx.eye,
            QHandle::INVALID,
            fx.eye,
            axis_clear(),
        );

        assert!(
            fx.renderer
                .polys
                .iter()
                .any(|(shader, verts)| *shader == fx.assets.tracer_shader && verts.len() == 4),
            "submit_to_renderer must submit 4-vert gfx/misc/tracer poly"
        );
        // Verify the MG tracer launches off-axis from the camera eye (lower-right barrel)
        // so the streak visibly angles from the gun barrel toward the crosshair target.
        let active_tracer = ws.active_tracers()[0];
        let barrel_offset = vector_subtract(&active_tracer.source, &fx.eye);
        assert!(
            dot_product(&barrel_offset, &right) > 0.5,
            "MG tracer source must be offset right of camera eye"
        );
        assert!(
            dot_product(&barrel_offset, &up) < -1.0,
            "MG tracer source must be offset below camera eye"
        );
        let tracer_poly_count = fx
            .renderer
            .polys
            .iter()
            .filter(|(shader, verts)| {
                *shader == fx.assets.tracer_shader
                    && verts.len() == 4
                    && verts.iter().all(|v| v.modulate == [255, 255, 255, 255])
            })
            .count();
        assert_eq!(
            tracer_poly_count, 6,
            "each active tracer submits 3 glow + 3 core bright 4-vert gfx/misc/tracer quads"
        );
        assert!(
            fx.renderer.entities.iter().any(|e| {
                e.re_type == RefEntityType::Model
                    && e.h_model == fx.assets.bullet_flash_model
                    && e.custom_shader == fx.assets.bullet_explosion_shader
            }),
            "bullet wall impact must submit models/weaphits/bullet.md3 with bulletExplosion shader"
        );
        assert!(
            fx.renderer
                .polys
                .iter()
                .any(|(shader, _)| *shader == fx.assets.bullet_mark_shader),
            "bullet wall impact must submit gfx/damage/bullet_mrk decal"
        );
    }

    fn make_open_clip() -> ClipMap {
        use ioq3_qcommon::cm_load::{CLeaf, CNode, CPlane};

        ClipMap {
            planes: vec![CPlane {
                normal: [0.0, 0.0, 1.0],
                dist: 0.0,
                signbits: 0,
            }],
            nodes: vec![CNode {
                plane_index: 0,
                children: [-1, -1],
            }],
            leafs: vec![CLeaf::default()],
            ..ClipMap::default()
        }
    }

    #[test]
    fn quad_multiplies_projectile_direct_splash_and_self_damage_and_haste_speeds_fire_rate() {
        use super::{ProjectileTargetBox, WeaponFireModifiers};

        let clip = make_open_clip();
        let renderer = RecordingRenderer::new(Q3Renderer::headless(MockGl::new(), 640, 480));
        let eye = [0.0, 0.0, 24.0];
        let mins = [-15.0, -15.0, -24.0];
        let maxs = [15.0, 15.0, 32.0];
        let floor_target = [ProjectileTargetBox {
            target_id: 99,
            mins: [-100.0, -100.0, -80.0],
            maxs: [100.0, 100.0, -50.0],
        }];

        let fire_floor_rocket = |damage_scale: f32| {
            let mut ws = WeaponSystem::new();
            ws.give_weapon(WeaponSlot::RocketLauncher.index(), 20);
            let _ = ws
                .try_fire_with_modifiers(
                    WeaponSlot::RocketLauncher.index(),
                    eye,
                    [0.0, 0.0, -1.0],
                    [0.0, -1.0, 0.0],
                    [1.0, 0.0, 0.0],
                    1_000,
                    &clip,
                    &renderer,
                    WeaponFireModifiers {
                        damage_scale,
                        haste_active: false,
                    },
                )
                .expect("rocket fires");
            ws.step_with_targets(1_200, eye, mins, maxs, &floor_target, &clip, &renderer)
        };

        // 1. Normal (1x) vs Quad (3x) rocket splash, self-damage, and knockback.
        let normal_step = fire_floor_rocket(1.0);
        assert_eq!(normal_step.explosions[0].direct_damage, 100);
        assert_eq!(normal_step.explosions[0].splash_damage, 100);
        assert!(normal_step.self_damage > 0);

        let quad_step = fire_floor_rocket(3.0);
        assert_eq!(quad_step.explosions[0].direct_damage, 300);
        assert_eq!(quad_step.explosions[0].splash_damage, 300);
        assert!(quad_step.self_damage >= normal_step.self_damage * 2);
        assert!(quad_step.knockback_velocity[2] > normal_step.knockback_velocity[2] * 2.5);

        // 2. Direct Quad rocket hit against a bot target box sets direct_hit_id and 300 damage.
        let mut ws_direct = WeaponSystem::new();
        ws_direct.give_weapon(WeaponSlot::RocketLauncher.index(), 20);
        let _ = ws_direct
            .try_fire_with_modifiers(
                WeaponSlot::RocketLauncher.index(),
                eye,
                [1.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, 0.0, 1.0],
                2_000,
                &clip,
                &renderer,
                WeaponFireModifiers {
                    damage_scale: 3.0,
                    haste_active: false,
                },
            )
            .expect("direct quad rocket fires");
        let targets = [ProjectileTargetBox {
            target_id: 7,
            mins: [80.0, -20.0, -10.0],
            maxs: [120.0, 20.0, 60.0],
        }];
        let direct_step =
            ws_direct.step_with_targets(2_200, eye, mins, maxs, &targets, &clip, &renderer);
        assert_eq!(direct_step.explosions[0].direct_hit_id, Some(7));
        assert_eq!(direct_step.explosions[0].direct_damage, 300);
        assert_eq!(direct_step.explosions[0].splash_damage, 300);

        // 3. Haste divides weapon cooldown by 1.3 (Rocket Launcher 800ms -> 615ms).
        let mut ws_haste = WeaponSystem::new();
        ws_haste.give_weapon(WeaponSlot::RocketLauncher.index(), 20);
        let _ = ws_haste
            .try_fire_with_modifiers(
                WeaponSlot::RocketLauncher.index(),
                eye,
                [1.0, 0.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, 0.0, 1.0],
                5_000,
                &clip,
                &renderer,
                WeaponFireModifiers {
                    damage_scale: 1.0,
                    haste_active: true,
                },
            )
            .expect("haste rocket fires");
        assert_eq!(ws_haste.next_fire_ms(), 5_000 + 615);
    }
}
