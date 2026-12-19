//! Native cgame view setup and player-state prediction (`code/cgame/cg_view.c`,
//! `code/cgame/cg_predict.c`).
//!
//! This module implements Quake III Arena's client-side movement prediction replay,
//! prediction error decay, collision queries over a [`ClipMap`] plus solid entity
//! bounding boxes, viewport/FOV computation (including 4:3 reference scaling, zoom
//! transitions, and underwater sinusoidal distortion), first-person view smoothing
//! and bobbing, third-person wall-clipped orbit camera, and frame submission to
//! [`RefExport`].
//!
//! Because `ioq3-cgame` intentionally does not depend on `ioq3-game`, movement
//! stepping is abstracted behind [`PmovePredictor`], allowing callers such as
//! `ioq3-client` or tests to plug in `ioq3_game::bg_pmove::pmove` or any custom
//! predictor.

use std::f64::consts::{PI as PI64, TAU as TAU64};

use ioq3_qcommon::cm_bounds::SURFACE_CLIP_EPSILON;
use ioq3_qcommon::cm_load::{
    CONTENTS_LAVA, CONTENTS_PLAYERCLIP, CONTENTS_SLIME, CONTENTS_SOLID, CONTENTS_WATER, CPlane,
    ClipMap,
};
use ioq3_qcommon::cm_test::transformed_point_contents;
use ioq3_qcommon::cm_trace::{TraceResult, box_trace, transformed_box_trace};
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    Vec3, angle_vectors, angles_to_axis, dot_product, lerp_angle, vector_add, vector_length,
    vector_ma, vector_scale, vector_subtract,
};
use ioq3_renderer::types::{
    QHandle, RDF_HYPERSPACE, RDF_NOWORLDMODEL, RF_FIRST_PERSON, RefDef, RefEntity, RefEntityType,
    RefExport, StereoFrame,
};

use crate::cg_public::CgameSnapshot;
use crate::cl_input::{PITCH, ROLL, YAW};

// ---------------------------------------------------------------------------
// Constants (`code/cgame/cg_local.h`, `cg_view.c`, `cg_predict.c`, `bg_public.h`)
// ---------------------------------------------------------------------------

/// Duration in milliseconds over which stair step-up view offsets are smoothed (`STEP_TIME`).
pub const STEP_TIME: i32 = 200;

/// Duration in milliseconds over which crouching viewheight changes are smoothed (`DUCK_TIME`).
pub const DUCK_TIME: i32 = 100;

/// Duration in milliseconds of the downward landing deflection phase (`LAND_DEFLECT_TIME`).
pub const LAND_DEFLECT_TIME: i32 = 150;

/// Duration in milliseconds of the upward return phase after landing (`LAND_RETURN_TIME`).
pub const LAND_RETURN_TIME: i32 = 300;

/// Duration in milliseconds of the initial damage kick deflection phase (`DAMAGE_DEFLECT_TIME`).
pub const DAMAGE_DEFLECT_TIME: i32 = 100;

/// Duration in milliseconds of the return phase after a damage view kick (`DAMAGE_RETURN_TIME`).
pub const DAMAGE_RETURN_TIME: i32 = 400;

/// Total duration in milliseconds of the first-person damage blend overlay (`DAMAGE_TIME`).
pub const DAMAGE_TIME: i32 = 500;

/// Duration in milliseconds of a zoom-in or zoom-out FOV transition (`ZOOM_TIME`).
pub const ZOOM_TIME: i32 = 150;

/// Maximum accumulated stair step-up offset in world units (`MAX_STEP_CHANGE`).
pub const MAX_STEP_CHANGE: f32 = 32.0;

/// Damping factor used for third-person camera smoothing (`CAMERA_DAMP_FACTOR`).
pub const CAMERA_DAMP_FACTOR: f32 = 0.2;

/// Maximum number of buffered `UserCmd` entries replayed during prediction (`CMD_BACKUP`).
pub const MAX_PREDICT_CMDS: usize = 64;

/// Extended command history ceiling so high-FPS clients (250–1000 FPS) never overflow
/// prediction history across a 50–100 ms snapshot interpolation window.
const MAX_EXTENDED_PREDICT_CMDS: usize = 512;

/// Default horizontal field of view in degrees at a 4:3 reference aspect (`cg_fov`).
pub const DEFAULT_FOV: f32 = 90.0;

/// Default zoomed horizontal field of view in degrees (`cg_zoomfov`).
pub const DEFAULT_ZOOM_FOV: f32 = 22.5;

/// Minimum allowed user-configured horizontal FOV in degrees (`CG_CalcFov`).
pub const MIN_FOV: f32 = 1.0;

/// Maximum allowed user-configured horizontal FOV in degrees (`CG_CalcFov`).
pub const MAX_FOV: f32 = 160.0;

/// Minimum allowed `cg_viewsize` percentage (`CG_CalcVrect`).
pub const MIN_VIEWSIZE: i32 = 30;

/// Maximum allowed `cg_viewsize` percentage (`CG_CalcVrect`).
pub const MAX_VIEWSIZE: i32 = 100;

/// Forward distance in world units for the third-person camera aim focus point (`FOCUS_DISTANCE`).
pub const FOCUS_DISTANCE: f32 = 512.0;

/// Underwater sinusoidal FOV warp amplitude in degrees (`WAVE_AMPLITUDE`).
pub const WAVE_AMPLITUDE: f32 = 1.0;

/// Underwater sinusoidal FOV warp frequency in cycles per second (`WAVE_FREQUENCY`).
pub const WAVE_FREQUENCY: f32 = 0.4;

/// Capacity of the buffered announcer sound ring buffer (`MAX_SOUNDBUFFER`).
pub const MAX_SOUNDBUFFER: usize = 20;

/// Capacity of the remembered predictable event ring buffer (`MAX_PREDICTED_EVENTS`).
pub const MAX_PREDICTED_EVENTS: usize = 16;

/// Minimum interval in milliseconds between consecutive buffered announcer sounds.
pub const BUFFERED_SOUND_INTERVAL_MS: i32 = 750;

/// Bounding-box mins used to clip the third-person camera against walls (`[-4, -4, -4]`).
pub const THIRD_PERSON_CAM_MINS: Vec3 = [-4.0, -4.0, -4.0];

/// Bounding-box maxs used to clip the third-person camera against walls (`[4, 4, 4]`).
pub const THIRD_PERSON_CAM_MAXS: Vec3 = [4.0, 4.0, 4.0];

/// Default prediction-error decay duration in milliseconds (`cg_errordecay`).
pub const DEFAULT_ERROR_DECAY_MS: f32 = 100.0;

/// Default third-person chase camera distance in world units (`cg_thirdPersonRange`).
pub const DEFAULT_THIRD_PERSON_RANGE: f32 = 40.0;

/// Default third-person chase camera yaw offset in degrees (`cg_thirdPersonAngle`).
pub const DEFAULT_THIRD_PERSON_ANGLE: f32 = 0.0;

/// Default vertical walk-bob amplitude multiplier (`cg_bobup`).
pub const DEFAULT_BOB_UP: f32 = 0.005;

/// Default pitch walk-bob amplitude multiplier (`cg_bobpitch`).
pub const DEFAULT_BOB_PITCH: f32 = 0.002;

/// Default roll walk-bob amplitude multiplier (`cg_bobroll`).
pub const DEFAULT_BOB_ROLL: f32 = 0.002;

/// Default forward-velocity pitch tilt multiplier (`cg_runpitch`).
pub const DEFAULT_RUN_PITCH: f32 = 0.002;

/// Default lateral-velocity roll tilt multiplier (`cg_runroll`).
pub const DEFAULT_RUN_ROLL: f32 = 0.005;

/// Default standing eye height above player origin (`DEFAULT_VIEWHEIGHT`).
pub const DEFAULT_VIEWHEIGHT: i32 = 26;

/// Crouching eye height above player origin (`CROUCH_VIEWHEIGHT`).
pub const CROUCH_VIEWHEIGHT: i32 = 12;

/// Dead eye height relative to player origin (`DEAD_VIEWHEIGHT`).
pub const DEAD_VIEWHEIGHT: i32 = -16;

/// Minimum prediction origin mismatch length in world units before error decay activates.
pub const PREDICTION_MISS_THRESHOLD: f32 = 0.1;

/// Maximum prediction origin mismatch length in world units that decays smoothly;
/// larger discrepancies snap immediately like a teleport.
pub const MAX_ERROR_DECAY_DIST: f32 = 200.0;

/// `EF_TELEPORT_BIT`: toggled in `e_flags` whenever an entity teleports abruptly.
pub const EF_TELEPORT_BIT: i32 = 0x0000_0004;

/// `PM_NORMAL`: standard alive ground/air player movement.
pub const PM_NORMAL: i32 = 0;

/// `PM_SPECTATOR`: free-flying spectator movement.
pub const PM_SPECTATOR: i32 = 2;

/// `PM_DEAD`: dead player movement.
pub const PM_DEAD: i32 = 3;

/// `PM_INTERMISSION`: end-of-match intermission camera.
pub const PM_INTERMISSION: i32 = 5;

/// `PM_SPINTERMISSION`: single-player intermission camera.
pub const PM_SPINTERMISSION: i32 = 6;

/// `PMF_DUCKED`: player is currently crouched.
pub const PMF_DUCKED: i32 = 1;

/// `PMF_FOLLOW`: spectator is following another player.
pub const PMF_FOLLOW: i32 = 4096;

/// Index of health in `PlayerState::stats` (`STAT_HEALTH`).
pub const STAT_HEALTH: usize = 0;

/// Index of killer-facing yaw when dead in `PlayerState::stats` (`STAT_DEAD_YAW`).
pub const STAT_DEAD_YAW: usize = 4;

/// Index of player team in `PlayerState::persistant` (`PERS_TEAM`).
pub const PERS_TEAM: usize = 3;

/// Index of respawn counter in `PlayerState::persistant` (`PERS_SPAWN_COUNT`).
pub const PERS_SPAWN_COUNT: usize = 4;

/// Team ID for spectators (`TEAM_SPECTATOR`).
pub const TEAM_SPECTATOR: i32 = 3;

/// Deathmatch flag forcing a fixed 90-degree FOV (`DF_FIXED_FOV`).
pub const DF_FIXED_FOV: i32 = 16;

/// Snapshot flag indicating the client is not yet active in the world (`SNAPFLAG_NOT_ACTIVE`).
pub const SNAPFLAG_NOT_ACTIVE: i32 = 2;

/// Sentinel value in `EntityState::solid` indicating an inline BSP submodel (`SOLID_BMODEL`).
pub const SOLID_BMODEL: i32 = 0x00ff_ffff;

/// World entity number returned by traces hitting world brushes (`ENTITYNUM_WORLD`).
pub const ENTITYNUM_WORLD: i32 = 1022;

/// Sentinel entity number returned by traces hitting nothing (`ENTITYNUM_NONE`).
pub const ENTITYNUM_NONE: i32 = 1023;

/// Contents bit for living player/entity bounding boxes (`CONTENTS_BODY`).
pub const CONTENTS_BODY: i32 = 0x0200_0000;

/// Trace content mask for solid world geometry (`MASK_SOLID`).
pub const MASK_SOLID: i32 = CONTENTS_SOLID;

/// Content mask for any liquid volume (`MASK_WATER`).
pub const MASK_WATER: i32 = CONTENTS_WATER | CONTENTS_LAVA | CONTENTS_SLIME;

/// Trace content mask for living player collision (`MASK_PLAYERSOLID`).
pub const MASK_PLAYERSOLID: i32 = CONTENTS_SOLID | CONTENTS_PLAYERCLIP | CONTENTS_BODY;

/// Event sequence toggle bits masked off from `PlayerState::events` (`EV_EVENT_BITS`).
pub const EV_EVENT_BITS: i32 = 0x0300;

/// Predictable event: stepped up 4 units (`EV_STEP_4`).
pub const EV_STEP_4: i32 = 6;

/// Predictable event: stepped up 8 units (`EV_STEP_8`).
pub const EV_STEP_8: i32 = 7;

/// Predictable event: stepped up 12 units (`EV_STEP_12`).
pub const EV_STEP_12: i32 = 8;

/// Predictable event: stepped up 16 units (`EV_STEP_16`).
pub const EV_STEP_16: i32 = 9;

/// Predictable event: landed from a short drop (`EV_FALL_SHORT`).
pub const EV_FALL_SHORT: i32 = 10;

/// Predictable event: landed from a medium drop (`EV_FALL_MEDIUM`).
pub const EV_FALL_MEDIUM: i32 = 11;

/// Predictable event: landed from a far drop (`EV_FALL_FAR`).
pub const EV_FALL_FAR: i32 = 12;

// ---------------------------------------------------------------------------
// Focused numeric conversion helpers (explicit C-parity narrowing/precision)
// ---------------------------------------------------------------------------

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts integer millisecond deltas, viewheight, and stats directly to float"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C evaluates trig/sqrt in double (math.h) then stores back to float"
)]
const fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "alpha value is clamped to 0.0..=255.0 before narrowing to u8"
)]
fn f32_to_u8_clamped(value: f32) -> u8 {
    value.clamp(0.0, 255.0) as u8
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C PM_UpdateViewAngles wraps angle sum to signed 16-bit short before clamping"
)]
const fn i32_to_i16_wrap(value: i32) -> i16 {
    value as i16
}

// ---------------------------------------------------------------------------
// Collision helpers (`code/cgame/cg_predict.c`: CG_PointContents, CG_Trace)
// ---------------------------------------------------------------------------

/// Underwater status returned by point-contents and FOV queries.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum WaterStatus {
    /// View origin is not submerged in water, slime, or lava.
    #[default]
    Dry,
    /// View origin is inside `CONTENTS_WATER`, `CONTENTS_SLIME`, or `CONTENTS_LAVA`.
    Underwater,
}

/// Collision shape of a solid snapshot entity tested by [`cg_trace`] and [`cg_point_contents`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SolidEntityKind {
    /// Axis-aligned bounding box centered around the entity's `origin`.
    Aabb {
        /// Local minimum corner relative to `origin`.
        mins: Vec3,
        /// Local maximum corner relative to `origin`.
        maxs: Vec3,
        /// Brush/entity content flags (typically [`CONTENTS_BODY`] or [`CONTENTS_SOLID`]).
        contents: i32,
    },
    /// Inline BSP submodel referenced by `ClipMap::models[model_index]`.
    BModel {
        /// Submodel index (`1..clip_map.models.len()`).
        model_index: usize,
    },
}

/// One solid entity participating in client-side collision (`cg_solidEntities`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolidEntity {
    /// Server entity number (`entityState_t::number`).
    pub entity_num: i32,
    /// Interpolated world origin (`centity_t::lerpOrigin`).
    pub origin: Vec3,
    /// Interpolated world Euler angles (`centity_t::lerpAngles`).
    pub angles: Vec3,
    /// Geometry kind (encoded AABB or inline BSP submodel).
    pub kind: SolidEntityKind,
}

impl SolidEntity {
    /// Create a solid AABB entity with explicit local bounds and content flags.
    pub const fn aabb(
        entity_num: i32,
        origin: Vec3,
        mins: Vec3,
        maxs: Vec3,
        contents: i32,
    ) -> Self {
        Self {
            entity_num,
            origin,
            angles: [0.0; 3],
            kind: SolidEntityKind::Aabb {
                mins,
                maxs,
                contents,
            },
        }
    }

    /// Create a solid inline BSP submodel entity.
    pub const fn bmodel(entity_num: i32, model_index: usize, origin: Vec3, angles: Vec3) -> Self {
        Self {
            entity_num,
            origin,
            angles,
            kind: SolidEntityKind::BModel { model_index },
        }
    }

    /// Decode a solid snapshot [`EntityState`] matching `CG_ClipMoveToEntities`.
    ///
    /// Returns `None` when `ent.solid == 0` (non-solid) or when a `SOLID_BMODEL`
    /// entity has an invalid negative/zero `modelindex`.
    pub fn from_entity_state(ent: &EntityState) -> Option<Self> {
        if ent.solid == 0 {
            return None;
        }
        if ent.solid == SOLID_BMODEL {
            let model_index = usize::try_from(ent.modelindex).ok()?;
            if model_index == 0 {
                return None;
            }
            return Some(Self::bmodel(
                ent.number,
                model_index,
                ent.origin,
                ent.angles,
            ));
        }
        let x_u8 = u8::try_from(ent.solid & 0xff).ok()?;
        let zd_u8 = u8::try_from((ent.solid >> 8) & 0xff).ok()?;
        let zu_i16 = i16::try_from(((ent.solid >> 16) & 0xff) - 32).ok()?;
        let x = f32::from(x_u8);
        let zd = f32::from(zd_u8);
        let zu = f32::from(zu_i16);
        Some(Self::aabb(
            ent.number,
            ent.origin,
            [-x, -x, -zd],
            [x, x, zu],
            CONTENTS_BODY,
        ))
    }
}

/// Read-only view of the world [`ClipMap`] and solid snapshot entities for client traces.
#[derive(Clone, Copy, Debug, Default)]
pub struct CgCollisionWorld<'a> {
    /// Optional loaded world BSP collision map.
    pub clip_map: Option<&'a ClipMap>,
    /// Solid entities active in the current snapshot.
    pub solid_entities: &'a [SolidEntity],
}

impl<'a> CgCollisionWorld<'a> {
    /// Construct an empty collision world with no BSP map and no solid entities.
    pub const fn empty() -> Self {
        Self {
            clip_map: None,
            solid_entities: &[],
        }
    }

    /// Construct a collision world backed only by a [`ClipMap`].
    pub const fn from_clip_map(clip_map: &'a ClipMap) -> Self {
        Self {
            clip_map: Some(clip_map),
            solid_entities: &[],
        }
    }

    /// Construct a collision world with an optional [`ClipMap`] and solid entities.
    pub const fn new(clip_map: Option<&'a ClipMap>, solid_entities: &'a [SolidEntity]) -> Self {
        Self {
            clip_map,
            solid_entities,
        }
    }

    /// Query point contents at `point`, skipping `pass_entity_num` (`CG_PointContents`).
    pub fn point_contents(&self, point: Vec3, pass_entity_num: i32) -> CgPointContents {
        cg_point_contents(self, point, pass_entity_num)
    }

    /// Sweep an axis-aligned box from `start` to `end` (`CG_Trace`).
    pub fn trace(
        &self,
        start: Vec3,
        mins: Vec3,
        maxs: Vec3,
        end: Vec3,
        skip_entity_num: i32,
        mask: i32,
    ) -> CgTraceResult {
        cg_trace(self, start, mins, maxs, end, skip_entity_num, mask)
    }
}

/// Contents bitmask returned by [`cg_point_contents`] (`CG_PointContents`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct CgPointContents {
    /// Raw Quake III `CONTENTS_*` bitmask.
    pub raw: i32,
}

impl CgPointContents {
    /// Wrap a raw `CONTENTS_*` bitmask.
    pub const fn new(raw: i32) -> Self {
        Self { raw }
    }

    /// Return the underlying raw `CONTENTS_*` bitmask.
    pub const fn raw(self) -> i32 {
        self.raw
    }

    /// Return `true` when any bit in `mask` is present.
    pub const fn contains(self, mask: i32) -> bool {
        self.raw & mask != 0
    }

    /// Return `true` when `CONTENTS_SOLID` is set.
    pub const fn is_solid(self) -> bool {
        self.contains(CONTENTS_SOLID)
    }

    /// Return `true` when any liquid flag (`CONTENTS_WATER | CONTENTS_SLIME | CONTENTS_LAVA`) is set.
    pub const fn is_water(self) -> bool {
        self.contains(MASK_WATER)
    }

    /// Classify the contents as [`WaterStatus::Underwater`] or [`WaterStatus::Dry`].
    pub const fn water_status(self) -> WaterStatus {
        if self.is_water() {
            WaterStatus::Underwater
        } else {
            WaterStatus::Dry
        }
    }
}

/// Result of a client-game collision trace (`CG_Trace`), pairing geometry with hit entity number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CgTraceResult {
    /// Geometric collision sweep result (`trace_t` geometry fields).
    pub trace: TraceResult,
    /// Hit entity number: [`ENTITYNUM_WORLD`], [`ENTITYNUM_NONE`], or a solid entity number.
    pub entity_num: i32,
}

impl Default for CgTraceResult {
    fn default() -> Self {
        Self {
            trace: TraceResult::default(),
            entity_num: ENTITYNUM_NONE,
        }
    }
}

/// Evaluate world and solid-entity contents at `point` (`CG_PointContents`).
///
/// Queries the world [`ClipMap`] (when present) and ORs contents from any
/// [`SolidEntity`] whose `entity_num != pass_entity_num`.
pub fn cg_point_contents(
    world: &CgCollisionWorld<'_>,
    point: Vec3,
    pass_entity_num: i32,
) -> CgPointContents {
    let mut contents = world
        .clip_map
        .map_or(0, |clip_map| clip_map.point_contents(point, 0));

    for entity in world.solid_entities {
        if entity.entity_num == pass_entity_num {
            continue;
        }
        match entity.kind {
            SolidEntityKind::BModel { model_index } => {
                if let Some(clip_map) = world.clip_map
                    && model_index > 0
                {
                    contents |= transformed_point_contents(
                        clip_map,
                        point,
                        model_index,
                        entity.origin,
                        entity.angles,
                    );
                }
            }
            SolidEntityKind::Aabb {
                mins,
                maxs,
                contents: ent_contents,
            } => {
                let inside = (0..3).all(|axis| {
                    let lo = entity.origin[axis] + mins[axis];
                    let hi = entity.origin[axis] + maxs[axis];
                    point[axis] >= lo && point[axis] <= hi
                });
                if inside {
                    contents |= ent_contents;
                }
            }
        }
    }

    CgPointContents::new(contents)
}

fn aabb_sweep_planes(
    start: Vec3,
    end: Vec3,
    mins: Vec3,
    maxs: Vec3,
    box_origin: Vec3,
    box_mins: Vec3,
    box_maxs: Vec3,
) -> [(Vec3, f32, u8, f32, f32); 6] {
    [
        (
            [-1.0, 0.0, 0.0],
            -(box_origin[0] + box_mins[0]),
            1,
            (box_origin[0] + box_mins[0]) - (start[0] + maxs[0]),
            (box_origin[0] + box_mins[0]) - (end[0] + maxs[0]),
        ),
        (
            [1.0, 0.0, 0.0],
            box_origin[0] + box_maxs[0],
            0,
            (start[0] + mins[0]) - (box_origin[0] + box_maxs[0]),
            (end[0] + mins[0]) - (box_origin[0] + box_maxs[0]),
        ),
        (
            [0.0, -1.0, 0.0],
            -(box_origin[1] + box_mins[1]),
            2,
            (box_origin[1] + box_mins[1]) - (start[1] + maxs[1]),
            (box_origin[1] + box_mins[1]) - (end[1] + maxs[1]),
        ),
        (
            [0.0, 1.0, 0.0],
            box_origin[1] + box_maxs[1],
            0,
            (start[1] + mins[1]) - (box_origin[1] + box_maxs[1]),
            (end[1] + mins[1]) - (box_origin[1] + box_maxs[1]),
        ),
        (
            [0.0, 0.0, -1.0],
            -(box_origin[2] + box_mins[2]),
            4,
            (box_origin[2] + box_mins[2]) - (start[2] + maxs[2]),
            (box_origin[2] + box_mins[2]) - (end[2] + maxs[2]),
        ),
        (
            [0.0, 0.0, 1.0],
            box_origin[2] + box_maxs[2],
            0,
            (start[2] + mins[2]) - (box_origin[2] + box_maxs[2]),
            (end[2] + mins[2]) - (box_origin[2] + box_maxs[2]),
        ),
    ]
}

#[expect(
    clippy::too_many_arguments,
    reason = "pure Minkowski AABB sweep mirrors CM_TraceThroughBrush geometry inputs"
)]
fn trace_aabb(
    start: Vec3,
    end: Vec3,
    mins: Vec3,
    maxs: Vec3,
    box_origin: Vec3,
    box_mins: Vec3,
    box_maxs: Vec3,
    box_contents: i32,
    mask: i32,
) -> TraceResult {
    let mut result = TraceResult {
        endpos: end,
        ..TraceResult::default()
    };
    if box_contents & mask == 0 {
        return result;
    }

    let planes = aabb_sweep_planes(start, end, mins, maxs, box_origin, box_mins, box_maxs);

    let mut enter_frac = -1.0_f32;
    let mut leave_frac = 1.0_f32;
    let mut clip_plane: Option<CPlane> = None;
    let mut startout = false;
    let mut getout = false;

    for (normal, dist, signbits, d1, d2) in planes {
        if d2 > 0.0 {
            getout = true;
        }
        if d1 > 0.0 {
            startout = true;
        }
        if d1 > 0.0 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
            return result;
        }
        if d1 <= 0.0 && d2 <= 0.0 {
            continue;
        }
        if d1 > d2 {
            let frac = ((d1 - SURFACE_CLIP_EPSILON) / (d1 - d2)).max(0.0);
            if frac > enter_frac {
                enter_frac = frac;
                clip_plane = Some(CPlane {
                    normal,
                    dist,
                    signbits,
                });
            }
        } else {
            let frac = ((d1 + SURFACE_CLIP_EPSILON) / (d1 - d2)).min(1.0);
            if frac < leave_frac {
                leave_frac = frac;
            }
        }
    }

    if !startout {
        result.startsolid = true;
        if !getout {
            result.allsolid = true;
            result.fraction = 0.0;
            result.endpos = start;
            result.contents = box_contents;
        }
        return result;
    }

    if enter_frac < leave_frac && enter_frac > -1.0 && enter_frac < result.fraction {
        let enter = enter_frac.max(0.0);
        result.fraction = enter;
        result.endpos = [
            start[0] + enter * (end[0] - start[0]),
            start[1] + enter * (end[1] - start[1]),
            start[2] + enter * (end[2] - start[2]),
        ];
        if let Some(plane) = clip_plane {
            result.plane = plane;
        }
        result.contents = box_contents;
    }

    result
}

/// Trace an axis-aligned box through the world [`ClipMap`] and solid entities (`CG_Trace`).
///
/// Mirrors `CG_Trace` and `CG_ClipMoveToEntities` in `code/cgame/cg_predict.c`:
/// traces against world brushes first, then clips against every [`SolidEntity`]
/// whose `entity_num != skip_entity_num`.
pub fn cg_trace(
    world: &CgCollisionWorld<'_>,
    start: Vec3,
    mins: Vec3,
    maxs: Vec3,
    end: Vec3,
    skip_entity_num: i32,
    mask: i32,
) -> CgTraceResult {
    let world_trace = world.clip_map.map_or_else(
        || TraceResult {
            endpos: end,
            ..TraceResult::default()
        },
        |clip_map| box_trace(clip_map, start, end, mins, maxs, 0, mask, false),
    );

    let mut best = CgTraceResult {
        entity_num: if world_trace.fraction < 1.0 || world_trace.allsolid {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        },
        trace: world_trace,
    };

    if best.trace.allsolid {
        return best;
    }

    for entity in world.solid_entities {
        if entity.entity_num == skip_entity_num {
            continue;
        }
        let ent_trace = match entity.kind {
            SolidEntityKind::BModel { model_index } => {
                let Some(clip_map) = world.clip_map else {
                    continue;
                };
                if model_index == 0 {
                    continue;
                }
                transformed_box_trace(
                    clip_map,
                    start,
                    end,
                    mins,
                    maxs,
                    model_index,
                    mask,
                    entity.origin,
                    entity.angles,
                    false,
                )
            }
            SolidEntityKind::Aabb {
                mins: bmins,
                maxs: bmaxs,
                contents,
            } => trace_aabb(
                start,
                end,
                mins,
                maxs,
                entity.origin,
                bmins,
                bmaxs,
                contents,
                mask,
            ),
        };

        if ent_trace.allsolid || ent_trace.fraction < best.trace.fraction {
            best.trace = ent_trace;
            best.entity_num = entity.entity_num;
        } else if ent_trace.startsolid {
            best.trace.startsolid = true;
        }

        if best.trace.allsolid {
            return best;
        }
    }

    best
}

// ---------------------------------------------------------------------------
// Player-state prediction (`code/cgame/cg_predict.c`)
// ---------------------------------------------------------------------------

/// Abstraction for stepping a [`PlayerState`] forward by one [`UserCmd`].
///
/// Callers in `ioq3-client` can implement this trait around `ioq3_game::bg_pmove::pmove`
/// while unit tests can supply lightweight deterministic predictors.
pub trait PmovePredictor {
    /// Advance `ps` by executing `cmd`, optionally colliding against `clip_map`.
    fn step(&mut self, ps: &mut PlayerState, cmd: &UserCmd, clip_map: Option<&ClipMap>);
}

impl<F> PmovePredictor for F
where
    F: FnMut(&mut PlayerState, &UserCmd, Option<&ClipMap>),
{
    fn step(&mut self, ps: &mut PlayerState, cmd: &UserCmd, clip_map: Option<&ClipMap>) {
        self(ps, cmd, clip_map);
    }
}

/// Update `ps.viewangles` and clamp pitch from `cmd.angles + ps.delta_angles`
/// (`PM_UpdateViewAngles` in `code/game/bg_pmove.c`).
pub fn pm_update_view_angles(ps: &mut PlayerState, cmd: &UserCmd) {
    if ps.pm_type == PM_INTERMISSION
        || ps.pm_type == PM_SPINTERMISSION
        || (ps.pm_type != PM_SPECTATOR && ps.stats[STAT_HEALTH] <= 0)
    {
        return;
    }

    for axis in 0..3 {
        let mut angle = i32::from(i32_to_i16_wrap(
            cmd.angles[axis].wrapping_add(ps.delta_angles[axis]),
        ));
        if axis == PITCH {
            if angle > 16_000 {
                ps.delta_angles[axis] = 16_000_i32.wrapping_sub(cmd.angles[axis]);
                angle = 16_000;
            } else if angle < -16_000 {
                ps.delta_angles[axis] = (-16_000_i32).wrapping_sub(cmd.angles[axis]);
                angle = -16_000;
            }
        }
        ps.viewangles[axis] = f32::from(i32_to_i16_wrap(angle)) * (360.0 / 65_536.0);
    }
}

/// Whether a teleport transition occurred on the current prediction frame.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TeleportStatus {
    /// Continuous movement; prediction error decay applies normally.
    #[default]
    None,
    /// Abrupt teleport (`EF_TELEPORT_BIT` toggled, respawn, or follow switch); error decay cleared.
    Teleported,
}

/// Whether the prediction command window overflowed [`MAX_PREDICT_CMDS`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PredictionOverflow {
    /// All commands since the authoritative snapshot were available for replay.
    #[default]
    Normal,
    /// Command history wrapped past the snapshot `command_time`; prediction froze at last valid state.
    ExceededBackup,
}

/// Whether [`PredictionErrorDecay`] currently holds a non-zero decaying offset.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ErrorDecayState {
    /// No active prediction error offset.
    #[default]
    Inactive,
    /// Actively decaying a recorded prediction miss over `error_decay_ms`.
    Active,
}

/// Tracks and smoothly decays client-side prediction errors (`cg_errorDecay`).
///
/// Mirrors `cg.predictedError` and `cg.predictedErrorTime` across `cg_predict.c`
/// and `cg_view.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PredictionErrorDecay {
    /// Accumulated un-decayed error vector (`old_origin - new_origin`).
    pub error: Vec3,
    /// Timestamp in milliseconds when decay started (`cg.predictedErrorTime`).
    pub error_time: i32,
    /// Whether an active decay offset is pending.
    pub state: ErrorDecayState,
}

impl PredictionErrorDecay {
    /// Construct an inactive zeroed [`PredictionErrorDecay`].
    pub const fn new() -> Self {
        Self {
            error: [0.0; 3],
            error_time: 0,
            state: ErrorDecayState::Inactive,
        }
    }

    /// Clear any active prediction error immediately (e.g., on teleport).
    pub const fn clear(&mut self) {
        self.error = [0.0; 3];
        self.error_time = 0;
        self.state = ErrorDecayState::Inactive;
    }

    /// Record a prediction mismatch `delta = old_origin - authoritative_origin`.
    ///
    /// Small mismatches with length `<= PREDICTION_MISS_THRESHOLD` (`0.1`) are ignored.
    /// Existing active error is scaled by its remaining decay fraction before adding
    /// `delta`, matching `CG_PredictPlayerState`.
    ///
    /// Returns the Euclidean length of `delta` if a miss was recorded, or `0.0`.
    pub fn record_miss(
        &mut self,
        delta: Vec3,
        current_time: i32,
        record_time: i32,
        error_decay_ms: f32,
    ) -> f32 {
        let len = vector_length(&delta);
        if len <= PREDICTION_MISS_THRESHOLD {
            return 0.0;
        }
        if len >= MAX_ERROR_DECAY_DIST {
            self.clear();
            return 0.0;
        }
        if error_decay_ms > 0.0 && self.state == ErrorDecayState::Active {
            let elapsed = current_time.wrapping_sub(self.error_time);
            let frac = ((error_decay_ms - i32_to_f32(elapsed)) / error_decay_ms).clamp(0.0, 1.0);
            self.error = vector_scale(&self.error, frac);
        } else {
            self.error = [0.0; 3];
        }
        self.error = vector_add(&delta, &self.error);
        self.error_time = record_time;
        self.state = ErrorDecayState::Active;
        len
    }

    /// Sample the decayed error offset at `current_time` without mutating state.
    pub fn sample(&self, current_time: i32, error_decay_ms: f32) -> Vec3 {
        if error_decay_ms <= 0.0 || self.state == ErrorDecayState::Inactive {
            return [0.0; 3];
        }
        let elapsed = current_time.wrapping_sub(self.error_time);
        let frac = (error_decay_ms - i32_to_f32(elapsed)) / error_decay_ms;
        if frac > 0.0 && frac <= 1.0 {
            vector_scale(&self.error, frac)
        } else {
            [0.0; 3]
        }
    }

    /// Compute the decayed error offset at `current_time`, clearing state once expired.
    pub fn current_offset(&mut self, current_time: i32, error_decay_ms: f32) -> Vec3 {
        if error_decay_ms <= 0.0 || self.state == ErrorDecayState::Inactive {
            return [0.0; 3];
        }
        let elapsed = current_time.wrapping_sub(self.error_time);
        let frac = (error_decay_ms - i32_to_f32(elapsed)) / error_decay_ms;
        if frac > 0.0 && frac <= 1.0 {
            vector_scale(&self.error, frac)
        } else {
            self.clear();
            [0.0; 3]
        }
    }
}

/// Output produced by [`CgPredictState::predict_player_state`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PredictedState {
    /// Predicted player state at the latest replayed usercmd.
    pub ps: PlayerState,
    /// Number of usercmds replayed on top of the snapshot state.
    pub replayed_cmds: usize,
    /// Decayed error offset to add to `refdef.vieworg` (`cg_errorDecay`).
    pub error_offset: Vec3,
    /// Whether a teleport occurred on this prediction frame.
    pub teleport: TeleportStatus,
    /// Whether the command history overflowed [`MAX_PREDICT_CMDS`].
    pub overflow: PredictionOverflow,
    /// Distance of any newly detected prediction miss (`0.0` if none).
    pub miss_distance: f32,
}

/// Controls how [`CgPredictState::interpolate_player_state`] obtains view angles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InterpolateAngleMode {
    /// Smoothly interpolate `viewangles` between snapshots (demo playback / spectator follow).
    #[default]
    Interpolate,
    /// Override `viewangles` directly from the latest local [`UserCmd`] (`cg_nopredict`).
    GrabLatestCmd(UserCmd),
}

/// Whether [`CgPredictState`] has been initialized with at least one valid snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PredictionValidity {
    /// No snapshot has been predicted yet (`cg.validPPS == qfalse`).
    #[default]
    Uninitialized,
    /// `predicted_ps` holds a valid predicted state (`cg.validPPS == qtrue`).
    Valid,
}

/// Persistent client-side prediction state (`cg.predictedPlayerState`, `cg.predictedError*`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CgPredictState {
    /// Most recently predicted player state (`cg.predictedPlayerState`).
    pub predicted_ps: PlayerState,
    /// Active prediction error decay state (`cg.predictedError` / `cg.predictedErrorTime`).
    pub error_decay: PredictionErrorDecay,
    /// Whether `predicted_ps` has been initialized from a snapshot (`cg.validPPS`).
    pub validity: PredictionValidity,
    /// Pending teleport flag cleared on the next prediction check (`cg.thisFrameTeleport`).
    pub this_frame_teleport: TeleportStatus,
    /// `e_flags` from the previous snapshot used to detect `EF_TELEPORT_BIT` toggles.
    pub last_snap_e_flags: i32,
    /// Timestamp in milliseconds of the previous frame (`cg.oldTime`).
    pub old_time: i32,
    /// Server snapshot timestamp used as the prediction base (`cg.physicsTime`).
    pub physics_time: i32,
    /// Server-advertised `pmove_fixed` toggle from `CS_SYSTEMINFO`.
    pub pmove_fixed: i32,
    /// Server-advertised `pmove_msec` step in milliseconds (`8..=33`) from `CS_SYSTEMINFO`.
    pub pmove_msec: i32,
}

impl CgPredictState {
    /// Create a freshly initialized [`CgPredictState`].
    pub const fn new() -> Self {
        Self {
            predicted_ps: PlayerState {
                command_time: 0,
                pm_type: 0,
                bob_cycle: 0,
                pm_flags: 0,
                pm_time: 0,
                origin: [0.0; 3],
                velocity: [0.0; 3],
                weapon_time: 0,
                gravity: 0,
                speed: 0,
                delta_angles: [0; 3],
                ground_entity_num: 0,
                legs_timer: 0,
                legs_anim: 0,
                torso_timer: 0,
                torso_anim: 0,
                movement_dir: 0,
                grapple_point: [0.0; 3],
                e_flags: 0,
                event_sequence: 0,
                events: [0; 2],
                event_parms: [0; 2],
                external_event: 0,
                external_event_parm: 0,
                external_event_time: 0,
                client_num: 0,
                weapon: 0,
                weaponstate: 0,
                viewangles: [0.0; 3],
                viewheight: 0,
                damage_event: 0,
                damage_yaw: 0,
                damage_pitch: 0,
                damage_count: 0,
                stats: [0; 16],
                persistant: [0; 16],
                powerups: [0; 16],
                ammo: [0; 16],
                generic1: 0,
                loop_sound: 0,
                jumppad_ent: 0,
                ping: 0,
                pmove_framecount: 0,
                jumppad_frame: 0,
                entity_event_sequence: 0,
            },
            error_decay: PredictionErrorDecay::new(),
            validity: PredictionValidity::Uninitialized,
            this_frame_teleport: TeleportStatus::None,
            last_snap_e_flags: 0,
            old_time: 0,
            physics_time: 0,
            pmove_fixed: 0,
            pmove_msec: 8,
        }
    }

    /// Update server-advertised `pmove_fixed` and `pmove_msec` (`8..=33`) parameters.
    pub const fn set_pmove_params(&mut self, pmove_fixed: i32, pmove_msec: i32) {
        self.pmove_fixed = if pmove_fixed != 0 { 1 } else { 0 };
        self.pmove_msec = if pmove_msec < 8 {
            8
        } else if pmove_msec > 33 {
            33
        } else {
            pmove_msec
        };
    }

    /// Flag that the upcoming prediction frame should treat any origin jump as a teleport.
    pub const fn mark_teleport(&mut self) {
        self.this_frame_teleport = TeleportStatus::Teleported;
    }

    /// Predict the current player state by replaying unacknowledged `cmds` on top of
    /// `snap_ps` (`CG_PredictPlayerState` without an explicit [`ClipMap`] argument).
    pub fn predict_player_state(
        &mut self,
        snap_ps: &PlayerState,
        cmds: &[UserCmd],
        server_time: i32,
        error_decay_ms: f32,
        predictor: &mut impl PmovePredictor,
    ) -> PredictedState {
        self.predict_player_state_with_map(
            snap_ps,
            cmds,
            server_time,
            error_decay_ms,
            None,
            predictor,
        )
    }

    fn resolve_teleport_status(
        &mut self,
        snap_ps: &PlayerState,
        old_ps: &PlayerState,
        prev_validity: PredictionValidity,
    ) -> TeleportStatus {
        let was_valid = prev_validity == PredictionValidity::Valid;
        let teleport_bit_toggled =
            was_valid && ((snap_ps.e_flags ^ self.last_snap_e_flags) & EF_TELEPORT_BIT) != 0;
        let respawned = was_valid
            && (snap_ps.persistant[PERS_SPAWN_COUNT] != old_ps.persistant[PERS_SPAWN_COUNT]
                || snap_ps.client_num != old_ps.client_num);
        self.last_snap_e_flags = snap_ps.e_flags;
        if teleport_bit_toggled
            || respawned
            || self.this_frame_teleport == TeleportStatus::Teleported
        {
            self.error_decay.clear();
            self.this_frame_teleport = TeleportStatus::None;
            TeleportStatus::Teleported
        } else {
            TeleportStatus::None
        }
    }

    fn quantize_cmd_for_pmove(&self, cmd: &UserCmd) -> UserCmd {
        let mut step_cmd = *cmd;
        if self.pmove_fixed != 0 {
            let pmove_msec = self.pmove_msec.clamp(8, 33);
            step_cmd.server_time = step_cmd
                .server_time
                .saturating_add(pmove_msec - 1)
                .div_euclid(pmove_msec)
                .saturating_mul(pmove_msec);
        }
        step_cmd
    }

    /// Predict the current player state by replaying unacknowledged `cmds` on top of
    /// `snap_ps`, passing `clip_map` to `predictor.step` (`CG_PredictPlayerState`).
    ///
    /// Replays all commands in the trailing prediction window with
    /// `cmd.server_time > ps.command_time` (ignoring commands newer than the latest
    /// command, which may come from a previous `map_restart`), detects prediction
    /// misses when `ps.command_time == old_ps.command_time`, decays errors over
    /// `error_decay_ms`, and suppresses error decay when `EF_TELEPORT_BIT` toggles.
    pub fn predict_player_state_with_map(
        &mut self,
        snap_ps: &PlayerState,
        cmds: &[UserCmd],
        server_time: i32,
        error_decay_ms: f32,
        clip_map: Option<&ClipMap>,
        predictor: &mut impl PmovePredictor,
    ) -> PredictedState {
        let prev_validity = self.validity;
        let was_valid = prev_validity == PredictionValidity::Valid;
        if !was_valid {
            self.validity = PredictionValidity::Valid;
            self.predicted_ps = *snap_ps;
            self.last_snap_e_flags = snap_ps.e_flags;
            self.old_time = server_time;
        }

        let old_ps = self.predicted_ps;
        let teleport = self.resolve_teleport_status(snap_ps, &old_ps, prev_validity);

        let window = if cmds.len() > MAX_EXTENDED_PREDICT_CMDS {
            &cmds[cmds.len() - MAX_EXTENDED_PREDICT_CMDS..]
        } else {
            cmds
        };
        let at_capacity =
            window.len() == MAX_PREDICT_CMDS || window.len() == MAX_EXTENDED_PREDICT_CMDS;
        if at_capacity
            && let Some(oldest) = window.first()
            && oldest.server_time > snap_ps.command_time
            && oldest.server_time < server_time
        {
            let error_offset = self.error_decay.current_offset(server_time, error_decay_ms);
            self.old_time = server_time;
            return PredictedState {
                ps: self.predicted_ps,
                replayed_cmds: 0,
                error_offset,
                teleport,
                overflow: PredictionOverflow::ExceededBackup,
                miss_distance: 0.0,
            };
        }

        let latest_time = window.last().map_or(i32::MIN, |cmd| cmd.server_time);
        self.predicted_ps = *snap_ps;
        self.physics_time = server_time;

        let pmove_fixed = self.pmove_fixed != 0;
        let mut replayed_cmds = 0_usize;
        let mut checked_error = false;
        let mut miss_distance = 0.0_f32;

        for cmd in window {
            // Authentic `CG_PredictPlayerState` (`code/cgame/cg_predict.c:509`): keep
            // camera viewangles responsive at full display FPS between `pmove_fixed` ticks.
            if pmove_fixed {
                pm_update_view_angles(&mut self.predicted_ps, cmd);
            }
            if cmd.server_time <= self.predicted_ps.command_time || cmd.server_time > latest_time {
                continue;
            }
            if was_valid && !checked_error && self.predicted_ps.command_time == old_ps.command_time
            {
                checked_error = true;
                if teleport == TeleportStatus::None {
                    let delta = vector_subtract(&old_ps.origin, &self.predicted_ps.origin);
                    miss_distance = self.error_decay.record_miss(
                        delta,
                        server_time,
                        self.old_time,
                        error_decay_ms,
                    );
                }
            }
            let step_cmd = self.quantize_cmd_for_pmove(cmd);
            predictor.step(&mut self.predicted_ps, &step_cmd, clip_map);
            replayed_cmds += 1;
        }

        if was_valid
            && !checked_error
            && teleport == TeleportStatus::None
            && self.predicted_ps.command_time == old_ps.command_time
        {
            let delta = vector_subtract(&old_ps.origin, &self.predicted_ps.origin);
            miss_distance =
                self.error_decay
                    .record_miss(delta, server_time, self.old_time, error_decay_ms);
        }

        if replayed_cmds == 0
            && let Some(latest_cmd) = window.last()
        {
            pm_update_view_angles(&mut self.predicted_ps, latest_cmd);
        }

        let error_offset = self.error_decay.current_offset(server_time, error_decay_ms);
        self.old_time = server_time;

        PredictedState {
            ps: self.predicted_ps,
            replayed_cmds,
            error_offset,
            teleport,
            overflow: PredictionOverflow::Normal,
            miss_distance,
        }
    }

    /// Interpolate `predicted_ps` between `snap_ps` and `next_ps` (`CG_InterpolatePlayerState`).
    ///
    /// Used during demo playback, spectator follow mode, or when `cg_nopredict` is active.
    pub fn interpolate_player_state(
        &mut self,
        snap_ps: &PlayerState,
        snap_time: i32,
        next_ps: Option<&PlayerState>,
        next_time: i32,
        server_time: i32,
        angle_mode: InterpolateAngleMode,
    ) -> PlayerState {
        let mut out = *snap_ps;
        self.validity = PredictionValidity::Valid;
        self.last_snap_e_flags = snap_ps.e_flags;

        if let InterpolateAngleMode::GrabLatestCmd(ref cmd) = angle_mode {
            pm_update_view_angles(&mut out, cmd);
        }

        let Some(next) = next_ps else {
            self.predicted_ps = out;
            return out;
        };

        let next_teleport = ((next.e_flags ^ snap_ps.e_flags) & EF_TELEPORT_BIT) != 0
            || next.client_num != snap_ps.client_num;
        if next_teleport || next_time <= snap_time {
            self.predicted_ps = out;
            return out;
        }

        let span = next_time.wrapping_sub(snap_time);
        let frac = i32_to_f32(server_time.wrapping_sub(snap_time)) / i32_to_f32(span);

        let mut next_bob = next.bob_cycle;
        if next_bob < snap_ps.bob_cycle {
            next_bob += 256;
        }
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "C CG_InterpolatePlayerState truncates interpolated bobCycle back to int"
        )]
        {
            out.bob_cycle =
                snap_ps.bob_cycle + (frac * i32_to_f32(next_bob - snap_ps.bob_cycle)) as i32;
        }

        for axis in 0..3 {
            out.origin[axis] =
                snap_ps.origin[axis] + frac * (next.origin[axis] - snap_ps.origin[axis]);
            if matches!(angle_mode, InterpolateAngleMode::Interpolate) {
                out.viewangles[axis] =
                    lerp_angle(snap_ps.viewangles[axis], next.viewangles[axis], frac);
            }
            out.velocity[axis] =
                snap_ps.velocity[axis] + frac * (next.velocity[axis] - snap_ps.velocity[axis]);
        }

        self.predicted_ps = out;
        out
    }
}

// ---------------------------------------------------------------------------
// View configuration, state, and math (`code/cgame/cg_view.c`)
// ---------------------------------------------------------------------------

/// Zoom transition state (`cg.zoomed` and `cg.zoomTime`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ZoomState {
    /// Not zoomed and not transitioning.
    #[default]
    Off,
    /// Zooming in toward `zoom_fov` (or fully zoomed after [`ZOOM_TIME`] ms).
    ZoomingIn {
        /// Timestamp in milliseconds when `+zoom` was pressed.
        start_time_ms: i32,
    },
    /// Zooming out back to base `fov` over [`ZOOM_TIME`] ms.
    ZoomingOut {
        /// Timestamp in milliseconds when `-zoom` was released.
        start_time_ms: i32,
    },
}

impl ZoomState {
    /// Begin zooming in at `time_ms` (`CG_ZoomDown_f`).
    pub const fn zoom_down(&mut self, time_ms: i32) {
        if !matches!(self, Self::ZoomingIn { .. }) {
            *self = Self::ZoomingIn {
                start_time_ms: time_ms,
            };
        }
    }

    /// Begin zooming out at `time_ms` (`CG_ZoomUp_f`).
    pub const fn zoom_up(&mut self, time_ms: i32) {
        if matches!(self, Self::ZoomingIn { .. }) {
            *self = Self::ZoomingOut {
                start_time_ms: time_ms,
            };
        }
    }
}

/// Camera perspective selector (`cg_thirdPerson`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CameraMode {
    /// First-person camera at the player's eye position.
    #[default]
    FirstPerson,
    /// Third-person chase camera orbiting behind the player.
    ThirdPerson,
}

/// Whether server `DF_FIXED_FOV` locks the base horizontal FOV to 90 degrees.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FixedFovMode {
    /// Honor the player's configured `fov` (clamped to `1.0..=160.0`).
    #[default]
    UserSelectable,
    /// Enforce fixed 90-degree base FOV (`DF_FIXED_FOV`).
    Fixed90,
}

/// Aspect-ratio FOV scaling policy for [`calc_fov`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FovScaling {
    /// Treat `fov` as a 4:3 horizontal reference and expand `fov_x` on wider screens
    /// (Hor+ scaling, preserving `fov_y = 73.74 deg` for `fov = 90 deg` on 16:9).
    #[default]
    Reference4x3,
    /// Classic `cg_view.c` scaling: hold `fov_x` fixed and derive `fov_y` from `height / width`.
    VanillaHorizontal,
}

/// Whether the third-person camera traces against solid geometry (`com_cameraMode`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CameraCollisionMode {
    /// Clip the third-person camera against walls with an 8x8x8 box (`com_cameraMode 0`).
    #[default]
    ClipToWorld,
    /// Skip wall collision clipping (`com_cameraMode 1`).
    NoClip,
}

/// Whether prediction has entered a `trigger_teleport` hyperspace transition (`cg.hyperspace`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum HyperspaceMode {
    /// Normal world rendering.
    #[default]
    Normal,
    /// Sets `RDF_NOWORLDMODEL | RDF_HYPERSPACE` on the rendered [`RefDef`].
    Hyperspace,
}

/// Outcome of third-person camera wall collision clipping in [`offset_third_person_view`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThirdPersonClip {
    /// Unobstructed orbit behind the player at full `third_person_range`.
    Unobstructed,
    /// Camera ray hit solid geometry and pulled forward to `fraction` of full range.
    Clipped {
        /// Trace fraction in `0.0..1.0` from the initial camera ray.
        fraction: f32,
    },
}

/// Viewport rectangle computed by [`calc_vrect`] (`CG_CalcVrect`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct ViewRect {
    /// Left pixel coordinate of the centered viewport.
    pub x: i32,
    /// Top pixel coordinate of the centered viewport.
    pub y: i32,
    /// Even-aligned viewport width in pixels.
    pub width: i32,
    /// Even-aligned viewport height in pixels.
    pub height: i32,
}

/// Field-of-view calculation output from [`calc_fov`] (`CG_CalcFov`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FovResult {
    /// Final horizontal FOV in degrees (including zoom and underwater warp).
    pub fov_x: f32,
    /// Final vertical FOV in degrees (including aspect scaling and underwater warp).
    pub fov_y: f32,
    /// Whether the view origin is submerged in water/slime/lava.
    pub water: WaterStatus,
    /// Mouse sensitivity multiplier reported via `CG_SetUserCmdValue` (`cg.zoomSensitivity`).
    pub zoom_sensitivity: f32,
}

/// View configuration cvars and screen geometry consumed by [`calc_vrect`], [`calc_fov`],
/// [`offset_first_person_view`], [`offset_third_person_view`], and [`calc_view_values`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewConfig {
    /// Base horizontal field of view in degrees (`cg_fov`).
    pub fov: f32,
    /// Target horizontal field of view in degrees while zoomed (`cg_zoomfov`).
    pub zoom_fov: f32,
    /// Current zoom transition state.
    pub zoom_state: ZoomState,
    /// Active camera perspective (`cg_thirdPerson`).
    pub third_person: CameraMode,
    /// Chase camera distance behind the player in world units (`cg_thirdPersonRange`).
    pub third_person_range: f32,
    /// Chase camera yaw orbit offset in degrees (`cg_thirdPersonAngle`).
    pub third_person_angle: f32,
    /// Vertical walk-bob amplitude scale (`cg_bobup`).
    pub bob_up: f32,
    /// Pitch walk-bob amplitude scale (`cg_bobpitch`).
    pub bob_pitch: f32,
    /// Roll walk-bob amplitude scale (`cg_bobroll`).
    pub bob_roll: f32,
    /// Forward-velocity pitch tilt scale (`cg_runpitch`).
    pub run_pitch: f32,
    /// Lateral-velocity roll tilt scale (`cg_runroll`).
    pub run_roll: f32,
    /// Stereo eye separation in world units (`r_stereoSeparation` / stereo offset).
    pub stereo_separation: f32,
    /// Full framebuffer width in pixels (`glconfig.vidWidth`).
    pub screen_width: i32,
    /// Full framebuffer height in pixels (`glconfig.vidHeight`).
    pub screen_height: i32,
    /// Viewport size percentage (`cg_viewsize`, clamped to `30..=100`).
    pub view_size_pct: i32,
    /// Whether `DF_FIXED_FOV` overrides user `fov` to 90 degrees.
    pub fixed_fov: FixedFovMode,
    /// Aspect-ratio FOV scaling policy.
    pub fov_scaling: FovScaling,
    /// Whether third-person camera clips against solid world brushes.
    pub camera_collision: CameraCollisionMode,
}

impl Default for ViewConfig {
    fn default() -> Self {
        Self {
            fov: DEFAULT_FOV,
            zoom_fov: DEFAULT_ZOOM_FOV,
            zoom_state: ZoomState::Off,
            third_person: CameraMode::FirstPerson,
            third_person_range: DEFAULT_THIRD_PERSON_RANGE,
            third_person_angle: DEFAULT_THIRD_PERSON_ANGLE,
            bob_up: DEFAULT_BOB_UP,
            bob_pitch: DEFAULT_BOB_PITCH,
            bob_roll: DEFAULT_BOB_ROLL,
            run_pitch: DEFAULT_RUN_PITCH,
            run_roll: DEFAULT_RUN_ROLL,
            stereo_separation: 0.0,
            screen_width: 640,
            screen_height: 480,
            view_size_pct: MAX_VIEWSIZE,
            fixed_fov: FixedFovMode::UserSelectable,
            fov_scaling: FovScaling::Reference4x3,
            camera_collision: CameraCollisionMode::ClipToWorld,
        }
    }
}

/// Whether [`CgViewState::transition_player_state_with_mode`] should apply stair step-up
/// smoothing for `EV_STEP_*` events (`CG_EntityEvent` in `code/cgame/cg_event.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum StepSmoothingMode {
    /// Smooth predicted/local `EV_STEP_*` stair-ups over [`STEP_TIME`] ms (normal play).
    #[default]
    Enabled,
    /// Suppress `EV_STEP_*` offsets because the player origin is interpolated between snapshots
    /// (`demoPlayback`, `PMF_FOLLOW`, or `cg_nopredict`).
    Disabled,
}

/// Persistent client-game view smoothing, bobbing, damage-kick, and sound-queue state
/// (`cg_t` view fields from `code/cgame/cg_local.h`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CgViewState {
    /// Timestamp in milliseconds when the last stair step-up occurred (`cg.stepTime`).
    pub step_time: i32,
    /// Accumulated stair step-up height in world units (`cg.stepChange`).
    pub step_change: f32,
    /// Timestamp in milliseconds when the last crouch viewheight change occurred (`cg.duckTime`).
    pub duck_time: i32,
    /// Signed crouch viewheight delta (`new_viewheight - old_viewheight`, `cg.duckChange`).
    pub duck_change: f32,
    /// Timestamp in milliseconds when the last hard landing occurred (`cg.landTime`).
    pub land_time: i32,
    /// Vertical landing deflection in world units (`-8`, `-16`, or `-24`; `cg.landChange`).
    pub land_change: f32,
    /// Timestamp in milliseconds of the last damage event (`0` = none active; `cg.damageTime`).
    pub damage_time: i32,
    /// Normalized horizontal direction of the damage indicator (`cg.damageX`, in `-1.0..=1.0`).
    pub damage_x: f32,
    /// Normalized vertical direction of the damage indicator (`cg.damageY`, in `-1.0..=1.0`).
    pub damage_y: f32,
    /// Clamped damage kick intensity (`5.0..=10.0`; `cg.damageValue`).
    pub damage_value: f32,
    /// Pitch angle deflection for damage kick (`cg.v_dmg_pitch`).
    pub v_dmg_pitch: f32,
    /// Roll angle deflection for damage kick (`cg.v_dmg_roll`).
    pub v_dmg_roll: f32,
    /// Current walk-bob half-cycle bit (`(ps.bob_cycle & 128) >> 7`, `cg.bobcycle`).
    pub bob_cycle: i32,
    /// Current sinusoidal walk-bob phase factor in `0.0..=1.0` (`cg.bobfracsin`).
    pub bob_frac_sin: f32,
    /// Current horizontal player speed (`hypot(vx, vy)`, `cg.xyspeed`).
    pub xyspeed: f32,
    /// Current mouse sensitivity multiplier from zoom FOV (`cg.zoomSensitivity`).
    pub zoom_sensitivity: f32,
    /// Whether hyperspace rendering flags should be set on `RefDef`.
    pub hyperspace: HyperspaceMode,
    /// Count of active scenes rendered (`cg.clientFrame`).
    pub client_frame: i32,
    /// Timestamp in milliseconds of the previous frame (`cg.oldTime`).
    pub old_time: i32,
    /// Elapsed milliseconds between frames (`cg.frametime`).
    pub frametime: i32,
    /// Previous frame's predicted player state for transition detection.
    pub last_predicted_ps: Option<PlayerState>,
    /// Final view Euler angles `[PITCH, YAW, ROLL]` converted into `refdef.viewaxis`.
    pub refdef_view_angles: Vec3,
    event_sequence: i32,
    min_event_sequence: i32,
    predictable_events: [i32; MAX_PREDICTED_EVENTS],
    sound_buffer: [i32; MAX_SOUNDBUFFER],
    sound_buffer_in: usize,
    sound_buffer_out: usize,
    sound_time: i32,
}

impl Default for CgViewState {
    fn default() -> Self {
        Self::new()
    }
}

impl CgViewState {
    /// Construct a freshly initialized [`CgViewState`] with zeroed timers and `zoom_sensitivity = 1.0`.
    pub const fn new() -> Self {
        Self {
            step_time: 0,
            step_change: 0.0,
            duck_time: 0,
            duck_change: 0.0,
            land_time: 0,
            land_change: 0.0,
            damage_time: 0,
            damage_x: 0.0,
            damage_y: 0.0,
            damage_value: 0.0,
            v_dmg_pitch: 0.0,
            v_dmg_roll: 0.0,
            bob_cycle: 0,
            bob_frac_sin: 0.0,
            xyspeed: 0.0,
            zoom_sensitivity: 1.0,
            hyperspace: HyperspaceMode::Normal,
            client_frame: 0,
            old_time: 0,
            frametime: 0,
            last_predicted_ps: None,
            refdef_view_angles: [0.0; 3],
            event_sequence: 0,
            min_event_sequence: 0,
            predictable_events: [0; MAX_PREDICTED_EVENTS],
            sound_buffer: [0; MAX_SOUNDBUFFER],
            sound_buffer_in: 0,
            sound_buffer_out: 0,
            sound_time: 0,
        }
    }

    /// Recompute `bob_cycle`, `bob_frac_sin`, and `xyspeed` from `ps` (`CG_CalcViewValues`).
    pub fn update_bob_from_ps(&mut self, ps: &PlayerState) {
        self.bob_cycle = (ps.bob_cycle & 128) >> 7;
        let phase = (f64::from(ps.bob_cycle & 127) / 127.0) * PI64;
        self.bob_frac_sin = f64_to_f32(phase.sin().abs());
        let vx = f64::from(ps.velocity[0]);
        let vy = f64::from(ps.velocity[1]);
        self.xyspeed = f64_to_f32((vx * vx + vy * vy).sqrt());
    }

    /// Record a stair step-up of `step_height` world units at `time_ms` (`EV_STEP_*`).
    ///
    /// Accumulates any unexpired offset from a previous step and clamps to [`MAX_STEP_CHANGE`].
    pub fn record_step(&mut self, time_ms: i32, step_height: f32) {
        let delta = time_ms.wrapping_sub(self.step_time);
        let old_step = if (0..STEP_TIME).contains(&delta) {
            self.step_change * i32_to_f32(STEP_TIME - delta) / i32_to_f32(STEP_TIME)
        } else {
            0.0
        };
        self.step_change = (old_step + step_height).min(MAX_STEP_CHANGE);
        self.step_time = time_ms;
    }

    /// Record a landing deflection in world units at `time_ms` (`EV_FALL_*`).
    pub const fn record_land(&mut self, time_ms: i32, land_change: f32) {
        self.land_change = land_change;
        self.land_time = time_ms;
    }

    /// Record a crouch/stand viewheight change at `time_ms` (`CG_TransitionPlayerState`).
    pub const fn record_duck(&mut self, time_ms: i32, old_viewheight: i32, new_viewheight: i32) {
        if new_viewheight != old_viewheight {
            self.duck_change = i32_to_f32(new_viewheight.wrapping_sub(old_viewheight));
            self.duck_time = time_ms;
        }
    }

    /// Apply directional damage view kick and HUD blend coordinates (`CG_DamageFeedback`).
    pub fn apply_damage_feedback(
        &mut self,
        time_ms: i32,
        yaw_byte: i32,
        pitch_byte: i32,
        damage: i32,
        health: i32,
        viewaxis: &[Vec3; 3],
    ) {
        let scale = if health < 40 {
            1.0_f32
        } else {
            40.0_f32 / i32_to_f32(health)
        };
        let kick = (i32_to_f32(damage) * scale).clamp(5.0, 10.0);

        if yaw_byte == 255 && pitch_byte == 255 {
            self.damage_x = 0.0;
            self.damage_y = 0.0;
            self.v_dmg_roll = 0.0;
            self.v_dmg_pitch = -kick;
        } else {
            let pitch = f64_to_f32(f64::from(pitch_byte) / 255.0 * 360.0);
            let yaw = f64_to_f32(f64::from(yaw_byte) / 255.0 * 360.0);
            let (forward, _, _) = angle_vectors(&[pitch, yaw, 0.0]);
            let dir = [-forward[0], -forward[1], -forward[2]];

            let mut front = dot_product(&dir, &viewaxis[0]);
            let left = dot_product(&dir, &viewaxis[1]);
            let up = dot_product(&dir, &viewaxis[2]);

            let dist = vector_length(&[front, left, 0.0]).max(0.1);
            self.v_dmg_roll = kick * left;
            self.v_dmg_pitch = -kick * front;

            if front <= 0.1 {
                front = 0.1;
            }
            self.damage_x = (-left / front).clamp(-1.0, 1.0);
            self.damage_y = (up / dist).clamp(-1.0, 1.0);
        }

        self.damage_value = kick;
        self.damage_time = time_ms;
    }

    /// Clear active view smoothing offsets and event-sequence history (used on `map_restart`).
    pub const fn reset_transitions(&mut self) {
        self.step_time = 0;
        self.step_change = 0.0;
        self.duck_time = 0;
        self.duck_change = 0.0;
        self.land_time = 0;
        self.land_change = 0.0;
        self.damage_time = 0;
        self.damage_value = 0.0;
        self.v_dmg_pitch = 0.0;
        self.v_dmg_roll = 0.0;
        self.last_predicted_ps = None;
        self.event_sequence = 0;
        self.min_event_sequence = 0;
        self.predictable_events = [0; MAX_PREDICTED_EVENTS];
    }

    /// Clear transient vertical smoothing offsets (`step_change`, `land_change`, `duck_change`)
    /// and seed `last_predicted_ps` / predictable-event tracking from `ps` (used on spawn,
    /// respawn, or teleport so pre-transition steps never dip the camera at the new location).
    pub const fn seed_player_state(&mut self, ps: &PlayerState) {
        self.step_change = 0.0;
        self.land_change = 0.0;
        self.duck_change = 0.0;
        self.event_sequence = ps.event_sequence;
        self.min_event_sequence = ps.event_sequence;
        self.predictable_events = [0; MAX_PREDICTED_EVENTS];
        self.last_predicted_ps = Some(*ps);
    }

    /// Detect step, fall, duck, and damage transitions between `last_predicted_ps` and `new_ps`,
    /// updating view-smoothing timers and storing `new_ps` as `last_predicted_ps`.
    pub fn transition_player_state(
        &mut self,
        time_ms: i32,
        new_ps: &PlayerState,
        viewaxis: &[Vec3; 3],
    ) {
        self.transition_player_state_with_mode(
            time_ms,
            new_ps,
            viewaxis,
            StepSmoothingMode::Enabled,
        );
    }

    /// Detect step, fall, duck, and damage transitions between `last_predicted_ps` and `new_ps`,
    /// controlling whether `EV_STEP_*` stair smoothing is enabled (`CG_TransitionPlayerState` +
    /// `CG_CheckPlayerstateEvents` + `CG_EntityEvent`).
    pub fn transition_player_state_with_mode(
        &mut self,
        time_ms: i32,
        new_ps: &PlayerState,
        viewaxis: &[Vec3; 3],
        step_smoothing: StepSmoothingMode,
    ) {
        let Some(old_ps) = self.last_predicted_ps else {
            self.seed_player_state(new_ps);
            return;
        };

        let max_tracked = i32::try_from(MAX_PREDICTED_EVENTS).unwrap_or(16);
        let client_changed = new_ps.client_num != old_ps.client_num;
        let respawned = new_ps.persistant[PERS_SPAWN_COUNT] != old_ps.persistant[PERS_SPAWN_COUNT];
        let teleported = ((new_ps.e_flags ^ old_ps.e_flags) & EF_TELEPORT_BIT) != 0;
        let seq_reset = self.event_sequence.wrapping_sub(new_ps.event_sequence) > max_tracked;

        if client_changed || respawned || teleported || seq_reset {
            self.seed_player_state(new_ps);
            return;
        }

        if new_ps.damage_event != old_ps.damage_event && new_ps.damage_count > 0 {
            self.apply_damage_feedback(
                time_ms,
                new_ps.damage_yaw,
                new_ps.damage_pitch,
                new_ps.damage_count,
                new_ps.stats[STAT_HEALTH],
                viewaxis,
            );
        }

        let smooth_steps =
            step_smoothing == StepSmoothingMode::Enabled && (new_ps.pm_flags & PMF_FOLLOW) == 0;

        // Process new or server-replaced predictable step/fall events in PlayerState::events
        // without double-applying events already observed during earlier prediction frames.
        for offset in 0..2_i32 {
            let seq = new_ps.event_sequence.wrapping_sub(2 - offset);
            let slot = usize::try_from(seq & 1).unwrap_or(0);
            let raw_event = new_ps.events[slot];
            let pred_slot = usize::try_from(seq & (max_tracked - 1)).unwrap_or(0);

            let is_new = seq.wrapping_sub(self.event_sequence) >= 0;
            let is_replaced = !is_new
                && seq.wrapping_sub(self.min_event_sequence) >= 0
                && self.event_sequence.wrapping_sub(seq) <= max_tracked
                && raw_event != self.predictable_events[pred_slot];

            if !is_new && !is_replaced {
                continue;
            }

            self.predictable_events[pred_slot] = raw_event;
            if is_new {
                self.event_sequence = seq.wrapping_add(1);
            }

            let event = raw_event & !EV_EVENT_BITS;
            match event {
                EV_STEP_4 if smooth_steps => self.record_step(time_ms, 4.0),
                EV_STEP_8 if smooth_steps => self.record_step(time_ms, 8.0),
                EV_STEP_12 if smooth_steps => self.record_step(time_ms, 12.0),
                EV_STEP_16 if smooth_steps => self.record_step(time_ms, 16.0),
                EV_FALL_SHORT => self.record_land(time_ms, -8.0),
                EV_FALL_MEDIUM => self.record_land(time_ms, -16.0),
                EV_FALL_FAR => self.record_land(time_ms, -24.0),
                _ => {}
            }
        }

        self.record_duck(time_ms, old_ps.viewheight, new_ps.viewheight);
        self.last_predicted_ps = Some(*new_ps);
    }

    /// Enqueue a non-zero announcer sound handle into the ring buffer (`CG_AddBufferedSound`).
    pub fn add_buffered_sound(&mut self, sfx: i32) {
        if sfx == 0 {
            return;
        }
        self.sound_buffer[self.sound_buffer_in] = sfx;
        self.sound_buffer_in = (self.sound_buffer_in + 1) % MAX_SOUNDBUFFER;
        if self.sound_buffer_in == self.sound_buffer_out {
            self.sound_buffer_out = (self.sound_buffer_out + 1) % MAX_SOUNDBUFFER;
        }
    }

    /// Pop the next queued announcer sound if `time_ms` has passed the throttle window
    /// (`CG_PlayBufferedSounds`), advancing the cooldown by [`BUFFERED_SOUND_INTERVAL_MS`].
    pub fn poll_buffered_sound(&mut self, time_ms: i32) -> Option<i32> {
        if self.sound_time < time_ms && self.sound_buffer_out != self.sound_buffer_in {
            let sfx = self.sound_buffer[self.sound_buffer_out];
            if sfx != 0 {
                self.sound_buffer[self.sound_buffer_out] = 0;
                self.sound_buffer_out = (self.sound_buffer_out + 1) % MAX_SOUNDBUFFER;
                self.sound_time = time_ms.wrapping_add(BUFFERED_SOUND_INTERVAL_MS);
                return Some(sfx);
            }
        }
        None
    }

    /// Return the number of sounds currently queued in the announcer ring buffer.
    pub const fn buffered_sound_count(&self) -> usize {
        if self.sound_buffer_in >= self.sound_buffer_out {
            self.sound_buffer_in - self.sound_buffer_out
        } else {
            MAX_SOUNDBUFFER - self.sound_buffer_out + self.sound_buffer_in
        }
    }
}

/// Queue an announcer sound handle into `view_state` (`CG_AddBufferedSound`).
pub fn add_buffered_sound(view_state: &mut CgViewState, sfx: i32) {
    view_state.add_buffered_sound(sfx);
}

/// Compute the centered 3D viewport rectangle (`CG_CalcVrect`).
///
/// Intermission views always occupy 100% of the screen. Otherwise `view_size_pct` is
/// clamped to `30..=100`, dimensions are rounded down to even pixel counts (`& !1`),
/// and `(x, y)` centers the viewport inside `(screen_width, screen_height)`.
pub fn calc_vrect(config: &ViewConfig, pm_type: i32) -> ViewRect {
    let size = if pm_type == PM_INTERMISSION || pm_type == PM_SPINTERMISSION {
        MAX_VIEWSIZE
    } else {
        config.view_size_pct.clamp(MIN_VIEWSIZE, MAX_VIEWSIZE)
    };

    let screen_w = config.screen_width.max(0);
    let screen_h = config.screen_height.max(0);

    let width_i64 = (i64::from(screen_w) * i64::from(size) / 100) & !1_i64;
    let height_i64 = (i64::from(screen_h) * i64::from(size) / 100) & !1_i64;

    let width = i32::try_from(width_i64).unwrap_or(screen_w & !1);
    let height = i32::try_from(height_i64).unwrap_or(screen_h & !1);

    let x = (screen_w - width) / 2;
    let y = (screen_h - height) / 2;

    ViewRect {
        x,
        y,
        width,
        height,
    }
}

/// Compute horizontal/vertical FOV, underwater warp, and zoom sensitivity (`CG_CalcFov`).
///
/// Uses fixed 90-degree FOV during intermission, clamps user FOV and zoom FOV to
/// `1.0..=160.0`, interpolates smoothly over [`ZOOM_TIME`] ms for [`ZoomState`],
/// derives `(fov_x, fov_y)` according to [`ViewConfig::fov_scaling`] (defaulting to
/// 4:3 reference Hor+ scaling), and applies the underwater sinusoidal wave warp when
/// `view_org` lies in water, slime, or lava.
pub fn calc_fov(
    config: &ViewConfig,
    pm_type: i32,
    vrect: &ViewRect,
    world: &CgCollisionWorld<'_>,
    view_org: Vec3,
    time_ms: i32,
) -> FovResult {
    let mut base_fov = if pm_type == PM_INTERMISSION || pm_type == PM_SPINTERMISSION {
        DEFAULT_FOV
    } else {
        let mut fov_x = match config.fixed_fov {
            FixedFovMode::Fixed90 => DEFAULT_FOV,
            FixedFovMode::UserSelectable => config.fov.clamp(MIN_FOV, MAX_FOV),
        };
        let zoom_fov = config.zoom_fov.clamp(MIN_FOV, MAX_FOV);

        match config.zoom_state {
            ZoomState::Off => {}
            ZoomState::ZoomingIn { start_time_ms } => {
                let frac = (i32_to_f32(time_ms.wrapping_sub(start_time_ms))
                    / i32_to_f32(ZOOM_TIME))
                .clamp(0.0, 1.0);
                fov_x += frac * (zoom_fov - fov_x);
            }
            ZoomState::ZoomingOut { start_time_ms } => {
                let frac = (i32_to_f32(time_ms.wrapping_sub(start_time_ms))
                    / i32_to_f32(ZOOM_TIME))
                .clamp(0.0, 1.0);
                fov_x = zoom_fov + frac * (fov_x - zoom_fov);
            }
        }
        fov_x
    };

    let width = f64::from(vrect.width.max(1));
    let height = f64::from(vrect.height.max(1));
    let half_tan = (f64::from(base_fov) / 360.0 * PI64).tan();

    let (mut fov_x, mut fov_y) = match config.fov_scaling {
        FovScaling::Reference4x3 => {
            let ref_width = height * (4.0 / 3.0);
            let focal_x = ref_width / half_tan;
            let scaled_x = (width.atan2(focal_x) * 360.0 / PI64).clamp(1.0, 179.0);
            let scaled_y = (height.atan2(focal_x) * 360.0 / PI64).clamp(1.0, 179.0);
            (f64_to_f32(scaled_x), f64_to_f32(scaled_y))
        }
        FovScaling::VanillaHorizontal => {
            let focal_x = width / half_tan;
            let scaled_y = (height.atan2(focal_x) * 360.0 / PI64).clamp(1.0, 179.0);
            base_fov = base_fov.clamp(1.0, 179.0);
            (base_fov, f64_to_f32(scaled_y))
        }
    };

    let contents = cg_point_contents(world, view_org, -1);
    let water = contents.water_status();
    if water == WaterStatus::Underwater {
        let phase = (f64::from(time_ms) / 1000.0) * f64::from(WAVE_FREQUENCY) * TAU64;
        let wave = f64_to_f32(f64::from(WAVE_AMPLITUDE) * phase.sin());
        fov_x += wave;
        fov_y -= wave;
    }

    let zoom_sensitivity = match config.zoom_state {
        ZoomState::ZoomingIn { .. } => fov_y / 75.0,
        ZoomState::Off | ZoomState::ZoomingOut { .. } => 1.0,
    };

    FovResult {
        fov_x,
        fov_y,
        water,
        zoom_sensitivity,
    }
}

/// Apply first-person camera offsets: damage kick, velocity pitch/roll, walk bobbing,
/// viewheight, duck smoothing, landing deflection/return, and stair step smoothing
/// (`CG_OffsetFirstPersonView` + `CG_StepOffset`).
///
/// When `ps.stats[STAT_HEALTH] <= 0`, sets the dead camera tilt (`pitch = -15`,
/// `roll = 40`, `yaw = ps.stats[STAT_DEAD_YAW]`) and adds `ps.viewheight` without
/// bobbing or kick, matching `code/cgame/cg_view.c`.
pub fn offset_first_person_view(
    view_state: &CgViewState,
    ps: &PlayerState,
    config: &ViewConfig,
    time_ms: i32,
    view_org: &mut Vec3,
    view_angles: &mut Vec3,
) {
    if ps.pm_type == PM_INTERMISSION || ps.pm_type == PM_SPINTERMISSION {
        return;
    }

    // Dead camera orientation: fixed roll/pitch facing killer yaw.
    if ps.stats[STAT_HEALTH] <= 0 {
        view_angles[ROLL] = 40.0;
        view_angles[PITCH] = -15.0;
        view_angles[YAW] = i32_to_f32(ps.stats[STAT_DEAD_YAW]);
        view_org[2] += i32_to_f32(ps.viewheight);
        return;
    }

    // Compute initial basis for velocity-driven run_pitch / run_roll before adding kicks.
    let initial_axis = angles_to_axis(view_angles);

    // Damage kick deflection and return.
    if view_state.damage_time != 0 {
        let elapsed = time_ms.wrapping_sub(view_state.damage_time);
        if elapsed >= 0 {
            if elapsed < DAMAGE_DEFLECT_TIME {
                let ratio = i32_to_f32(elapsed) / i32_to_f32(DAMAGE_DEFLECT_TIME);
                view_angles[PITCH] += ratio * view_state.v_dmg_pitch;
                view_angles[ROLL] += ratio * view_state.v_dmg_roll;
            } else {
                let ratio = 1.0
                    - i32_to_f32(elapsed - DAMAGE_DEFLECT_TIME) / i32_to_f32(DAMAGE_RETURN_TIME);
                if ratio > 0.0 {
                    view_angles[PITCH] += ratio * view_state.v_dmg_pitch;
                    view_angles[ROLL] += ratio * view_state.v_dmg_roll;
                }
            }
        }
    }

    // Velocity-based running pitch and roll tilt.
    let forward_vel = dot_product(&ps.velocity, &initial_axis[0]);
    view_angles[PITCH] += forward_vel * config.run_pitch;

    let left_vel = dot_product(&ps.velocity, &initial_axis[1]);
    view_angles[ROLL] -= left_vel * config.run_roll;

    // Walk bob pitch and roll (minimum speed 200 so bob stays visible at low speeds).
    let speed = view_state.xyspeed.max(200.0);
    let crouch_mult = if ps.pm_flags & PMF_DUCKED != 0 {
        3.0_f32
    } else {
        1.0_f32
    };

    view_angles[PITCH] += view_state.bob_frac_sin * config.bob_pitch * speed * crouch_mult;

    let mut roll_bob = view_state.bob_frac_sin * config.bob_roll * speed * crouch_mult;
    if view_state.bob_cycle & 1 != 0 {
        roll_bob = -roll_bob;
    }
    view_angles[ROLL] += roll_bob;

    // Standing / ducking eye height.
    view_org[2] += i32_to_f32(ps.viewheight);

    // Smooth duck viewheight transitions over DUCK_TIME.
    let duck_delta = time_ms.wrapping_sub(view_state.duck_time);
    if (0..DUCK_TIME).contains(&duck_delta) {
        view_org[2] -=
            view_state.duck_change * i32_to_f32(DUCK_TIME - duck_delta) / i32_to_f32(DUCK_TIME);
    }

    // Vertical walk bob capped at 6 units.
    let bob_z = (view_state.bob_frac_sin * view_state.xyspeed * config.bob_up).min(6.0);
    view_org[2] += bob_z;

    // Landing deflection and return.
    let land_delta = time_ms.wrapping_sub(view_state.land_time);
    if (0..LAND_DEFLECT_TIME).contains(&land_delta) {
        let frac = i32_to_f32(land_delta) / i32_to_f32(LAND_DEFLECT_TIME);
        view_org[2] += view_state.land_change * frac;
    } else if (LAND_DEFLECT_TIME..(LAND_DEFLECT_TIME + LAND_RETURN_TIME)).contains(&land_delta) {
        let return_elapsed = land_delta - LAND_DEFLECT_TIME;
        let frac = 1.0 - (i32_to_f32(return_elapsed) / i32_to_f32(LAND_RETURN_TIME));
        view_org[2] += view_state.land_change * frac;
    }

    // Stair step smoothing (CG_StepOffset).
    let step_delta = time_ms.wrapping_sub(view_state.step_time);
    if (0..STEP_TIME).contains(&step_delta) {
        view_org[2] -=
            view_state.step_change * i32_to_f32(STEP_TIME - step_delta) / i32_to_f32(STEP_TIME);
    }
}

/// Orbit the camera behind the player at `third_person_range`/`third_person_angle`,
/// clipping against `world` with an 8x8x8 box (`[-4,-4,-4]..[4,4,4]`) so the camera
/// never penetrates solid walls (`CG_OffsetThirdPersonView`).
pub fn offset_third_person_view(
    ps: &PlayerState,
    config: &ViewConfig,
    world: &CgCollisionWorld<'_>,
    view_org: &mut Vec3,
    view_angles: &mut Vec3,
) -> ThirdPersonClip {
    view_org[2] += i32_to_f32(ps.viewheight);

    let mut focus_angles = *view_angles;

    if ps.stats[STAT_HEALTH] <= 0 {
        let dead_yaw = i32_to_f32(ps.stats[STAT_DEAD_YAW]);
        focus_angles[YAW] = dead_yaw;
        view_angles[YAW] = dead_yaw;
    }

    if focus_angles[PITCH] > 45.0 {
        focus_angles[PITCH] = 45.0;
    }

    let (focus_forward, _, _) = angle_vectors(&focus_angles);
    let focus_point = vector_ma(view_org, FOCUS_DISTANCE, &focus_forward);

    let mut view = *view_org;
    view[2] += 8.0;
    view_angles[PITCH] *= 0.5;

    let (forward, right, _) = angle_vectors(view_angles);
    let angle_rad = f64::from(config.third_person_angle) / 180.0 * PI64;
    let forward_scale = f64_to_f32(angle_rad.cos());
    let side_scale = f64_to_f32(angle_rad.sin());

    view = vector_ma(&view, -config.third_person_range * forward_scale, &forward);
    view = vector_ma(&view, -config.third_person_range * side_scale, &right);

    let mut clip_outcome = ThirdPersonClip::Unobstructed;
    if config.camera_collision == CameraCollisionMode::ClipToWorld {
        let first_trace = cg_trace(
            world,
            *view_org,
            THIRD_PERSON_CAM_MINS,
            THIRD_PERSON_CAM_MAXS,
            view,
            ps.client_num,
            MASK_SOLID,
        );
        if first_trace.trace.fraction < 1.0 {
            clip_outcome = ThirdPersonClip::Clipped {
                fraction: first_trace.trace.fraction,
            };
            view = first_trace.trace.endpos;
            view[2] += (1.0 - first_trace.trace.fraction) * 32.0;
            // Re-trace upward lift so low tunnel ceilings are respected.
            let second_trace = cg_trace(
                world,
                *view_org,
                THIRD_PERSON_CAM_MINS,
                THIRD_PERSON_CAM_MAXS,
                view,
                ps.client_num,
                MASK_SOLID,
            );
            view = second_trace.trace.endpos;
        }
    }

    *view_org = view;

    let to_focus = vector_subtract(&focus_point, view_org);
    let focus_dist = f64_to_f32(
        (f64::from(to_focus[0]) * f64::from(to_focus[0])
            + f64::from(to_focus[1]) * f64::from(to_focus[1]))
        .sqrt(),
    )
    .max(1.0);
    view_angles[PITCH] =
        f64_to_f32(-180.0 / PI64 * f64::from(to_focus[2]).atan2(f64::from(focus_dist)));
    view_angles[YAW] -= config.third_person_angle;

    clip_outcome
}

/// Determine the effective [`CameraMode`] for active gameplay (`CG_DrawActiveFrame`).
///
/// Spectators always render in first-person; non-spectators render in third-person when
/// `configured == CameraMode::ThirdPerson` or the player is dead (`stats[STAT_HEALTH] <= 0`).
pub const fn effective_camera_mode(configured: CameraMode, ps: &PlayerState) -> CameraMode {
    if ps.persistant[PERS_TEAM] == TEAM_SPECTATOR {
        return CameraMode::FirstPerson;
    }
    if matches!(configured, CameraMode::ThirdPerson) || ps.stats[STAT_HEALTH] <= 0 {
        CameraMode::ThirdPerson
    } else {
        CameraMode::FirstPerson
    }
}

/// Output produced by [`calc_view_values`] (`CG_CalcViewValues`).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewValues {
    /// Populated renderer scene definition (`refdef_t`).
    pub refdef: RefDef,
    /// Whether the final camera origin is submerged in liquid.
    pub water: WaterStatus,
    /// Zoom mouse sensitivity factor (`cg.zoomSensitivity`).
    pub zoom_sensitivity: f32,
    /// Third-person wall clip result when rendered in [`CameraMode::ThirdPerson`].
    pub third_person_clip: Option<ThirdPersonClip>,
}

/// Build a complete [`RefDef`] for the current frame (`CG_CalcViewValues`).
///
/// Populates viewport geometry (`x`, `y`, `width`, `height`), camera position and
/// orthonormal basis (`vieworg`, `viewaxis`), FOV (`fov_x`, `fov_y`), `time`, and
/// `rdflags` (`RDF_NOWORLDMODEL | RDF_HYPERSPACE` when in hyperspace).
pub fn calc_view_values(
    view_state: &mut CgViewState,
    ps: &PlayerState,
    config: &ViewConfig,
    world: &CgCollisionWorld<'_>,
    error_offset: Vec3,
    time_ms: i32,
    stereo_frame: StereoFrame,
) -> ViewValues {
    let vrect = calc_vrect(config, ps.pm_type);
    let mut refdef = RefDef {
        x: vrect.x,
        y: vrect.y,
        width: vrect.width,
        height: vrect.height,
        time: time_ms,
        rdflags: 0,
        ..RefDef::default()
    };

    if ps.pm_type == PM_INTERMISSION || ps.pm_type == PM_SPINTERMISSION {
        refdef.vieworg = ps.origin;
        view_state.refdef_view_angles = ps.viewangles;
        refdef.viewaxis = angles_to_axis(&view_state.refdef_view_angles);
        let fov = calc_fov(config, ps.pm_type, &vrect, world, refdef.vieworg, time_ms);
        refdef.fov_x = fov.fov_x;
        refdef.fov_y = fov.fov_y;
        view_state.zoom_sensitivity = fov.zoom_sensitivity;
        return ViewValues {
            refdef,
            water: fov.water,
            zoom_sensitivity: fov.zoom_sensitivity,
            third_person_clip: None,
        };
    }

    view_state.update_bob_from_ps(ps);

    let mut view_org = vector_add(&ps.origin, &error_offset);
    let mut view_angles = ps.viewangles;

    let third_person_clip = match config.third_person {
        CameraMode::ThirdPerson => Some(offset_third_person_view(
            ps,
            config,
            world,
            &mut view_org,
            &mut view_angles,
        )),
        CameraMode::FirstPerson => {
            offset_first_person_view(
                view_state,
                ps,
                config,
                time_ms,
                &mut view_org,
                &mut view_angles,
            );
            None
        }
    };

    let view_axis = angles_to_axis(&view_angles);

    if config.stereo_separation != 0.0 {
        let eye_shift = match stereo_frame {
            StereoFrame::Left => 0.5 * config.stereo_separation,
            StereoFrame::Right => -0.5 * config.stereo_separation,
            StereoFrame::Center => 0.0,
        };
        if eye_shift != 0.0 {
            view_org = vector_ma(&view_org, eye_shift, &view_axis[1]);
        }
    }

    refdef.vieworg = view_org;
    refdef.viewaxis = view_axis;
    view_state.refdef_view_angles = view_angles;

    if view_state.hyperspace == HyperspaceMode::Hyperspace {
        refdef.rdflags |= RDF_NOWORLDMODEL | RDF_HYPERSPACE;
    }

    let fov = calc_fov(config, ps.pm_type, &vrect, world, refdef.vieworg, time_ms);
    refdef.fov_x = fov.fov_x;
    refdef.fov_y = fov.fov_y;
    view_state.zoom_sensitivity = fov.zoom_sensitivity;

    ViewValues {
        refdef,
        water: fov.water,
        zoom_sensitivity: fov.zoom_sensitivity,
        third_person_clip,
    }
}

/// Build the first-person damage blood-blob sprite entity if a damage event is fading
/// (`CG_DamageBlendBlob`).
///
/// Returns `None` when `blood_shader` is invalid, `damage_value <= 0.0`, or `time_ms`
/// is outside `(damage_time, damage_time + DAMAGE_TIME)`.
pub fn build_damage_blend_entity(
    view_state: &CgViewState,
    refdef: &RefDef,
    time_ms: i32,
    blood_shader: QHandle,
) -> Option<RefEntity> {
    if !blood_shader.is_valid() || view_state.damage_value <= 0.0 || view_state.damage_time == 0 {
        return None;
    }
    let elapsed = time_ms.wrapping_sub(view_state.damage_time);
    if elapsed <= 0 || elapsed >= DAMAGE_TIME {
        return None;
    }

    let mut origin = vector_ma(&refdef.vieworg, 8.0, &refdef.viewaxis[0]);
    origin = vector_ma(&origin, view_state.damage_x * -8.0, &refdef.viewaxis[1]);
    origin = vector_ma(&origin, view_state.damage_y * 8.0, &refdef.viewaxis[2]);

    let alpha_frac = 1.0 - (i32_to_f32(elapsed) / i32_to_f32(DAMAGE_TIME));
    let alpha = f32_to_u8_clamped(200.0 * alpha_frac);

    Some(RefEntity {
        re_type: RefEntityType::Sprite,
        renderfx: RF_FIRST_PERSON,
        origin,
        radius: view_state.damage_value * 3.0,
        custom_shader: blood_shader,
        shader_rgba: [255, 255, 255, alpha],
        ..RefEntity::default()
    })
}

// ---------------------------------------------------------------------------
// Active frame orchestration (`CG_DrawActiveFrame` / `CG_DrawActive`)
// ---------------------------------------------------------------------------

/// Outcome of a [`draw_active_frame`] call.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ActiveFrameStatus {
    /// Scene was built and submitted via `RefExport::render_scene`.
    #[default]
    Rendered,
    /// Snapshot carried [`SNAPFLAG_NOT_ACTIVE`]; 3D scene rendering was skipped.
    NotActive,
}

/// Per-frame parameters supplied to [`draw_active_frame`].
#[derive(Clone, Copy, Debug)]
pub struct ActiveFrameContext<'a> {
    /// Current client render time in milliseconds (`cg.time`).
    pub server_time: i32,
    /// Stereo eye selector (`STEREO_CENTER`, `STEREO_LEFT`, or `STEREO_RIGHT`).
    pub stereo_view: StereoFrame,
    /// Prediction-error decay window in milliseconds (`cg_errorDecay`).
    pub error_decay_ms: f32,
    /// View geometry, FOV, bobbing, and camera configuration.
    pub config: &'a ViewConfig,
    /// World collision map and solid snapshot entities.
    pub world: &'a CgCollisionWorld<'a>,
    /// Optional `viewBloodShader` handle for first-person damage blend sprites.
    pub blood_shader: QHandle,
}

/// Complete output of one [`draw_active_frame`] execution.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveFrameOutput {
    /// Whether the 3D scene was rendered or skipped due to an inactive snapshot.
    pub status: ActiveFrameStatus,
    /// Result of player-state prediction for this frame.
    pub predicted: PredictedState,
    /// Final [`RefDef`] passed to [`RefExport::render_scene`].
    pub refdef: RefDef,
    /// Underwater status at the final view origin (for audio respatialization).
    pub water: WaterStatus,
    /// Zoom mouse sensitivity multiplier (`cg.zoomSensitivity`).
    pub zoom_sensitivity: f32,
    /// Next buffered announcer sound handle ready to play this frame, if any.
    pub buffered_sound: Option<i32>,
}

/// Run one native cgame frame: clear the scene, predict player state, transition view
/// timers, build the [`RefDef`], optionally add the damage blend blob, poll buffered
/// announcer sounds, and submit the scene to `renderer` (`CG_DrawActiveFrame`).
pub fn draw_active_frame(
    renderer: &mut impl RefExport,
    predict_state: &mut CgPredictState,
    view_state: &mut CgViewState,
    snapshot: &CgameSnapshot,
    cmds: &[UserCmd],
    ctx: &ActiveFrameContext<'_>,
    predictor: &mut impl PmovePredictor,
) -> ActiveFrameOutput {
    renderer.clear_scene();

    if snapshot.snap_flags & SNAPFLAG_NOT_ACTIVE != 0 {
        return ActiveFrameOutput {
            status: ActiveFrameStatus::NotActive,
            predicted: PredictedState::default(),
            refdef: RefDef::default(),
            water: WaterStatus::Dry,
            zoom_sensitivity: view_state.zoom_sensitivity,
            buffered_sound: None,
        };
    }

    view_state.client_frame = view_state.client_frame.wrapping_add(1);

    let predicted = predict_state.predict_player_state_with_map(
        &snapshot.ps,
        cmds,
        ctx.server_time,
        ctx.error_decay_ms,
        ctx.world.clip_map,
        predictor,
    );

    let pre_axis = angles_to_axis(&predicted.ps.viewangles);
    view_state.transition_player_state(ctx.server_time, &predicted.ps, &pre_axis);

    let mut effective_config = *ctx.config;
    effective_config.third_person = effective_camera_mode(ctx.config.third_person, &snapshot.ps);

    let mut view_values = calc_view_values(
        view_state,
        &predicted.ps,
        &effective_config,
        ctx.world,
        predicted.error_offset,
        ctx.server_time,
        ctx.stereo_view,
    );
    view_values.refdef.areamask = snapshot.areamask;

    if effective_config.third_person == CameraMode::FirstPerson
        && let Some(blend_entity) = build_damage_blend_entity(
            view_state,
            &view_values.refdef,
            ctx.server_time,
            ctx.blood_shader,
        )
    {
        renderer.add_ref_entity_to_scene(&blend_entity);
    }

    let buffered_sound = view_state.poll_buffered_sound(ctx.server_time);

    if ctx.stereo_view != StereoFrame::Right {
        view_state.frametime = ctx.server_time.saturating_sub(view_state.old_time).max(0);
        view_state.old_time = ctx.server_time;
    }

    renderer.render_scene(&view_values.refdef);

    ActiveFrameOutput {
        status: ActiveFrameStatus::Rendered,
        predicted,
        refdef: view_values.refdef,
        water: view_values.water,
        zoom_sensitivity: view_values.zoom_sensitivity,
        buffered_sound,
    }
}
