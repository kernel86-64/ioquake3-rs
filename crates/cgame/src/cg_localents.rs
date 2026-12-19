//! Native cgame local entities & impact mark pool (`code/cgame/cg_localents.c`, `cg_marks.c`).
//!
//! Local entities are client-side visual effects (explosions, smoke puffs,
//! bouncing gibs/brass fragments, fading rail trails, score plums) that evolve
//! independently of server snapshots. Impact marks project clipped decal
//! polygons onto world geometry and fade out over [`MARK_TOTAL_TIME`].

use std::collections::VecDeque;
use std::f64::consts::TAU as TAU64;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

use ioq3_qcommon::cm_load::{CONTENTS_SOLID, ClipMap};
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::q_math::{
    AXIS_DEFAULT, add_point_to_bounds, angles_to_axis, bounds_intersect, bounds_intersect_sphere,
    clear_bounds, cross_product, dot_product, perpendicular_vector, q_random,
    rotate_around_direction, rotate_point_around_vector, vector_add, vector_length,
    vector_length_squared, vector_ma, vector_normalize, vector_normalize2, vector_scale,
    vector_subtract,
};
use ioq3_renderer::marks::{MarkSurface, MarkVert, mark_fragments};
use ioq3_renderer::types::{
    PolyVert, QHandle, RF_LIGHTING_ORIGIN, RefEntity, RefEntityType, RefExport,
};
use ioq3_renderer::world::{RenderWorld, WorldSurface};

/// Maximum number of active local entities (`MAX_LOCAL_ENTITIES` in `cg_localents.c`).
pub const MAX_LOCAL_ENTITIES: usize = 512;

/// Default downward gravitational acceleration in units per second squared (`DEFAULT_GRAVITY`).
pub const DEFAULT_GRAVITY: f32 = 800.0;

/// Duration in milliseconds over which settled fragments sink into the ground (`SINK_TIME`).
pub const SINK_TIME: i32 = 1_000;

/// Sprite spacing and diameter for score plum digits (`NUMBER_SIZE` in `cg_localents.c`).
pub const SCORE_PLUM_NUMBER_SIZE: f32 = 8.0;

/// Brush contents bit marking death-pit / nodrop volumes (`CONTENTS_NODROP = 0x80000000`).
pub const CONTENTS_NODROP: i32 = i32::MIN;

/// Maximum number of persistent impact mark polygons (`MAX_MARK_POLYS` in `cg_local.h`).
pub const MAX_MARK_POLYS: usize = 256;

/// Lifetime of a persistent impact mark in milliseconds (`MARK_TOTAL_TIME` in `cg_marks.c`).
pub const MARK_TOTAL_TIME: i32 = 10_000;

/// Final fade-out window of a persistent impact mark in milliseconds (`MARK_FADE_TIME`).
pub const MARK_FADE_TIME: i32 = 1_000;

/// Maximum number of decal fragments collected per impact (`MAX_MARK_FRAGMENTS`).
pub const MAX_MARK_FRAGMENTS: usize = 128;

/// Maximum number of decal vertices collected per impact (`MAX_MARK_POINTS`).
pub const MAX_MARK_POINTS: usize = 384;

/// Maximum number of vertices retained per persistent mark polygon (`MAX_VERTS_ON_POLY` in `cg_local.h`).
pub const MAX_VERTS_ON_MARK_POLY: usize = 10;

/// Local entity behavior class (`leType_t` in `cg_local.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum LocalEntityType {
    /// Static mark placeholder (`LE_MARK`).
    #[default]
    Mark = 0,
    /// Mesh explosion with decaying dynamic light (`LE_EXPLOSION`).
    Explosion = 1,
    /// Expanding billboard sprite explosion with decaying dynamic light (`LE_SPRITE_EXPLOSION`).
    SpriteExplosion = 2,
    /// Ballistic fragment subject to gravity and world bounces (`LE_FRAGMENT`).
    Fragment = 3,
    /// Moving, scaling, fading sprite such as smoke puffs or bubbles (`LE_MOVE_SCALE_FADE`).
    MoveScaleFade = 4,
    /// Downward-drifting blood mist sprite (`LE_FALL_SCALE_FADE`).
    FallScaleFade = 5,
    /// RGB+alpha fading entity such as rail trails and teleport effects (`LE_FADE_RGB`).
    FadeRgb = 6,
    /// Stationary expanding/fading sprite such as rocket smoke (`LE_SCALE_FADE`).
    ScaleFade = 7,
    /// Floating multi-digit score indicator (`LE_SCOREPLUM`).
    ScorePlum = 8,
}

/// Bitflag mask controlling local entity simulation (`leFlag_t` in `cg_local.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct LocalEntityFlags(u32);

impl LocalEntityFlags {
    /// No flags set.
    pub const NONE: Self = Self(0);
    /// Do not scale sprite radius over lifetime (`LEF_PUFF_DONT_SCALE`).
    pub const PUFF_DONT_SCALE: Self = Self(0x0001);
    /// Rotate fragment over time using `angles` trajectory (`LEF_TUMBLE`).
    pub const TUMBLE: Self = Self(0x0002);
    /// Auxiliary sound trigger bit 1 (`LEF_SOUND1`).
    pub const SOUND1: Self = Self(0x0004);
    /// Auxiliary sound trigger bit 2 (`LEF_SOUND2`).
    pub const SOUND2: Self = Self(0x0008);

    const ALL_MASK: u32 =
        Self::PUFF_DONT_SCALE.0 | Self::TUMBLE.0 | Self::SOUND1.0 | Self::SOUND2.0;

    /// Construct an empty flag set.
    #[must_use]
    pub const fn empty() -> Self {
        Self::NONE
    }

    /// Construct flags from a raw bitmask, truncating unknown bits.
    #[must_use]
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL_MASK)
    }

    /// Return the underlying bitmask.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Return `true` if no flags are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Return `true` if all bits in `other` are present in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Return the union of `self` and `other`.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Set all bits in `other`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Clear all bits in `other`.
    pub const fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl BitOr for LocalEntityFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for LocalEntityFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for LocalEntityFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for LocalEntityFlags {
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Impact sound category emitted when a fragment bounces (`leBounceSoundType_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LeBounceSound {
    /// Silent bounce (`LEBS_NONE`).
    #[default]
    None,
    /// Organic gib impact sound (`LEBS_BLOOD`).
    Gib,
    /// Ejected shell casing impact sound (`LEBS_BRASS`).
    Brass,
}

/// Impact decal category emitted when a fragment bounces (`leMarkType_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum LeMarkType {
    /// Leave no impact mark (`LEMT_NONE`).
    #[default]
    None,
    /// Leave a scorched burn mark (`LEMT_BURN`).
    Burn,
    /// Leave a blood splat mark (`LEMT_BLOOD`).
    Blood,
}

/// Parametric motion law (`trType_t` in `q_shared.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum TrajectoryType {
    /// Fixed at `tr_base` (`TR_STATIONARY`).
    #[default]
    Stationary = 0,
    /// Non-parametric snapshot interpolation (`TR_INTERPOLATE`).
    Interpolate = 1,
    /// Constant velocity `tr_base + dt * tr_delta` (`TR_LINEAR`).
    Linear = 2,
    /// Constant velocity clamped to `[tr_time, tr_time + tr_duration]` (`TR_LINEAR_STOP`).
    LinearStop = 3,
    /// Sinusoidal oscillation `tr_base + sin(2*pi*dt/duration) * tr_delta` (`TR_SINE`).
    Sine = 4,
    /// Parabolic ballistic motion under [`DEFAULT_GRAVITY`] (`TR_GRAVITY`).
    Gravity = 5,
}

/// Parametric position or angle trajectory (`trajectory_t` in `q_shared.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Trajectory {
    /// Motion law.
    pub tr_type: TrajectoryType,
    /// Reference timestamp in milliseconds.
    pub tr_time: i32,
    /// Duration in milliseconds (used by `LinearStop` and `Sine`).
    pub tr_duration: i32,
    /// Base position or angles at `tr_time`.
    pub tr_base: [f32; 3],
    /// Velocity, amplitude, or angular rate.
    pub tr_delta: [f32; 3],
}

/// Evaluate a [`Trajectory`] at `at_time_ms` (`BG_EvaluateTrajectory` in `bg_misc.c`).
#[must_use]
pub fn evaluate_trajectory(tr: &Trajectory, at_time_ms: i32) -> [f32; 3] {
    match tr.tr_type {
        TrajectoryType::Stationary | TrajectoryType::Interpolate => tr.tr_base,
        TrajectoryType::Linear => {
            let delta_time = i64_to_f32(i64::from(at_time_ms) - i64::from(tr.tr_time)) * 0.001;
            vector_ma(&tr.tr_base, delta_time, &tr.tr_delta)
        }
        TrajectoryType::Sine => {
            if tr.tr_duration == 0 {
                return tr.tr_base;
            }
            let delta_ms = i64_to_f64(i64::from(at_time_ms) - i64::from(tr.tr_time));
            let delta_time = delta_ms / f64::from(tr.tr_duration);
            let phase = f64_to_f32((delta_time * TAU64).sin());
            vector_ma(&tr.tr_base, phase, &tr.tr_delta)
        }
        TrajectoryType::LinearStop => {
            let stop_time = i64::from(tr.tr_time) + i64::from(tr.tr_duration);
            let clamped = i64::from(at_time_ms).min(stop_time);
            let delta_ms = (clamped - i64::from(tr.tr_time)).max(0);
            let delta_time = i64_to_f32(delta_ms) * 0.001;
            vector_ma(&tr.tr_base, delta_time, &tr.tr_delta)
        }
        TrajectoryType::Gravity => {
            let delta_time = i64_to_f32(i64::from(at_time_ms) - i64::from(tr.tr_time)) * 0.001;
            let mut result = vector_ma(&tr.tr_base, delta_time, &tr.tr_delta);
            result[2] -= 0.5 * DEFAULT_GRAVITY * delta_time * delta_time;
            result
        }
    }
}

/// Evaluate the instantaneous velocity of a [`Trajectory`] at `at_time_ms`
/// (`BG_EvaluateTrajectoryDelta` in `bg_misc.c`).
#[must_use]
pub fn evaluate_trajectory_delta(tr: &Trajectory, at_time_ms: i32) -> [f32; 3] {
    match tr.tr_type {
        TrajectoryType::Stationary | TrajectoryType::Interpolate => [0.0; 3],
        TrajectoryType::Linear => tr.tr_delta,
        TrajectoryType::Sine => {
            if tr.tr_duration == 0 {
                return [0.0; 3];
            }
            let delta_ms = i64_to_f64(i64::from(at_time_ms) - i64::from(tr.tr_time));
            let delta_time = delta_ms / f64::from(tr.tr_duration);
            let phase = f64_to_f32((delta_time * TAU64).cos() * 0.5);
            vector_scale(&tr.tr_delta, phase)
        }
        TrajectoryType::LinearStop => {
            let stop_time = i64::from(tr.tr_time) + i64::from(tr.tr_duration);
            if i64::from(at_time_ms) > stop_time {
                [0.0; 3]
            } else {
                tr.tr_delta
            }
        }
        TrajectoryType::Gravity => {
            let delta_time = i64_to_f32(i64::from(at_time_ms) - i64::from(tr.tr_time)) * 0.001;
            let mut result = tr.tr_delta;
            result[2] -= DEFAULT_GRAVITY * delta_time;
            result
        }
    }
}

/// Client-side transient visual entity (`localEntity_t` in `cg_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LocalEntity {
    /// Behavior kind.
    pub le_type: LocalEntityType,
    /// Behavior bitflags.
    pub le_flags: LocalEntityFlags,
    /// Spawn timestamp in milliseconds.
    pub start_time: i32,
    /// Expiration timestamp in milliseconds.
    pub end_time: i32,
    /// Optional fade-in completion timestamp in milliseconds.
    pub fade_in_time: i32,
    /// Reciprocal of active fade duration (`1.0 / (end_time - start_time)`).
    pub life_rate: f32,
    /// Position trajectory.
    pub pos: Trajectory,
    /// Angular trajectory (used when [`LocalEntityFlags::TUMBLE`] is set).
    pub angles: Trajectory,
    /// Velocity restitution coefficient (`0.0` = no bounce, `1.0` = elastic).
    pub bounce_factor: f32,
    /// Base RGBA color modulation in `[0.0, 1.0]`.
    pub color: [f32; 4],
    /// Target sprite radius (or signed score value for [`LocalEntityType::ScorePlum`]).
    pub radius: f32,
    /// Peak dynamic light intensity (0 disables dynamic lighting).
    pub light: f32,
    /// Dynamic light RGB color in `[0.0, 1.0]`.
    pub light_color: [f32; 3],
    /// Impact sound emitted on fragment bounce.
    pub bounce_sound: LeBounceSound,
    /// Impact mark emitted on fragment bounce.
    pub mark_type: LeMarkType,
    /// Underlying renderer entity submitted to [`RefExport::add_ref_entity_to_scene`].
    pub ref_entity: RefEntity,
}

impl LocalEntity {
    /// Configure dynamic light intensity and RGB color on this local entity.
    pub fn set_light(&mut self, intensity: f32, color: [f32; 3]) -> &mut Self {
        self.light = intensity;
        self.light_color = color;
        self
    }
}

/// Side-effect event emitted while updating local entities (e.g., bouncing fragments).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LocalEntityEvent {
    /// Fragment impact requested a bounce sound.
    Sound {
        /// World-space impact position.
        origin: [f32; 3],
        /// Sound category.
        kind: LeBounceSound,
    },
    /// Fragment impact requested an impact decal mark.
    SpawnMark {
        /// World-space impact position.
        origin: [f32; 3],
        /// Surface normal at the impact plane.
        normal: [f32; 3],
        /// Decal mark category.
        kind: LeMarkType,
    },
}

/// Visual representation for a spawned explosion (`CG_MakeExplosion`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ExplosionKind {
    /// Mesh-based explosion (`LE_EXPLOSION`).
    #[default]
    Model,
    /// Expanding billboard sprite explosion (`LE_SPRITE_EXPLOSION`).
    Sprite,
}

/// Descriptor for [`LocalEntityPool::spawn_explosion`] (`CG_MakeExplosion`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExplosionParams {
    /// Spawn timestamp in milliseconds.
    pub now_ms: i32,
    /// World-space explosion origin.
    pub origin: [f32; 3],
    /// Surface impact normal or orientation direction.
    pub dir: [f32; 3],
    /// Optional explosion model handle (for [`ExplosionKind::Model`]).
    pub model: QHandle,
    /// Custom shader handle.
    pub shader: QHandle,
    /// Lifetime in milliseconds (clamped to at least 1 ms).
    pub duration_ms: i32,
    /// Whether to spawn a model or sprite explosion.
    pub kind: ExplosionKind,
    /// Optional dynamic light radius/intensity (`0.0` disables dlight).
    pub light: f32,
    /// Dynamic light RGB color.
    pub light_color: [f32; 3],
}

/// Descriptor for [`LocalEntityPool::spawn_smoke_puff`] (`CG_SmokePuff`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SmokePuffParams {
    /// Spawn timestamp in milliseconds.
    pub start_time: i32,
    /// Initial world-space origin.
    pub origin: [f32; 3],
    /// Linear drift velocity in units per second.
    pub velocity: [f32; 3],
    /// Expansion radius parameter.
    pub radius: f32,
    /// Base RGBA color in `[0.0, 1.0]`.
    pub color: [f32; 4],
    /// Total lifetime in milliseconds (clamped to at least 1 ms).
    pub duration_ms: i32,
    /// Optional fade-in completion timestamp (`<= start_time` disables fade-in).
    pub fade_in_time: i32,
    /// Behavior bitflags (such as [`LocalEntityFlags::PUFF_DONT_SCALE`]).
    pub flags: LocalEntityFlags,
    /// Sprite shader handle.
    pub shader: QHandle,
}

/// Descriptor for [`LocalEntityPool::spawn_fragment`] (`CG_LaunchGib` / brass ejection).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FragmentParams {
    /// Spawn timestamp in milliseconds.
    pub now_ms: i32,
    /// Initial world-space origin.
    pub origin: [f32; 3],
    /// Initial launch velocity in units per second.
    pub velocity: [f32; 3],
    /// Total lifetime in milliseconds (clamped to at least 1 ms).
    pub duration_ms: i32,
    /// Bounce restitution multiplier (`0.0..=1.0`).
    pub bounce_factor: f32,
    /// Fragment model handle.
    pub model: QHandle,
    /// Impact sound emitted on bounce.
    pub bounce_sound: LeBounceSound,
    /// Impact mark emitted on bounce.
    pub mark_type: LeMarkType,
    /// Behavior bitflags (such as [`LocalEntityFlags::TUMBLE`]).
    pub flags: LocalEntityFlags,
    /// Initial orientation angles (pitch, yaw, roll in degrees).
    pub angles: [f32; 3],
    /// Angular velocity in degrees per second (used when tumbling).
    pub angular_velocity: [f32; 3],
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum EntityStep {
    Keep,
    Remove,
}

/// Pool of active client-side local entities (`code/cgame/cg_localents.c`).
///
/// Entities are ordered oldest-first (`front`) to newest-last (`back`). When
/// [`MAX_LOCAL_ENTITIES`] is reached, [`Self::alloc`] recycles the oldest
/// active entity just like `CG_AllocLocalEntity`.
#[derive(Clone, Debug)]
pub struct LocalEntityPool {
    entities: VecDeque<LocalEntity>,
    last_time_ms: Option<i32>,
    view_origin: Option<[f32; 3]>,
    number_shaders: [QHandle; 11],
    blood_trail_shader: QHandle,
    rng_seed: i32,
    last_score_plum_z: Option<f32>,
}

impl Default for LocalEntityPool {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalEntityPool {
    /// Create an empty local entity pool with capacity [`MAX_LOCAL_ENTITIES`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            entities: VecDeque::with_capacity(MAX_LOCAL_ENTITIES),
            last_time_ms: None,
            view_origin: None,
            number_shaders: [QHandle::INVALID; 11],
            blood_trail_shader: QHandle::INVALID,
            rng_seed: 0x92,
            last_score_plum_z: None,
        }
    }

    /// Clear all active local entities and reset frame tracking (`CG_InitLocalEntities`).
    pub fn clear(&mut self) {
        self.entities.clear();
        self.last_time_ms = None;
        self.last_score_plum_z = None;
    }

    /// Number of currently active local entities.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Return `true` when there are no active local entities.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Iterate over active local entities from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &LocalEntity> {
        self.entities.iter()
    }

    /// Mutably iterate over active local entities from oldest to newest.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut LocalEntity> {
        self.entities.iter_mut()
    }

    /// Borrow the oldest active local entity, if any.
    #[must_use]
    pub fn oldest(&self) -> Option<&LocalEntity> {
        self.entities.front()
    }

    /// Borrow the most recently allocated local entity, if any.
    #[must_use]
    pub fn newest(&self) -> Option<&LocalEntity> {
        self.entities.back()
    }

    /// Set the viewer camera origin used for sprite overdraw culling and score plum alignment.
    pub const fn set_view_origin(&mut self, origin: [f32; 3]) {
        self.view_origin = Some(origin);
    }

    /// Disable camera-proximity sprite culling (used when no camera origin is active).
    pub const fn clear_view_origin(&mut self) {
        self.view_origin = None;
    }

    /// Configure the 11 digit shaders (`0..=9` plus `-` at index 10) used by score plums.
    pub const fn set_number_shaders(&mut self, shaders: [QHandle; 11]) {
        self.number_shaders = shaders;
    }

    /// Configure the shader used by falling gib blood trails (`CG_BloodTrail`).
    pub const fn set_blood_trail_shader(&mut self, shader: QHandle) {
        self.blood_trail_shader = shader;
    }

    /// Allocate a fresh [`LocalEntity`] at `now_ms`, recycling the oldest active entity
    /// when the pool has reached [`MAX_LOCAL_ENTITIES`] (`CG_AllocLocalEntity`).
    pub fn alloc(&mut self, now_ms: i32) -> &mut LocalEntity {
        if self.entities.len() >= MAX_LOCAL_ENTITIES {
            let _ = self.entities.pop_front();
        }
        let le = LocalEntity {
            start_time: now_ms,
            ..LocalEntity::default()
        };
        let idx = self.entities.len();
        self.entities.push_back(le);
        &mut self.entities[idx]
    }

    /// Spawn a model or sprite explosion local entity (`CG_MakeExplosion`).
    pub fn spawn_explosion(&mut self, params: &ExplosionParams) -> &mut LocalEntity {
        let duration = params.duration_ms.max(1);
        let random_angle = q_random(&mut self.rng_seed) * 360.0;
        let le = self.alloc(params.now_ms);

        let new_origin = match params.kind {
            ExplosionKind::Sprite => {
                le.le_type = LocalEntityType::SpriteExplosion;
                le.ref_entity.re_type = RefEntityType::Sprite;
                le.ref_entity.rotation = random_angle;
                vector_ma(&params.origin, 16.0, &params.dir)
            }
            ExplosionKind::Model => {
                le.le_type = LocalEntityType::Explosion;
                le.ref_entity.re_type = RefEntityType::Model;
                if vector_length_squared(&params.dir) > 0.0 {
                    let (_, norm_dir) = vector_normalize2(&params.dir);
                    le.ref_entity.axis[0] = norm_dir;
                    rotate_around_direction(&mut le.ref_entity.axis, random_angle);
                } else {
                    le.ref_entity.axis = AXIS_DEFAULT;
                }
                params.origin
            }
        };

        le.start_time = params.now_ms;
        le.end_time = params.now_ms.saturating_add(duration);
        le.life_rate = 1.0 / i32_to_f32(duration);
        le.color = [1.0, 1.0, 1.0, 1.0];
        le.light = params.light;
        le.light_color = params.light_color;

        le.ref_entity.shader_time = i32_to_f32(params.now_ms) * 0.001;
        le.ref_entity.h_model = params.model;
        le.ref_entity.custom_shader = params.shader;
        le.ref_entity.origin = new_origin;
        le.ref_entity.oldorigin = new_origin;
        le
    }

    /// Spawn a moving, scaling, fading smoke puff sprite (`CG_SmokePuff`).
    pub fn spawn_smoke_puff(&mut self, params: &SmokePuffParams) -> &mut LocalEntity {
        let duration = params.duration_ms.max(1);
        let rotation = q_random(&mut self.rng_seed) * 360.0;
        let le = self.alloc(params.start_time);

        le.le_type = LocalEntityType::MoveScaleFade;
        le.le_flags = params.flags;
        le.radius = params.radius;
        le.start_time = params.start_time;
        le.fade_in_time = params.fade_in_time;
        le.end_time = params.start_time.saturating_add(duration);

        let fade_span = if params.fade_in_time > params.start_time {
            le.end_time.saturating_sub(params.fade_in_time)
        } else {
            le.end_time.saturating_sub(params.start_time)
        };
        le.life_rate = if fade_span > 0 {
            1.0 / i32_to_f32(fade_span)
        } else {
            0.0
        };

        le.color = params.color;
        le.pos = Trajectory {
            tr_type: TrajectoryType::Linear,
            tr_time: params.start_time,
            tr_duration: 0,
            tr_base: params.origin,
            tr_delta: params.velocity,
        };

        le.ref_entity.re_type = RefEntityType::Sprite;
        le.ref_entity.rotation = rotation;
        le.ref_entity.radius = params.radius;
        le.ref_entity.shader_time = i32_to_f32(params.start_time) * 0.001;
        le.ref_entity.origin = params.origin;
        le.ref_entity.custom_shader = params.shader;
        le.ref_entity.shader_rgba = [
            float_unit_to_u8(params.color[0]),
            float_unit_to_u8(params.color[1]),
            float_unit_to_u8(params.color[2]),
            0xff,
        ];
        le
    }

    /// Spawn a rising, color-coded floating score plum (`CG_ScorePlum`).
    pub fn spawn_score_plum(
        &mut self,
        now_ms: i32,
        origin: [f32; 3],
        score: i32,
    ) -> &mut LocalEntity {
        let mut base = origin;
        if let Some(prev_z) = self.last_score_plum_z
            && (origin[2] - prev_z).abs() <= 20.0
        {
            base[2] -= 20.0;
        }
        self.last_score_plum_z = Some(origin[2]);

        let le = self.alloc(now_ms);
        le.le_type = LocalEntityType::ScorePlum;
        le.le_flags = LocalEntityFlags::NONE;
        le.start_time = now_ms;
        le.end_time = now_ms.saturating_add(4_000);
        le.life_rate = 1.0 / 4_000.0;
        le.color = [1.0, 1.0, 1.0, 1.0];
        le.radius = i32_to_f32(score);
        le.pos = Trajectory {
            tr_type: TrajectoryType::Stationary,
            tr_time: now_ms,
            tr_duration: 0,
            tr_base: base,
            tr_delta: [0.0; 3],
        };
        le.ref_entity.re_type = RefEntityType::Sprite;
        le.ref_entity.radius = 16.0;
        le.ref_entity.axis = AXIS_DEFAULT;
        le
    }

    /// Spawn a gravity-driven bouncing fragment such as a gib or shell casing
    /// (`CG_LaunchGib` / `CG_MachineGunEjectBrass`).
    pub fn spawn_fragment(&mut self, params: &FragmentParams) -> &mut LocalEntity {
        let duration = params.duration_ms.max(1);
        let le = self.alloc(params.now_ms);

        le.le_type = LocalEntityType::Fragment;
        le.le_flags = params.flags;
        le.start_time = params.now_ms;
        le.end_time = params.now_ms.saturating_add(duration);
        le.life_rate = 1.0 / i32_to_f32(duration);
        le.bounce_factor = params.bounce_factor;
        le.bounce_sound = params.bounce_sound;
        le.mark_type = params.mark_type;
        le.color = [1.0, 1.0, 1.0, 1.0];

        le.pos = Trajectory {
            tr_type: TrajectoryType::Gravity,
            tr_time: params.now_ms,
            tr_duration: 0,
            tr_base: params.origin,
            tr_delta: params.velocity,
        };
        le.angles = Trajectory {
            tr_type: if params.flags.contains(LocalEntityFlags::TUMBLE) {
                TrajectoryType::Linear
            } else {
                TrajectoryType::Stationary
            },
            tr_time: params.now_ms,
            tr_duration: 0,
            tr_base: params.angles,
            tr_delta: params.angular_velocity,
        };

        le.ref_entity.re_type = RefEntityType::Model;
        le.ref_entity.h_model = params.model;
        le.ref_entity.origin = params.origin;
        le.ref_entity.axis = if vector_length_squared(&params.angles) > 0.0 {
            angles_to_axis(&params.angles)
        } else {
            AXIS_DEFAULT
        };
        le
    }

    /// Spawn an RGB-fading railgun core beam (`CG_RailTrail` core local entity).
    pub fn spawn_rail_trail_fade(
        &mut self,
        now_ms: i32,
        start: [f32; 3],
        end: [f32; 3],
        color: [f32; 4],
        duration_ms: i32,
        shader: QHandle,
    ) -> &mut LocalEntity {
        let duration = duration_ms.max(1);
        let le = self.alloc(now_ms);

        le.le_type = LocalEntityType::FadeRgb;
        le.le_flags = LocalEntityFlags::NONE;
        le.start_time = now_ms;
        le.end_time = now_ms.saturating_add(duration);
        le.life_rate = 1.0 / i32_to_f32(duration);
        le.color = color;

        le.ref_entity.re_type = RefEntityType::RailCore;
        le.ref_entity.shader_time = i32_to_f32(now_ms) * 0.001;
        le.ref_entity.custom_shader = shader;
        le.ref_entity.origin = start;
        le.ref_entity.oldorigin = end;
        le.ref_entity.axis = AXIS_DEFAULT;
        le.ref_entity.shader_rgba = [
            float_unit_to_u8(color[0]),
            float_unit_to_u8(color[1]),
            float_unit_to_u8(color[2]),
            float_unit_to_u8(color[3]),
        ];
        le
    }

    /// Advance all active local entities to `now_ms`, expire completed ones,
    /// simulate fragment physics/bounces against `clip`, submit renderable
    /// entities and dynamic lights to `renderer`, and return bounce events
    /// (`CG_AddLocalEntities`).
    pub fn add_local_entities(
        &mut self,
        now_ms: i32,
        clip: Option<&ClipMap>,
        renderer: &mut impl RefExport,
    ) -> Vec<LocalEntityEvent> {
        let prev_time_ms = self.last_time_ms;
        let view_origin = self.view_origin;
        let number_shaders = self.number_shaders;
        let blood_trail_shader = self.blood_trail_shader;

        let mut events = Vec::new();
        let mut pending_trails = Vec::new();
        let mut rng_seed = self.rng_seed;

        let mut idx = 0;
        while idx < self.entities.len() {
            if now_ms >= self.entities[idx].end_time {
                let _ = self.entities.remove(idx);
                continue;
            }

            let step = {
                let le = &mut self.entities[idx];
                match le.le_type {
                    LocalEntityType::Mark => EntityStep::Keep,
                    LocalEntityType::Explosion => {
                        add_explosion(le, now_ms, renderer);
                        EntityStep::Keep
                    }
                    LocalEntityType::SpriteExplosion => {
                        add_sprite_explosion(le, now_ms, renderer);
                        EntityStep::Keep
                    }
                    LocalEntityType::Fragment => add_fragment(
                        le,
                        now_ms,
                        prev_time_ms,
                        clip,
                        renderer,
                        blood_trail_shader,
                        &mut rng_seed,
                        &mut events,
                        &mut pending_trails,
                    ),
                    LocalEntityType::MoveScaleFade => {
                        add_move_scale_fade(le, now_ms, view_origin, renderer)
                    }
                    LocalEntityType::FallScaleFade => {
                        add_fall_scale_fade(le, now_ms, view_origin, renderer)
                    }
                    LocalEntityType::FadeRgb => {
                        add_fade_rgb(le, now_ms, renderer);
                        EntityStep::Keep
                    }
                    LocalEntityType::ScaleFade => add_scale_fade(le, now_ms, view_origin, renderer),
                    LocalEntityType::ScorePlum => {
                        add_score_plum(le, now_ms, view_origin, &number_shaders, renderer)
                    }
                }
            };

            match step {
                EntityStep::Keep => idx += 1,
                EntityStep::Remove => {
                    let _ = self.entities.remove(idx);
                }
            }
        }

        self.rng_seed = rng_seed;

        // Render and retain any blood trail puffs spawned this frame so they appear immediately.
        for mut trail in pending_trails {
            if now_ms >= trail.end_time {
                continue;
            }
            if add_fall_scale_fade(&mut trail, now_ms, view_origin, renderer) == EntityStep::Keep {
                if self.entities.len() >= MAX_LOCAL_ENTITIES {
                    let _ = self.entities.pop_front();
                }
                self.entities.push_back(trail);
            }
        }

        self.last_time_ms = Some(now_ms);
        events
    }
}

fn emit_explosion_dlight(
    origin: [f32; 3],
    light: f32,
    light_color: [f32; 3],
    start_time: i32,
    end_time: i32,
    now_ms: i32,
    renderer: &mut impl RefExport,
) {
    if light <= 0.0 {
        return;
    }
    let duration = end_time.saturating_sub(start_time);
    if duration <= 0 {
        return;
    }
    let elapsed_frac = i32_to_f32(now_ms.saturating_sub(start_time)) / i32_to_f32(duration);
    let intensity_scale = if elapsed_frac < 0.5 {
        1.0
    } else {
        (1.0 - (elapsed_frac - 0.5) * 2.0).max(0.0)
    };
    renderer.add_light_to_scene(origin, light * intensity_scale, light_color);
}

fn add_explosion(ex: &LocalEntity, now_ms: i32, renderer: &mut impl RefExport) {
    renderer.add_ref_entity_to_scene(&ex.ref_entity);
    emit_explosion_dlight(
        ex.ref_entity.origin,
        ex.light,
        ex.light_color,
        ex.start_time,
        ex.end_time,
        now_ms,
        renderer,
    );
}

fn add_sprite_explosion(le: &LocalEntity, now_ms: i32, renderer: &mut impl RefExport) {
    let mut re = le.ref_entity;
    let duration = le.end_time.saturating_sub(le.start_time);
    let c = if duration > 0 {
        (i32_to_f32(le.end_time.saturating_sub(now_ms)) / i32_to_f32(duration)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    re.shader_rgba = [0xff, 0xff, 0xff, f32_to_u8_clamped(255.0 * c * 0.33)];
    re.re_type = RefEntityType::Sprite;
    re.radius = 42.0 * (1.0 - c) + 30.0;

    renderer.add_ref_entity_to_scene(&re);
    emit_explosion_dlight(
        re.origin,
        le.light,
        le.light_color,
        le.start_time,
        le.end_time,
        now_ms,
        renderer,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal fragment step threading frame time, clipmap, renderer, RNG, and event buffers"
)]
fn add_fragment(
    le: &mut LocalEntity,
    now_ms: i32,
    prev_time_ms: Option<i32>,
    clip: Option<&ClipMap>,
    renderer: &mut impl RefExport,
    blood_trail_shader: QHandle,
    rng_seed: &mut i32,
    events: &mut Vec<LocalEntityEvent>,
    pending_trails: &mut Vec<LocalEntity>,
) -> EntityStep {
    if le.pos.tr_type == TrajectoryType::Stationary {
        let remaining = le.end_time.saturating_sub(now_ms);
        if remaining < SINK_TIME {
            le.ref_entity.lighting_origin = le.ref_entity.origin;
            le.ref_entity.renderfx |= RF_LIGHTING_ORIGIN;
            let old_z = le.ref_entity.origin[2];
            let frac = i32_to_f32(remaining.max(0)) / i32_to_f32(SINK_TIME);
            le.ref_entity.origin[2] -= 16.0 * (1.0 - frac);
            renderer.add_ref_entity_to_scene(&le.ref_entity);
            le.ref_entity.origin[2] = old_z;
        } else {
            renderer.add_ref_entity_to_scene(&le.ref_entity);
        }
        return EntityStep::Keep;
    }

    let new_origin = evaluate_trajectory(&le.pos, now_ms);

    if let Some(cm) = clip {
        let trace = box_trace(
            cm,
            le.ref_entity.origin,
            new_origin,
            [0.0; 3],
            [0.0; 3],
            0,
            CONTENTS_SOLID,
            false,
        );

        if trace.fraction < 1.0 {
            if ((cm.point_contents(trace.endpos, 0) | trace.contents) & CONTENTS_NODROP) != 0 {
                return EntityStep::Remove;
            }

            if le.mark_type != LeMarkType::None {
                events.push(LocalEntityEvent::SpawnMark {
                    origin: trace.endpos,
                    normal: trace.plane.normal,
                    kind: le.mark_type,
                });
                le.mark_type = LeMarkType::None;
            }

            if le.bounce_sound != LeBounceSound::None {
                events.push(LocalEntityEvent::Sound {
                    origin: trace.endpos,
                    kind: le.bounce_sound,
                });
                le.bounce_sound = LeBounceSound::None;
            }

            reflect_velocity(le, &trace, now_ms, prev_time_ms);
            renderer.add_ref_entity_to_scene(&le.ref_entity);
            return EntityStep::Keep;
        }
    }

    le.ref_entity.origin = new_origin;
    if le.le_flags.contains(LocalEntityFlags::TUMBLE) {
        let angles = evaluate_trajectory(&le.angles, now_ms);
        le.ref_entity.axis = angles_to_axis(&angles);
    }

    renderer.add_ref_entity_to_scene(&le.ref_entity);

    if le.bounce_sound == LeBounceSound::Gib && blood_trail_shader.is_valid() {
        spawn_blood_trail(
            le,
            now_ms,
            prev_time_ms,
            blood_trail_shader,
            rng_seed,
            pending_trails,
        );
    }

    EntityStep::Keep
}

fn reflect_velocity(
    le: &mut LocalEntity,
    trace: &ioq3_qcommon::cm_trace::TraceResult,
    now_ms: i32,
    prev_time_ms: Option<i32>,
) {
    let step_start = prev_time_ms.unwrap_or(le.pos.tr_time).max(le.pos.tr_time);
    let step_ms = now_ms.saturating_sub(step_start).max(0);
    let hit_offset = f32_to_i32_trunc(i32_to_f32(step_ms) * trace.fraction);
    let hit_time = step_start.saturating_add(hit_offset);

    let velocity = evaluate_trajectory_delta(&le.pos, hit_time);
    let dot = dot_product(&velocity, &trace.plane.normal);
    let reflected = vector_ma(&velocity, -2.0 * dot, &trace.plane.normal);
    le.pos.tr_delta = vector_scale(&reflected, le.bounce_factor);
    le.pos.tr_base = trace.endpos;
    le.pos.tr_time = now_ms;
    le.ref_entity.origin = trace.endpos;

    let step_f = i32_to_f32(step_ms);
    if trace.allsolid
        || (trace.plane.normal[2] > 0.0
            && (le.pos.tr_delta[2] < 40.0 || le.pos.tr_delta[2] < -step_f * le.pos.tr_delta[2]))
    {
        le.pos.tr_type = TrajectoryType::Stationary;
    }
}

fn spawn_blood_trail(
    le: &LocalEntity,
    now_ms: i32,
    prev_time_ms: Option<i32>,
    blood_trail_shader: QHandle,
    rng_seed: &mut i32,
    out: &mut Vec<LocalEntity>,
) {
    const STEP: i32 = 150;
    let prev = prev_time_ms.unwrap_or(le.pos.tr_time).max(le.pos.tr_time);
    let mut t = STEP * ((prev.saturating_add(STEP)) / STEP);
    let t2 = STEP * (now_ms / STEP);

    while t <= t2 {
        let origin = evaluate_trajectory(&le.pos, t);
        let duration = 2_000;
        let mut blood = LocalEntity {
            le_type: LocalEntityType::FallScaleFade,
            le_flags: LocalEntityFlags::NONE,
            start_time: t,
            end_time: t.saturating_add(duration),
            fade_in_time: 0,
            life_rate: 1.0 / i32_to_f32(duration),
            pos: Trajectory {
                tr_type: TrajectoryType::Linear,
                tr_time: t,
                tr_duration: 0,
                tr_base: origin,
                tr_delta: [0.0, 0.0, 40.0],
            },
            color: [1.0, 1.0, 1.0, 1.0],
            radius: 20.0,
            ..LocalEntity::default()
        };
        blood.ref_entity.re_type = RefEntityType::Sprite;
        blood.ref_entity.rotation = q_random(rng_seed) * 360.0;
        blood.ref_entity.radius = 20.0;
        blood.ref_entity.shader_time = i32_to_f32(t) * 0.001;
        blood.ref_entity.origin = origin;
        blood.ref_entity.custom_shader = blood_trail_shader;
        blood.ref_entity.shader_rgba = [0xff; 4];
        out.push(blood);
        t = t.saturating_add(STEP);
    }
}

fn add_fade_rgb(le: &mut LocalEntity, now_ms: i32, renderer: &mut impl RefExport) {
    let c = (i32_to_f32(le.end_time.saturating_sub(now_ms)) * le.life_rate).clamp(0.0, 1.0);
    let c_255 = c * 255.0;
    le.ref_entity.shader_rgba = [
        f32_to_u8_clamped(le.color[0] * c_255),
        f32_to_u8_clamped(le.color[1] * c_255),
        f32_to_u8_clamped(le.color[2] * c_255),
        f32_to_u8_clamped(le.color[3] * c_255),
    ];
    renderer.add_ref_entity_to_scene(&le.ref_entity);
}

fn add_move_scale_fade(
    le: &mut LocalEntity,
    now_ms: i32,
    view_origin: Option<[f32; 3]>,
    renderer: &mut impl RefExport,
) -> EntityStep {
    let c = if le.fade_in_time > le.start_time && now_ms < le.fade_in_time {
        let span = le.fade_in_time.saturating_sub(le.start_time);
        if span > 0 {
            1.0 - i32_to_f32(le.fade_in_time.saturating_sub(now_ms)) / i32_to_f32(span)
        } else {
            1.0
        }
    } else {
        i32_to_f32(le.end_time.saturating_sub(now_ms)) * le.life_rate
    }
    .clamp(0.0, 1.0);

    le.ref_entity.shader_rgba[3] = f32_to_u8_clamped(255.0 * c * le.color[3]);
    if !le.le_flags.contains(LocalEntityFlags::PUFF_DONT_SCALE) {
        le.ref_entity.radius = le.radius * (1.0 - c) + 8.0;
    }

    le.ref_entity.origin = evaluate_trajectory(&le.pos, now_ms);

    if let Some(vieworg) = view_origin {
        let len = vector_length(&vector_subtract(&le.ref_entity.origin, &vieworg));
        if len < le.radius {
            return EntityStep::Remove;
        }
    }

    renderer.add_ref_entity_to_scene(&le.ref_entity);
    EntityStep::Keep
}

fn add_scale_fade(
    le: &mut LocalEntity,
    now_ms: i32,
    view_origin: Option<[f32; 3]>,
    renderer: &mut impl RefExport,
) -> EntityStep {
    let c = (i32_to_f32(le.end_time.saturating_sub(now_ms)) * le.life_rate).clamp(0.0, 1.0);
    le.ref_entity.shader_rgba[3] = f32_to_u8_clamped(255.0 * c * le.color[3]);
    le.ref_entity.radius = le.radius * (1.0 - c) + 8.0;

    if let Some(vieworg) = view_origin {
        let len = vector_length(&vector_subtract(&le.ref_entity.origin, &vieworg));
        if len < le.radius {
            return EntityStep::Remove;
        }
    }

    renderer.add_ref_entity_to_scene(&le.ref_entity);
    EntityStep::Keep
}

fn add_fall_scale_fade(
    le: &mut LocalEntity,
    now_ms: i32,
    view_origin: Option<[f32; 3]>,
    renderer: &mut impl RefExport,
) -> EntityStep {
    let c = (i32_to_f32(le.end_time.saturating_sub(now_ms)) * le.life_rate).clamp(0.0, 1.0);
    le.ref_entity.shader_rgba[3] = f32_to_u8_clamped(255.0 * c * le.color[3]);
    le.ref_entity.origin[2] = le.pos.tr_base[2] - (1.0 - c) * le.pos.tr_delta[2];
    le.ref_entity.radius = le.radius * (1.0 - c) + 16.0;

    if let Some(vieworg) = view_origin {
        let len = vector_length(&vector_subtract(&le.ref_entity.origin, &vieworg));
        if len < le.radius {
            return EntityStep::Remove;
        }
    }

    renderer.add_ref_entity_to_scene(&le.ref_entity);
    EntityStep::Keep
}

fn add_score_plum(
    le: &mut LocalEntity,
    now_ms: i32,
    view_origin: Option<[f32; 3]>,
    number_shaders: &[QHandle; 11],
    renderer: &mut impl RefExport,
) -> EntityStep {
    let c = (i32_to_f32(le.end_time.saturating_sub(now_ms)) * le.life_rate).clamp(0.0, 1.0);
    let score = f32_to_i32_trunc(le.radius);

    let rgb = if score < 0 {
        [0xff, 0x11, 0x11]
    } else if score >= 50 {
        [0xff, 0x00, 0xff]
    } else if score >= 20 {
        [0x00, 0x00, 0xff]
    } else if score >= 10 {
        [0xff, 0xff, 0x00]
    } else if score >= 2 {
        [0x00, 0xff, 0x00]
    } else {
        [0xff, 0xff, 0xff]
    };

    let alpha = if c < 0.25 {
        f32_to_u8_clamped(255.0 * 4.0 * c)
    } else {
        0xff
    };

    le.ref_entity.shader_rgba = [rgb[0], rgb[1], rgb[2], alpha];
    le.ref_entity.re_type = RefEntityType::Sprite;
    le.ref_entity.radius = SCORE_PLUM_NUMBER_SIZE * 0.5;

    let mut origin = le.pos.tr_base;
    origin[2] += 110.0 - c * 100.0;

    let vec = if let Some(vieworg) = view_origin {
        let dir = vector_subtract(&vieworg, &origin);
        let mut right = cross_product(&dir, &[0.0, 0.0, 1.0]);
        if vector_normalize(&mut right) == 0.0 {
            [1.0, 0.0, 0.0]
        } else {
            right
        }
    } else {
        [1.0, 0.0, 0.0]
    };

    let sway = f64_to_f32(-10.0 + 20.0 * (f64::from(c) * TAU64).sin());
    origin = vector_ma(&origin, sway, &vec);

    if let Some(vieworg) = view_origin {
        let len = vector_length(&vector_subtract(&origin, &vieworg));
        if len < 20.0 {
            return EntityStep::Remove;
        }
    }

    let mut digits = [0_usize; 11];
    let mut num_digits = 0_usize;
    let mut remaining = score.unsigned_abs();
    while !(num_digits > 0 && remaining == 0) && num_digits < 10 {
        digits[num_digits] = usize::try_from(remaining % 10).unwrap_or(0);
        remaining /= 10;
        num_digits += 1;
    }
    if score < 0 && num_digits < digits.len() {
        digits[num_digits] = 10;
        num_digits += 1;
    }

    let half_digits = usize_to_f32(num_digits) * 0.5;
    for i in 0..num_digits {
        let offset = (half_digits - usize_to_f32(i)) * SCORE_PLUM_NUMBER_SIZE;
        le.ref_entity.origin = vector_ma(&origin, offset, &vec);
        let digit = digits[num_digits - 1 - i];
        let shader = number_shaders[digit];
        if shader.is_valid() {
            le.ref_entity.custom_shader = shader;
        }
        renderer.add_ref_entity_to_scene(&le.ref_entity);
    }

    EntityStep::Keep
}

// ============================================================================
// Impact mark pool (code/cgame/cg_marks.c)
// ============================================================================

/// How an impact mark fades out over its final [`MARK_FADE_TIME`] ms (`alphaFade` in `cg_marks.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MarkFadeMode {
    /// Modulate alpha (`modulate[3]`) to zero while preserving RGB (`alphaFade = qtrue`).
    #[default]
    AlphaFade,
    /// Modulate RGB (`modulate[0..3]`) toward zero while preserving alpha (`alphaFade = qfalse`).
    ColorFade,
}

/// Whether an impact mark is stored in [`MarkPolyPool`] or emitted for a single frame.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MarkPersistence {
    /// Save clipped mark fragments in the pool for [`MARK_TOTAL_TIME`] ms.
    #[default]
    Persistent,
    /// Immediately submit clipped fragments without storing them in the pool.
    Temporary,
}

/// Descriptor for projecting an impact decal onto world geometry (`CG_ImpactMark`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImpactMarkParams {
    /// Decal shader handle.
    pub shader: QHandle,
    /// World-space impact position (typically within 1 unit of the hit surface).
    pub origin: [f32; 3],
    /// Impact surface normal pointing away from the surface.
    pub normal: [f32; 3],
    /// In-plane texture rotation in degrees.
    pub orientation_deg: f32,
    /// RGBA color multiplier in `[0.0, 1.0]`.
    pub color: [f32; 4],
    /// Alpha vs RGB fade mode over the last [`MARK_FADE_TIME`] ms.
    pub fade_mode: MarkFadeMode,
    /// Half-size (radius) of the projected decal square in world units.
    pub radius: f32,
    /// Creation timestamp in milliseconds.
    pub now_ms: i32,
}

impl Default for ImpactMarkParams {
    fn default() -> Self {
        Self {
            shader: QHandle::INVALID,
            origin: [0.0; 3],
            normal: [0.0, 0.0, 1.0],
            orientation_deg: 0.0,
            color: [1.0, 1.0, 1.0, 1.0],
            fade_mode: MarkFadeMode::AlphaFade,
            radius: 16.0,
            now_ms: 0,
        }
    }
}

/// Stored impact decal polygon (`markPoly_t` in `cg_local.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MarkPoly {
    /// Shader handle bound when submitting the polygon.
    pub shader: QHandle,
    /// Creation timestamp in milliseconds.
    pub time_ms: i32,
    /// Fade-out mode applied during the last [`MARK_FADE_TIME`] ms.
    pub fade_mode: MarkFadeMode,
    /// Base RGBA color bytes prior to fade modulation.
    pub base_color: [u8; 4],
    /// Clipped decal polygon vertices (`xyz`, planar `st`, modulated RGBA).
    pub verts: Vec<PolyVert>,
}

/// Pool of projected wall/floor impact marks (`code/cgame/cg_marks.c`).
///
/// Marks are ordered oldest-first (`front`) to newest-last (`back`). When
/// [`MAX_MARK_POLYS`] is reached, adding a new mark recycles the oldest mark.
#[derive(Clone, Debug)]
pub struct MarkPolyPool {
    marks: VecDeque<MarkPoly>,
    energy_mark_shader: Option<QHandle>,
}

impl Default for MarkPolyPool {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkPolyPool {
    /// Create an empty impact mark pool with capacity [`MAX_MARK_POLYS`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            marks: VecDeque::with_capacity(MAX_MARK_POLYS),
            energy_mark_shader: None,
        }
    }

    /// Clear all stored impact marks (`CG_InitMarkPolys`).
    pub fn clear(&mut self) {
        self.marks.clear();
    }

    /// Number of currently active impact mark polygons.
    #[must_use]
    pub fn len(&self) -> usize {
        self.marks.len()
    }

    /// Return `true` when no impact marks are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// Iterate over active impact marks from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &MarkPoly> {
        self.marks.iter()
    }

    /// Borrow the oldest active mark polygon, if any.
    #[must_use]
    pub fn oldest(&self) -> Option<&MarkPoly> {
        self.marks.front()
    }

    /// Borrow the most recently added mark polygon, if any.
    #[must_use]
    pub fn newest(&self) -> Option<&MarkPoly> {
        self.marks.back()
    }

    /// Configure the optional energy-burst shader whose RGB fades over 3000 ms (`energyMarkShader`).
    pub const fn set_energy_mark_shader(&mut self, shader: QHandle) {
        self.energy_mark_shader = Some(shader);
    }

    /// Directly store a pre-built mark polygon, recycling the oldest mark when
    /// the pool has reached [`MAX_MARK_POLYS`].
    pub fn add_mark_poly(
        &mut self,
        shader: QHandle,
        time_ms: i32,
        fade_mode: MarkFadeMode,
        base_color: [u8; 4],
        verts: Vec<PolyVert>,
    ) -> &mut MarkPoly {
        if self.marks.len() >= MAX_MARK_POLYS {
            let _ = self.marks.pop_front();
        }
        let idx = self.marks.len();
        self.marks.push_back(MarkPoly {
            shader,
            time_ms,
            fade_mode,
            base_color,
            verts,
        });
        &mut self.marks[idx]
    }

    /// Project a decal mark onto a [`RenderWorld`] using
    /// [`ioq3_renderer::marks::mark_fragments`], computing planar UVs rotated by
    /// `params.orientation_deg` at `params.radius`, and storing all resulting
    /// fragments in the pool (`CG_ImpactMark`).
    ///
    /// Returns the number of mark fragments stored.
    pub fn impact_mark(&mut self, world: &RenderWorld, params: &ImpactMarkParams) -> usize {
        let Some(basis) = MarkProjectionBasis::from_params(params) else {
            return 0;
        };
        let owned = collect_overlapping_world_surfaces(world, &basis);
        if owned.is_empty() {
            return 0;
        }
        let mark_surfaces: Vec<MarkSurface<'_>> = owned
            .iter()
            .map(OwnedMarkSurface::as_mark_surface)
            .collect();
        self.project_and_store(&basis, &mark_surfaces, params)
    }

    /// Project a decal mark onto world geometry via [`RefExport::mark_fragments`],
    /// computing planar UVs rotated by `params.orientation_deg` at `params.radius`,
    /// and storing all resulting fragments in the pool (`CG_ImpactMark`).
    ///
    /// Returns the number of mark fragments stored.
    pub fn impact_mark_renderer(
        &mut self,
        renderer: &impl RefExport,
        params: &ImpactMarkParams,
    ) -> usize {
        let Some(basis) = MarkProjectionBasis::from_params(params) else {
            return 0;
        };
        let (points, fragments) = renderer.mark_fragments(
            &basis.original_points,
            basis.projection,
            MAX_MARK_POINTS,
            MAX_MARK_FRAGMENTS,
        );
        self.store_mark_fragments(&basis, &points, &fragments, params)
    }

    /// Project a decal mark onto explicit [`MarkSurface`] slices and store the
    /// resulting fragments in the pool.
    ///
    /// Returns the number of mark fragments stored.
    pub fn impact_mark_surfaces(
        &mut self,
        surfaces: &[MarkSurface<'_>],
        params: &ImpactMarkParams,
    ) -> usize {
        let Some(basis) = MarkProjectionBasis::from_params(params) else {
            return 0;
        };
        self.project_and_store(&basis, surfaces, params)
    }

    /// Project a decal mark onto a [`RenderWorld`] with explicit [`MarkPersistence`].
    ///
    /// [`MarkPersistence::Persistent`] stores fragments in the pool;
    /// [`MarkPersistence::Temporary`] immediately submits clipped fragments to
    /// `renderer` without storing them (matching `temporary = qtrue` in `CG_ImpactMark`).
    ///
    /// Returns the number of fragments generated.
    pub fn impact_mark_with_persistence(
        &mut self,
        world: &RenderWorld,
        params: &ImpactMarkParams,
        persistence: MarkPersistence,
        renderer: &mut impl RefExport,
    ) -> usize {
        match persistence {
            MarkPersistence::Persistent => self.impact_mark(world, params),
            MarkPersistence::Temporary => {
                let Some(basis) = MarkProjectionBasis::from_params(params) else {
                    return 0;
                };
                let owned = collect_overlapping_world_surfaces(world, &basis);
                if owned.is_empty() {
                    return 0;
                }
                let mark_surfaces: Vec<MarkSurface<'_>> = owned
                    .iter()
                    .map(OwnedMarkSurface::as_mark_surface)
                    .collect();
                let polys = build_projected_mark_polys(&basis, &mark_surfaces, params);
                let count = polys.len();
                for verts in &polys {
                    renderer.add_poly_to_scene(params.shader, verts);
                }
                count
            }
        }
    }

    /// Expire marks at `age >= MARK_TOTAL_TIME`, fade marks within their final
    /// [`MARK_FADE_TIME`] ms, and submit active marks to `renderer` (`CG_AddMarks`).
    ///
    /// Returns the number of mark polygons submitted to `renderer`.
    pub fn add_marks(&mut self, now_ms: i32, renderer: &mut impl RefExport) -> usize {
        let fade_denom = u32::try_from(MARK_FADE_TIME).unwrap_or(1_000);
        let energy_shader = self.energy_mark_shader;
        let mut submitted = 0_usize;
        let mut idx = 0_usize;

        while idx < self.marks.len() {
            let expire_time = self.marks[idx].time_ms.saturating_add(MARK_TOTAL_TIME);
            if now_ms >= expire_time {
                let _ = self.marks.remove(idx);
                continue;
            }

            let mp = &mut self.marks[idx];
            let mut color = mp.base_color;

            if energy_shader == Some(mp.shader) {
                let elapsed = i32_to_f32(now_ms.saturating_sub(mp.time_ms).max(0));
                let fade = 450.0 - 450.0 * (elapsed / 3_000.0);
                if fade < 255.0 {
                    let scale = fade.clamp(0.0, 255.0) / 255.0;
                    color[0] = f32_to_u8_clamped(f32::from(color[0]) * scale);
                    color[1] = f32_to_u8_clamped(f32::from(color[1]) * scale);
                    color[2] = f32_to_u8_clamped(f32::from(color[2]) * scale);
                }
            }

            let remaining = expire_time.saturating_sub(now_ms);
            if remaining < MARK_FADE_TIME {
                let t_u32 = u32::try_from(remaining.max(0)).unwrap_or(0);
                match mp.fade_mode {
                    MarkFadeMode::AlphaFade => {
                        color[3] =
                            u8::try_from((u32::from(color[3]) * t_u32) / fade_denom).unwrap_or(0);
                    }
                    MarkFadeMode::ColorFade => {
                        color[0] =
                            u8::try_from((u32::from(color[0]) * t_u32) / fade_denom).unwrap_or(0);
                        color[1] =
                            u8::try_from((u32::from(color[1]) * t_u32) / fade_denom).unwrap_or(0);
                        color[2] =
                            u8::try_from((u32::from(color[2]) * t_u32) / fade_denom).unwrap_or(0);
                    }
                }
            }

            for vert in &mut mp.verts {
                vert.modulate = color;
            }

            if !mp.verts.is_empty() {
                renderer.add_poly_to_scene(mp.shader, &mp.verts);
                submitted += 1;
            }

            idx += 1;
        }

        submitted
    }

    fn project_and_store(
        &mut self,
        basis: &MarkProjectionBasis,
        surfaces: &[MarkSurface<'_>],
        params: &ImpactMarkParams,
    ) -> usize {
        let (points, fragments) = mark_fragments(
            &basis.original_points,
            basis.projection,
            surfaces,
            MAX_MARK_POINTS,
            MAX_MARK_FRAGMENTS,
        );
        self.store_mark_fragments(basis, &points, &fragments, params)
    }

    fn store_mark_fragments(
        &mut self,
        basis: &MarkProjectionBasis,
        points: &[[f32; 3]],
        fragments: &[ioq3_renderer::types::MarkFragment],
        params: &ImpactMarkParams,
    ) -> usize {
        let base_color = color_f32_to_rgba8(params.color);
        let polys = build_mark_polys_from_fragments(basis, points, fragments, params);
        let count = polys.len();
        for verts in polys {
            let _ = self.add_mark_poly(
                params.shader,
                params.now_ms,
                params.fade_mode,
                base_color,
                verts,
            );
        }
        count
    }
}

struct MarkProjectionBasis {
    axis: [[f32; 3]; 3],
    tex_coord_scale: f32,
    original_points: [[f32; 3]; 4],
    projection: [f32; 3],
    projection_dir: [f32; 3],
    bounds_mins: [f32; 3],
    bounds_maxs: [f32; 3],
}

impl MarkProjectionBasis {
    fn from_params(params: &ImpactMarkParams) -> Option<Self> {
        if !params.radius.is_finite() || params.radius <= 0.0 {
            return None;
        }
        let (normal_len, axis0) = vector_normalize2(&params.normal);
        if !normal_len.is_finite() || normal_len == 0.0 {
            return None;
        }

        let perp = perpendicular_vector(&axis0);
        let axis2 = rotate_point_around_vector(&axis0, &perp, params.orientation_deg);
        let axis1 = cross_product(&axis0, &axis2);
        let axis = [axis0, axis1, axis2];

        let radius = params.radius;
        let tex_coord_scale = 0.5 / radius;
        let mut original_points = [[0.0_f32; 3]; 4];
        for i in 0..3 {
            original_points[0][i] = params.origin[i] - radius * axis[1][i] - radius * axis[2][i];
            original_points[1][i] = params.origin[i] + radius * axis[1][i] - radius * axis[2][i];
            original_points[2][i] = params.origin[i] + radius * axis[1][i] + radius * axis[2][i];
            original_points[3][i] = params.origin[i] - radius * axis[1][i] + radius * axis[2][i];
        }

        let projection = vector_scale(&axis0, -20.0);
        let (_, projection_dir) = vector_normalize2(&projection);

        let (mut bounds_mins, mut bounds_maxs) = clear_bounds();
        for point in &original_points {
            add_point_to_bounds(point, &mut bounds_mins, &mut bounds_maxs);
            let projected = vector_add(point, &projection);
            add_point_to_bounds(&projected, &mut bounds_mins, &mut bounds_maxs);
            let behind = vector_ma(point, -20.0, &projection_dir);
            add_point_to_bounds(&behind, &mut bounds_mins, &mut bounds_maxs);
        }

        Some(Self {
            axis,
            tex_coord_scale,
            original_points,
            projection,
            projection_dir,
            bounds_mins,
            bounds_maxs,
        })
    }
}

fn build_projected_mark_polys(
    basis: &MarkProjectionBasis,
    surfaces: &[MarkSurface<'_>],
    params: &ImpactMarkParams,
) -> Vec<Vec<PolyVert>> {
    let (points, fragments) = mark_fragments(
        &basis.original_points,
        basis.projection,
        surfaces,
        MAX_MARK_POINTS,
        MAX_MARK_FRAGMENTS,
    );
    build_mark_polys_from_fragments(basis, &points, &fragments, params)
}

fn build_mark_polys_from_fragments(
    basis: &MarkProjectionBasis,
    points: &[[f32; 3]],
    fragments: &[ioq3_renderer::types::MarkFragment],
    params: &ImpactMarkParams,
) -> Vec<Vec<PolyVert>> {
    let base_color = color_f32_to_rgba8(params.color);
    let mut out = Vec::with_capacity(fragments.len());

    for frag in fragments {
        let num_points = frag.num_points.min(MAX_VERTS_ON_MARK_POLY);
        if num_points < 3 {
            continue;
        }
        let Some(end) = frag.first_point.checked_add(num_points) else {
            continue;
        };
        let Some(slice) = points.get(frag.first_point..end) else {
            continue;
        };

        let mut verts = Vec::with_capacity(num_points);
        for &xyz in slice {
            let delta = vector_subtract(&xyz, &params.origin);
            let s = 0.5 + dot_product(&delta, &basis.axis[1]) * basis.tex_coord_scale;
            let t = 0.5 + dot_product(&delta, &basis.axis[2]) * basis.tex_coord_scale;
            verts.push(PolyVert {
                xyz,
                st: [s, t],
                modulate: base_color,
            });
        }
        out.push(verts);
    }

    out
}

enum OwnedMarkSurface<'a> {
    Face {
        plane_normal: [f32; 3],
        plane_dist: f32,
        verts: Vec<[f32; 3]>,
        indices: &'a [u32],
    },
    Triangles {
        verts: Vec<MarkVert>,
        indices: &'a [u32],
    },
    Grid {
        width: usize,
        height: usize,
        verts: Vec<MarkVert>,
    },
}

impl OwnedMarkSurface<'_> {
    fn as_mark_surface(&self) -> MarkSurface<'_> {
        match self {
            Self::Face {
                plane_normal,
                plane_dist,
                verts,
                indices,
            } => MarkSurface::Face {
                plane_normal: *plane_normal,
                plane_dist: *plane_dist,
                verts,
                indices,
            },
            Self::Triangles { verts, indices } => MarkSurface::Triangles { verts, indices },
            Self::Grid {
                width,
                height,
                verts,
            } => MarkSurface::Grid {
                width: *width,
                height: *height,
                verts,
            },
        }
    }
}

fn collect_overlapping_world_surfaces<'a>(
    world: &'a RenderWorld,
    basis: &MarkProjectionBasis,
) -> Vec<OwnedMarkSurface<'a>> {
    let mut owned = Vec::new();
    for surf in world.surfaces() {
        match surf {
            WorldSurface::Face {
                plane_normal,
                plane_dist,
                bounds,
                verts,
                indices,
                ..
            } => {
                if !bounds_intersect(
                    &basis.bounds_mins,
                    &basis.bounds_maxs,
                    &bounds[0],
                    &bounds[1],
                ) {
                    continue;
                }
                if dot_product(plane_normal, &basis.projection_dir) > -0.5 {
                    continue;
                }
                owned.push(OwnedMarkSurface::Face {
                    plane_normal: *plane_normal,
                    plane_dist: *plane_dist,
                    verts: verts.iter().map(|v| v.xyz).collect(),
                    indices,
                });
            }
            WorldSurface::Triangles {
                bounds,
                verts,
                indices,
                ..
            } => {
                if !bounds_intersect(
                    &basis.bounds_mins,
                    &basis.bounds_maxs,
                    &bounds[0],
                    &bounds[1],
                ) {
                    continue;
                }
                owned.push(OwnedMarkSurface::Triangles {
                    verts: verts
                        .iter()
                        .map(|v| MarkVert {
                            xyz: v.xyz,
                            normal: v.normal,
                        })
                        .collect(),
                    indices,
                });
            }
            WorldSurface::Grid { mesh, .. } => {
                if mesh.lod_radius > 0.0
                    && !bounds_intersect_sphere(
                        &basis.bounds_mins,
                        &basis.bounds_maxs,
                        &mesh.lod_origin,
                        mesh.lod_radius,
                    )
                {
                    continue;
                }
                owned.push(OwnedMarkSurface::Grid {
                    width: mesh.width,
                    height: mesh.height,
                    verts: mesh
                        .verts
                        .iter()
                        .map(|v| MarkVert {
                            xyz: v.xyz,
                            normal: v.normal,
                        })
                        .collect(),
                });
            }
            WorldSurface::Flare { .. } => {}
        }
    }
    owned
}

// ============================================================================
// Numeric conversion helpers (isolated, clamped, panic-free)
// ============================================================================

fn color_f32_to_rgba8(color: [f32; 4]) -> [u8; 4] {
    [
        float_unit_to_u8(color[0]),
        float_unit_to_u8(color[1]),
        float_unit_to_u8(color[2]),
        float_unit_to_u8(color[3]),
    ]
}

fn float_unit_to_u8(channel: f32) -> u8 {
    f32_to_u8_clamped(channel.clamp(0.0, 1.0) * 255.0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "input is verified finite and clamped to [0.0, 255.0] before u8 conversion"
)]
fn f32_to_u8_clamped(value: f32) -> u8 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    value as u8
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "millisecond timestamps and score integers are converted to f32 matching Q3 cgame"
)]
fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "delta millisecond intervals are converted to f32 matching BG_EvaluateTrajectory"
)]
fn i64_to_f32(value: i64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "delta millisecond intervals are converted to f64 for sine/cosine phase precision"
)]
fn i64_to_f64(value: i64) -> f64 {
    value as f64
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "small digit counts (<= 11) convert losslessly to f32"
)]
fn usize_to_f32(value: usize) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "trigonometric f64 results are narrowed to f32 matching Q3 C libm casts"
)]
fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "input is verified finite and clamped to representable i32 range before truncation"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(-2_147_483_520.0, 2_147_483_520.0) as i32
}
