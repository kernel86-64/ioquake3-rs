//! Native cgame packet entity rendering and interpolation (`code/cgame/cg_ents.c`).
//!
//! This module ports Quake III Arena's per-frame snapshot entity pipeline into safe Rust:
//! - Entity type (`ET_*`), entity flag (`EF_*`), and trajectory (`TR_*`) constants matching
//!   `code/game/bg_public.h` and `code/qcommon/q_shared.h`.
//! - [`CEntity`] client-side entity state mirroring `centity_t`.
//! - Parametric trajectory evaluation ([`evaluate_entity_trajectory`],
//!   [`evaluate_entity_trajectory_delta`]), snapshot-to-snapshot interpolation
//!   ([`interpolate_entity_position`], [`calc_entity_lerp_positions`]), and moving/rotating
//!   brush-model rider adjustment ([`adjust_position_for_mover`]).
//! - Media abstraction ([`CgameMediaLookup`] and [`DefaultMediaLookup`]) decoupled from
//!   global `cgs` tables.
//! - Per-type entity renderers ([`add_general`], [`add_item`], [`add_missile`], [`add_mover`],
//!   [`add_beam`], [`add_portal`], [`add_grapple`], [`add_team_base`], [`add_centity`], and
//!   [`add_packet_entities`]) plus skeletal tag attachment ([`position_entity_on_tag`],
//!   [`position_rotated_entity_on_tag`]).

use std::f64::consts::TAU as TAU64;

use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES, Trajectory};
use ioq3_qcommon::q_math::{
    AXIS_DEFAULT, angle_vectors, angles_to_axis, byte_to_dir, cross_product, dot_product,
    lerp_angle, matrix_multiply, perpendicular_vector, rotate_around_direction, vector_add,
    vector_length, vector_ma, vector_normalize2, vector_scale, vector_subtract,
};
use ioq3_renderer::types::{
    Orientation, QHandle, RF_MINLIGHT, RF_NOSHADOW, RefEntity, RefEntityType, RefExport,
};

// ---------------------------------------------------------------------------
// Entity type constants (`entityType_t` in `code/game/bg_public.h`)
// ---------------------------------------------------------------------------

/// General static or frame-animated world model (`ET_GENERAL`).
pub const ET_GENERAL: i32 = 0;
/// Connected player or corpse entity (`ET_PLAYER`).
pub const ET_PLAYER: i32 = 1;
/// Bobbing, rotating pickup item entity (`ET_ITEM`).
pub const ET_ITEM: i32 = 2;
/// In-flight projectile entity (`ET_MISSILE`).
pub const ET_MISSILE: i32 = 3;
/// Moving or rotating brush model such as a door, lift, or pendulum (`ET_MOVER`).
pub const ET_MOVER: i32 = 4;
/// Continuous straight beam connecting `pos.tr_base` and `origin2` (`ET_BEAM`).
pub const ET_BEAM: i32 = 5;
/// Portal or mirror camera surface (`ET_PORTAL`).
pub const ET_PORTAL: i32 = 6;
/// Environmental sound speaker entity (`ET_SPEAKER`).
pub const ET_SPEAKER: i32 = 7;
/// Jump-pad push trigger volume (`ET_PUSH_TRIGGER`).
pub const ET_PUSH_TRIGGER: i32 = 8;
/// Teleporter trigger volume (`ET_TELEPORT_TRIGGER`).
pub const ET_TELEPORT_TRIGGER: i32 = 9;
/// Invisible non-rendered entity (`ET_INVISIBLE`).
pub const ET_INVISIBLE: i32 = 10;
/// Grappling hook anchored to world geometry (`ET_GRAPPLE`).
pub const ET_GRAPPLE: i32 = 11;
/// CTF flag base or team structure (`ET_TEAM`).
pub const ET_TEAM: i32 = 12;
/// Base threshold for freestanding event-only entities (`ET_EVENTS`).
pub const ET_EVENTS: i32 = 13;

// ---------------------------------------------------------------------------
// Entity flag constants (`EF_*` in `code/game/bg_public.h`)
// ---------------------------------------------------------------------------

/// Entity is a dead player; suppresses foe markers (`EF_DEAD`).
pub const EF_DEAD: i32 = 0x0000_0001;
/// Plays proximity-mine ticking sound on attached players (`EF_TICKING`).
pub const EF_TICKING: i32 = 0x0000_0002;
/// Toggled whenever an entity's origin changes abruptly (`EF_TELEPORT_BIT`).
pub const EF_TELEPORT_BIT: i32 = 0x0000_0004;
/// Displays an Excellent medal sprite above a player (`EF_AWARD_EXCELLENT`).
pub const EF_AWARD_EXCELLENT: i32 = 0x0000_0008;
/// Player-level event bit (`EF_PLAYER_EVENT`, shares bit with [`EF_BOUNCE`]).
pub const EF_PLAYER_EVENT: i32 = 0x0000_0010;
/// Missile bounces at full elasticity (`EF_BOUNCE`).
pub const EF_BOUNCE: i32 = 0x0000_0010;
/// Missile bounces at half elasticity (`EF_BOUNCE_HALF`).
pub const EF_BOUNCE_HALF: i32 = 0x0000_0020;
/// Displays a Gauntlet medal sprite above a player (`EF_AWARD_GAUNTLET`).
pub const EF_AWARD_GAUNTLET: i32 = 0x0000_0040;
/// Entity carries no visible model and must not be drawn (`EF_NODRAW`).
pub const EF_NODRAW: i32 = 0x0000_0080;
/// Player is actively firing, e.g., continuous lightning gun beam (`EF_FIRING`).
pub const EF_FIRING: i32 = 0x0000_0100;
/// Entity carries an active kamikaze aura (`EF_KAMIKAZE`).
pub const EF_KAMIKAZE: i32 = 0x0000_0200;
/// Mover halts instead of pushing blocking entities (`EF_MOVER_STOP`).
pub const EF_MOVER_STOP: i32 = 0x0000_0400;
/// Displays a Capture medal sprite above a player (`EF_AWARD_CAP`).
pub const EF_AWARD_CAP: i32 = 0x0000_0800;
/// Displays a chat balloon sprite above a player (`EF_TALK`).
pub const EF_TALK: i32 = 0x0000_1000;
/// Displays a connection-interrupted icon above a player (`EF_CONNECTION`).
pub const EF_CONNECTION: i32 = 0x0000_2000;
/// Player has already cast a vote (`EF_VOTED`).
pub const EF_VOTED: i32 = 0x0000_4000;
/// Displays an Impressive medal sprite above a player (`EF_AWARD_IMPRESSIVE`).
pub const EF_AWARD_IMPRESSIVE: i32 = 0x0000_8000;
/// Displays a Defend medal sprite above a player (`EF_AWARD_DEFEND`).
pub const EF_AWARD_DEFEND: i32 = 0x0001_0000;
/// Displays an Assist medal sprite above a player (`EF_AWARD_ASSIST`).
pub const EF_AWARD_ASSIST: i32 = 0x0002_0000;
/// Displays a Denied reward indicator (`EF_AWARD_DENIED`).
pub const EF_AWARD_DENIED: i32 = 0x0004_0000;
/// Player has already cast a team vote (`EF_TEAMVOTED`).
pub const EF_TEAMVOTED: i32 = 0x0008_0000;

// ---------------------------------------------------------------------------
// Trajectory type constants (`trType_t` in `code/qcommon/q_shared.h`)
// ---------------------------------------------------------------------------

/// Fixed at `tr_base` with zero velocity (`TR_STATIONARY`).
pub const TR_STATIONARY: i32 = 0;
/// Non-parametric snapshot-to-snapshot interpolation (`TR_INTERPOLATE`).
pub const TR_INTERPOLATE: i32 = 1;
/// Constant-velocity linear motion (`TR_LINEAR`).
pub const TR_LINEAR: i32 = 2;
/// Constant-velocity linear motion clamped to `[tr_time, tr_time + tr_duration]` (`TR_LINEAR_STOP`).
pub const TR_LINEAR_STOP: i32 = 3;
/// Sinusoidal oscillation around `tr_base` over period `tr_duration` (`TR_SINE`).
pub const TR_SINE: i32 = 4;
/// Ballistic motion under downward [`DEFAULT_GRAVITY`] (`TR_GRAVITY`).
pub const TR_GRAVITY: i32 = 5;

// ---------------------------------------------------------------------------
// Physics, item, weapon, and entity-slot constants
// ---------------------------------------------------------------------------

/// Default downward gravitational acceleration in world units per second squared (`DEFAULT_GRAVITY`).
pub const DEFAULT_GRAVITY: f32 = 800.0;

/// Duration in milliseconds over which a newly respawned item scales from 0 to full size
/// (`ITEM_SCALEUP_TIME`).
pub const ITEM_SCALEUP_TIME: i32 = 1000;

/// Sentinel `EntityState::solid` value indicating an inline BSP brush submodel (`SOLID_BMODEL`).
pub const SOLID_BMODEL: i32 = 0x00ff_ffff;

/// Maximum number of player client entity slots (`MAX_CLIENTS`).
pub const MAX_CLIENTS: i32 = 64;

/// Exclusive upper bound for normal entity indices (`ENTITYNUM_MAX_NORMAL`).
pub const ENTITYNUM_MAX_NORMAL: i32 = MAX_GENTITIES - 2;

/// Powerup bit index for Quad Damage (`PW_QUAD`).
pub const PW_QUAD: i32 = 1;
/// Powerup bit index for Battle Suit (`PW_BATTLESUIT`).
pub const PW_BATTLESUIT: i32 = 2;
/// Powerup bit index for Invisibility (`PW_INVIS`).
pub const PW_INVIS: i32 = 4;
/// Powerup bit index for Regeneration (`PW_REGEN`).
pub const PW_REGEN: i32 = 5;

/// Weapon ID for the grenade launcher (`WP_GRENADE_LAUNCHER`).
pub const WP_GRENADE_LAUNCHER: i32 = 4;
/// Weapon ID for the rocket launcher (`WP_ROCKET_LAUNCHER`).
pub const WP_ROCKET_LAUNCHER: i32 = 5;
/// Weapon ID for the plasma gun (`WP_PLASMAGUN`).
pub const WP_PLASMAGUN: i32 = 8;
/// Weapon ID for the BFG10K (`WP_BFG`).
pub const WP_BFG: i32 = 9;
/// Weapon ID for the grappling hook (`WP_GRAPPLING_HOOK`).
pub const WP_GRAPPLING_HOOK: i32 = 10;

/// Minimum distance in world units before drawing the grappling hook cable (`CG_GrappleTrail`).
const GRAPPLE_CABLE_MIN_DISTANCE: f32 = 64.0;

/// Vertical eye-height offset added to the grapple owner's origin (`CG_GrappleTrail`).
const GRAPPLE_OWNER_EYE_OFFSET_Z: f32 = 26.0;

/// Downward offset along the owner's `up` axis for the grapple cable start (`CG_GrappleTrail`).
const GRAPPLE_OWNER_UP_OFFSET: f32 = -6.0;

/// Sprite radius for plasma gun projectiles (`CG_Missile`).
const PLASMA_BALL_RADIUS: f32 = 16.0;

/// Sprite radius for 2D simple items (`CG_Item`).
const SIMPLE_ITEM_RADIUS: f32 = 14.0;

/// Scale multiplier applied to 3D weapon pickups (`CG_Item`).
const WEAPON_ITEM_SCALE: f32 = 1.5;

/// Extra vertical lift applied to 3D weapon pickups (`CG_Item`).
const WEAPON_ITEM_Z_BOOST: f32 = 8.0;

/// Extra vertical lift applied to spinning powerup ring models (`CG_Item`).
const POWERUP_RING_Z_OFFSET: f32 = 12.0;

// ---------------------------------------------------------------------------
// Focused numeric conversion helpers (explicit C-parity narrowing/precision)
// ---------------------------------------------------------------------------

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts millisecond integers directly to float for trajectory and animation math"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C evaluates integer millisecond differences in float for trajectory stepping"
)]
const fn i64_to_f32(value: i64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts millisecond deltas to double for sinusoidal phase evaluation"
)]
const fn i64_to_f64(value: i64) -> f64 {
    value as f64
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C evaluates libm trig in double then narrows back to float"
)]
const fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C CG_Portal truncates double roll angle (clientNum / 256.0 * 360.0) to int skinNum"
)]
const fn f64_to_i32(value: f64) -> i32 {
    value as i32
}

// ---------------------------------------------------------------------------
// Core entity and descriptor types
// ---------------------------------------------------------------------------

/// Client-side entity state mirroring Quake III Arena's `centity_t` (`code/cgame/cg_local.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CEntity {
    /// Entity state from the current snapshot (`currentState`).
    pub current_state: EntityState,
    /// Entity state from the next snapshot when interpolating (`nextState`).
    pub next_state: EntityState,
    /// Whether `next_state` is valid for snapshot-to-snapshot interpolation.
    pub interpolate: bool,
    /// Whether this entity is active in the current snapshot (`currentValid`).
    pub current_valid: bool,
    /// Timestamp (ms) of the most recent weapon muzzle flash (`muzzleFlashTime`).
    pub muzzle_flash_time: i32,
    /// Previously processed event identifier (`previousEvent`).
    pub previous_event: i32,
    /// Interpolated world-space origin computed for the current frame (`lerpOrigin`).
    pub lerp_origin: [f32; 3],
    /// Interpolated world-space Euler angles `[pitch, yaw, roll]` in degrees (`lerpAngles`).
    pub lerp_angles: [f32; 3],
    /// Auxiliary timestamp (ms), e.g., item respawn time or speaker next trigger (`miscTime`).
    pub misc_time: i32,
    /// Server timestamp (ms) of the most recent snapshot containing this entity (`snapShotTime`).
    pub snap_shot_time: i32,
    /// Timestamp (ms) of the most recent missile/grapple trail step (`trailTime`).
    pub trail_time: i32,
}

impl CEntity {
    /// Construct a valid `CEntity` initialized from a snapshot `EntityState`.
    #[must_use]
    pub fn from_state(current_state: EntityState) -> Self {
        Self {
            current_state,
            current_valid: true,
            ..Self::default()
        }
    }
}

/// Pickup item category controlling rotation speed, lighting, and scaling (`itemType_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ItemCategory {
    /// Standard rotating pickup item (`IT_AMMO`, `IT_HOLDABLE`, or unspecified).
    #[default]
    Generic,
    /// Weapon pickup (`IT_WEAPON`): `RF_MINLIGHT`, 1.5x scale, midpoint offset, optional barrel.
    Weapon,
    /// Armor pickup (`IT_ARMOR`): `RF_MINLIGHT`.
    Armor,
    /// Health pickup (`IT_HEALTH`): fast auto-rotation and optional inner/outer sphere model.
    Health,
    /// Powerup pickup (`IT_POWERUP`): standard rotation plus counter-rotating companion ring.
    Powerup,
    /// Team objective item (`IT_TEAM`): always rendered as a 3D model even in simple-item mode.
    Team,
}

/// Controls whether pickup items render as 3D models or 2D sprites (`cg_simpleItems`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ItemRenderMode {
    /// Render bobbing, rotating 3D models (standard Quake III Arena presentation).
    #[default]
    Models,
    /// Render flat 2D icon sprites (`cg_simpleItems 1`) for non-team items.
    SimpleSprites,
}

/// Dynamic light parameters attached to an in-flight projectile (`weaponInfo_t::missileDlight`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissileDlight {
    /// Light radius/intensity passed to [`RefExport::add_light_to_scene`].
    pub intensity: f32,
    /// Normalized RGB light color components in `0.0..=1.0`.
    pub rgb: [f32; 3],
}

/// Trail particle specification for a projectile weapon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissileTrailSpec {
    /// Shader handle used by trail smoke/plasma particles.
    pub shader: QHandle,
    /// Particle radius in world units (`weaponInfo_t::trailRadius`).
    pub radius: f32,
}

/// Trail emission record produced while rendering a moving `ET_MISSILE`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissileTrailEmit {
    /// Entity number of the missile.
    pub entity_num: i32,
    /// Weapon ID (`WP_*`) of the missile.
    pub weapon: i32,
    /// World-space origin evaluated at the missile's previous `trail_time`.
    pub start_origin: [f32; 3],
    /// World-space origin of the missile at the current frame time.
    pub end_origin: [f32; 3],
    /// Shader handle for trail particle rendering.
    pub shader: QHandle,
    /// Particle radius in world units.
    pub radius: f32,
    /// Frame timestamp in milliseconds at which the trail segment was emitted.
    pub time_ms: i32,
}

/// Override descriptor for an `ET_PORTAL` camera view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalCamera {
    /// World-space destination camera origin (`RefEntity::oldorigin`).
    pub target_origin: [f32; 3],
    /// Forward look direction of the destination camera (`RefEntity::axis[0]`).
    pub forward_dir: [f32; 3],
    /// Portal camera sway/flag field (`RefEntity::oldframe`).
    pub sway_flags: i32,
    /// Portal camera rotation speed in degrees per second (`RefEntity::frame`).
    pub rotation_speed: i32,
    /// Portal camera roll offset in degrees (`RefEntity::skin_num`).
    pub roll_degrees: i32,
}

/// Interpolated pose of the player entity firing a grappling hook (`CG_GrappleTrail`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GrappleOwnerPose {
    /// Interpolated world-space origin of the owning player.
    pub origin: [f32; 3],
    /// Interpolated Euler angles `[pitch, yaw, roll]` of the owning player.
    pub angles: [f32; 3],
}

/// Result of attaching a child [`RefEntity`] to a parent model tag.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TagAttachResult {
    /// The tag existed on `parent_model` and `entity` was positioned using its interpolated frame.
    Attached,
    /// `RefExport::lerp_tag` returned `None`; `entity` fell back to the identity tag on `parent`.
    TagMissing,
}

/// Submission counts and optional trail emission returned by [`add_missile`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MissileSubmitResult {
    /// Number of [`RefEntity`] records submitted to the renderer.
    pub ref_entities_added: usize,
    /// Number of dynamic lights submitted to the renderer.
    pub lights_added: usize,
    /// Trail segment emitted for local-entity smoke/puffs, if applicable.
    pub trail: Option<MissileTrailEmit>,
}

/// Submission counts returned by [`add_mover`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct MoverSubmitResult {
    /// Number of [`RefEntity`] records submitted (primary plus optional `modelindex2`).
    pub ref_entities_added: usize,
    /// Number of constant dynamic lights submitted (`0` or `1`).
    pub lights_added: usize,
}

/// Disposition of a single entity processed by [`add_centity`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum EntityDisposition {
    /// At least one render entity or dynamic light was submitted to the scene.
    Submitted,
    /// Skipped because [`EF_NODRAW`] was set on `current_state.e_flags`.
    SkippedNoDraw,
    /// Skipped because `current_state.e_type >= ET_EVENTS` (freestanding event entity).
    SkippedEvent,
    /// Skipped because the entity type has no visual representation or lacked a valid model.
    #[default]
    SkippedNonVisual,
    /// Environmental speaker entity triggered its automatic sound cooldown.
    SpeakerTriggered,
}

/// Per-entity submission summary returned by [`add_centity`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntitySubmitOutcome {
    /// How the entity was handled.
    pub disposition: EntityDisposition,
    /// Number of [`RefEntity`] objects submitted to the scene.
    pub ref_entities_added: usize,
    /// Number of dynamic lights submitted to the scene.
    pub lights_added: usize,
    /// Optional trail emission produced for an `ET_MISSILE` entity.
    pub missile_trail: Option<MissileTrailEmit>,
}

/// Aggregate counters and trail emissions returned by [`add_packet_entities`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PacketEntityStats {
    /// Total number of [`CEntity`] entries visited in the input slice.
    pub entities_processed: usize,
    /// Total [`RefEntity`] submissions sent to [`RefExport::add_ref_entity_to_scene`].
    pub ref_entities_added: usize,
    /// Total dynamic lights sent to [`RefExport::add_light_to_scene`].
    pub lights_added: usize,
    /// Entities skipped because [`EF_NODRAW`] was set.
    pub skipped_nodraw: usize,
    /// Freestanding event entities skipped (`e_type >= ET_EVENTS`).
    pub skipped_events: usize,
    /// Non-visual entities skipped (`ET_INVISIBLE`, triggers, zero model, unknown types).
    pub skipped_non_visual: usize,
    /// Speaker entities that fired an automatic sound trigger this frame.
    pub speakers_triggered: usize,
    /// Missile trail segments emitted this frame for consumption by local entities.
    pub missile_trails: Vec<MissileTrailEmit>,
}

// ---------------------------------------------------------------------------
// Media lookup abstraction (`cgs.gameModels`, `cg_items`, `cg_weapons`, etc.)
// ---------------------------------------------------------------------------

/// Resolves Quake III Arena entity model indices, shaders, and weapon/item metadata
/// into renderer [`QHandle`]s without global `cgs` state.
pub trait CgameMediaLookup {
    /// Resolve a general game model index (`cgs.gameModels[model_index]`).
    fn game_model(&self, model_index: i32) -> QHandle;

    /// Resolve an inline BSP brush submodel index (`cgs.inlineDrawModel[model_index]`, `*N`).
    fn inline_model(&self, model_index: i32) -> QHandle;

    /// Resolve the primary 3D model for an `ET_ITEM` (`cg_items[item_index].models[0]`).
    fn item_model(&self, item_index: i32) -> QHandle;

    /// Resolve an optional companion model for health/powerup items (`cg_items[item_index].models[1]`).
    fn item_secondary_model(&self, _item_index: i32) -> QHandle {
        QHandle::INVALID
    }

    /// Return the [`ItemCategory`] governing rotation speed, lighting, and scaling of `item_index`.
    fn item_category(&self, _item_index: i32) -> ItemCategory {
        ItemCategory::Generic
    }

    /// Return whether items render as 3D models or 2D simple-item icons (`cg_simpleItems`).
    fn item_render_mode(&self) -> ItemRenderMode {
        ItemRenderMode::Models
    }

    /// Resolve the 2D HUD/simple-item icon shader for `item_index` (`cg_items[item_index].icon`).
    fn item_icon(&self, _item_index: i32) -> QHandle {
        QHandle::INVALID
    }

    /// Return the weapon rotation midpoint offset (`weaponInfo_t::weaponMidpoint`) for a weapon item.
    fn item_weapon_midpoint(&self, _item_index: i32) -> [f32; 3] {
        [0.0; 3]
    }

    /// Resolve an optional weapon barrel model attached to `"tag_barrel"` for a weapon item.
    fn item_weapon_barrel_model(&self, _item_index: i32) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve the projectile 3D model for `weapon` (`cg_weapons[weapon].missileModel`).
    fn missile_model(&self, weapon: i32) -> QHandle;

    /// Resolve the dynamic light emitted by an in-flight projectile for `weapon`.
    fn missile_dlight(&self, weapon: i32) -> Option<MissileDlight>;

    /// Resolve optional extra `renderfx` flags for a projectile of `weapon`.
    fn missile_renderfx(&self, _weapon: i32) -> i32 {
        0
    }

    /// Resolve optional trail particle parameters for a projectile of `weapon`.
    fn missile_trail(&self, _weapon: i32) -> Option<MissileTrailSpec> {
        None
    }

    /// Resolve the sprite shader used by [`WP_PLASMAGUN`] projectiles (`cgs.media.plasmaBallShader`).
    fn plasma_ball_shader(&self) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve the shader used for `ET_BEAM` and grappling-hook lightning cables.
    fn beam_shader(&self) -> QHandle;

    /// Optionally supply explicit camera parameters for an `ET_PORTAL` entity.
    ///
    /// Returning `None` uses the standard `EntityState` portal fields (`origin2`, `event_parm`,
    /// `powerups`, `frame`, `client_num`) matching `CG_Portal`.
    fn portal_camera(&self, _entity_num: i32) -> Option<PortalCamera> {
        None
    }

    /// Resolve a CTF flag base model for an `ET_TEAM` entity (`modelindex` = team ID).
    fn team_base_model(&self, _team: i32) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve a base player model for an `ET_PLAYER` entity.
    fn player_model(&self, _client_num: i32) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve the Quad Damage shell overlay shader (`cgs.media.quadShader`).
    fn quad_shader(&self) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve the Invisibility replacement shader (`cgs.media.invisShader`).
    fn invis_shader(&self) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve the Battle Suit shell overlay shader (`cgs.media.battleSuitShader`).
    fn battlesuit_shader(&self) -> QHandle {
        QHandle::INVALID
    }

    /// Resolve the Regeneration shell overlay shader (`cgs.media.regenShader`).
    fn regen_shader(&self) -> QHandle {
        QHandle::INVALID
    }
}

/// Deterministic [`CgameMediaLookup`] implementation suited for tests and headless simulation.
///
/// Assigns distinct positive [`QHandle`] ranges to each resource kind (game models `1000+`,
/// inline brush models `2000+`, items `3000+`, missiles `4000+`, shaders `5000+`) and
/// provides authentic Quake III Arena rocket/plasma/BFG/grapple dynamic lights and trails.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct DefaultMediaLookup;

impl CgameMediaLookup for DefaultMediaLookup {
    fn game_model(&self, model_index: i32) -> QHandle {
        if model_index > 0 {
            QHandle::new(1000_i32.saturating_add(model_index))
        } else {
            QHandle::INVALID
        }
    }

    fn inline_model(&self, model_index: i32) -> QHandle {
        if model_index > 0 {
            QHandle::new(2000_i32.saturating_add(model_index))
        } else {
            QHandle::INVALID
        }
    }

    fn item_model(&self, item_index: i32) -> QHandle {
        if item_index > 0 {
            QHandle::new(3000_i32.saturating_add(item_index))
        } else {
            QHandle::INVALID
        }
    }

    fn item_icon(&self, item_index: i32) -> QHandle {
        if item_index > 0 {
            QHandle::new(3500_i32.saturating_add(item_index))
        } else {
            QHandle::INVALID
        }
    }

    fn missile_model(&self, weapon: i32) -> QHandle {
        if weapon > 0 {
            QHandle::new(4000_i32.saturating_add(weapon))
        } else {
            QHandle::INVALID
        }
    }

    fn missile_dlight(&self, weapon: i32) -> Option<MissileDlight> {
        match weapon {
            WP_ROCKET_LAUNCHER | WP_GRAPPLING_HOOK => Some(MissileDlight {
                intensity: 200.0,
                rgb: [1.0, 0.75, 0.0],
            }),
            WP_PLASMAGUN => Some(MissileDlight {
                intensity: 150.0,
                rgb: [0.6, 0.6, 1.0],
            }),
            WP_BFG => Some(MissileDlight {
                intensity: 200.0,
                rgb: [0.2, 1.0, 0.2],
            }),
            _ => None,
        }
    }

    fn missile_trail(&self, weapon: i32) -> Option<MissileTrailSpec> {
        match weapon {
            WP_ROCKET_LAUNCHER => Some(MissileTrailSpec {
                shader: QHandle::new(5105),
                radius: 64.0,
            }),
            WP_GRENADE_LAUNCHER => Some(MissileTrailSpec {
                shader: QHandle::new(5104),
                radius: 32.0,
            }),
            WP_PLASMAGUN => Some(MissileTrailSpec {
                shader: QHandle::new(5108),
                radius: 16.0,
            }),
            WP_BFG => Some(MissileTrailSpec {
                shader: QHandle::new(5109),
                radius: 32.0,
            }),
            _ => None,
        }
    }

    fn plasma_ball_shader(&self) -> QHandle {
        QHandle::new(5001)
    }

    fn beam_shader(&self) -> QHandle {
        QHandle::new(5002)
    }

    fn team_base_model(&self, team: i32) -> QHandle {
        if team >= 0 {
            QHandle::new(6000_i32.saturating_add(team))
        } else {
            QHandle::INVALID
        }
    }

    fn player_model(&self, client_num: i32) -> QHandle {
        if (0..MAX_CLIENTS).contains(&client_num) {
            QHandle::new(7000_i32.saturating_add(client_num))
        } else {
            QHandle::INVALID
        }
    }
}

// ---------------------------------------------------------------------------
// Trajectory evaluation & snapshot interpolation
// ---------------------------------------------------------------------------

/// Evaluate an entity [`Trajectory`] at `at_time_ms` (`BG_EvaluateTrajectory`).
///
/// Supports all six Quake III Arena motion laws ([`TR_STATIONARY`], [`TR_INTERPOLATE`],
/// [`TR_LINEAR`], [`TR_LINEAR_STOP`], [`TR_SINE`], and [`TR_GRAVITY`]). Unknown trajectory
/// codes or zero-duration sine trajectories fall back safely to `tr.tr_base`.
#[must_use]
pub fn evaluate_entity_trajectory(tr: &Trajectory, at_time_ms: i32) -> [f32; 3] {
    match tr.tr_type {
        TR_LINEAR => {
            let delta_time = i64_to_f32(i64::from(at_time_ms) - i64::from(tr.tr_time)) * 0.001;
            vector_ma(&tr.tr_base, delta_time, &tr.tr_delta)
        }
        TR_SINE => {
            if tr.tr_duration == 0 {
                return tr.tr_base;
            }
            let delta_ms = i64_to_f64(i64::from(at_time_ms) - i64::from(tr.tr_time));
            let delta_time = delta_ms / f64::from(tr.tr_duration);
            let phase = f64_to_f32((delta_time * TAU64).sin());
            vector_ma(&tr.tr_base, phase, &tr.tr_delta)
        }
        TR_LINEAR_STOP => {
            let stop_time = i64::from(tr.tr_time) + i64::from(tr.tr_duration);
            let clamped = i64::from(at_time_ms).min(stop_time);
            let delta_ms = (clamped - i64::from(tr.tr_time)).max(0);
            let delta_time = i64_to_f32(delta_ms) * 0.001;
            vector_ma(&tr.tr_base, delta_time, &tr.tr_delta)
        }
        TR_GRAVITY => {
            let delta_time = i64_to_f32(i64::from(at_time_ms) - i64::from(tr.tr_time)) * 0.001;
            let mut result = vector_ma(&tr.tr_base, delta_time, &tr.tr_delta);
            result[2] -= 0.5 * DEFAULT_GRAVITY * delta_time * delta_time;
            result
        }
        // `TR_STATIONARY`, `TR_INTERPOLATE`, and unknown trajectory codes stay at `tr_base`.
        _ => tr.tr_base,
    }
}

/// Evaluate the instantaneous velocity of an entity [`Trajectory`] at `at_time_ms`
/// (`BG_EvaluateTrajectoryDelta`).
#[must_use]
pub fn evaluate_entity_trajectory_delta(tr: &Trajectory, at_time_ms: i32) -> [f32; 3] {
    match tr.tr_type {
        TR_LINEAR => tr.tr_delta,
        TR_SINE => {
            if tr.tr_duration == 0 {
                return [0.0; 3];
            }
            let delta_ms = i64_to_f64(i64::from(at_time_ms) - i64::from(tr.tr_time));
            let delta_time = delta_ms / f64::from(tr.tr_duration);
            let phase = f64_to_f32((delta_time * TAU64).cos() * 0.5);
            vector_scale(&tr.tr_delta, phase)
        }
        TR_LINEAR_STOP => {
            let stop_time = i64::from(tr.tr_time) + i64::from(tr.tr_duration);
            if i64::from(at_time_ms) > stop_time {
                [0.0; 3]
            } else {
                tr.tr_delta
            }
        }
        TR_GRAVITY => {
            let delta_time = i64_to_f32(i64::from(at_time_ms) - i64::from(tr.tr_time)) * 0.001;
            let mut velocity = tr.tr_delta;
            velocity[2] -= DEFAULT_GRAVITY * delta_time;
            velocity
        }
        _ => [0.0; 3],
    }
}

/// Compute snapshot interpolation fraction `(now_ms - snap_time) / (next_snap_time - snap_time)`
/// (`CG_AddPacketEntities`). Returns `0.0` when `next_snap_time == snap_time`.
#[must_use]
pub fn compute_frame_interpolation(now_ms: i32, snap_time: i32, next_snap_time: i32) -> f32 {
    let delta = i64::from(next_snap_time) - i64::from(snap_time);
    if delta == 0 {
        return 0.0;
    }
    i64_to_f32(i64::from(now_ms) - i64::from(snap_time)) / i64_to_f32(delta)
}

/// Linearly interpolate an entity's origin and shortest-arc angles between `current_state`
/// at `snap_time` and `next_state` at `next_snap_time` (`CG_InterpolateEntityPosition`).
pub fn interpolate_entity_position(
    cent: &mut CEntity,
    snap_time: i32,
    next_snap_time: i32,
    frame_interp: f32,
) {
    let current_pos = evaluate_entity_trajectory(&cent.current_state.pos, snap_time);
    let next_pos = evaluate_entity_trajectory(&cent.next_state.pos, next_snap_time);

    cent.lerp_origin = [
        current_pos[0] + frame_interp * (next_pos[0] - current_pos[0]),
        current_pos[1] + frame_interp * (next_pos[1] - current_pos[1]),
        current_pos[2] + frame_interp * (next_pos[2] - current_pos[2]),
    ];

    let current_angles = evaluate_entity_trajectory(&cent.current_state.apos, snap_time);
    let next_angles = evaluate_entity_trajectory(&cent.next_state.apos, next_snap_time);

    cent.lerp_angles = [
        lerp_angle(current_angles[0], next_angles[0], frame_interp),
        lerp_angle(current_angles[1], next_angles[1], frame_interp),
        lerp_angle(current_angles[2], next_angles[2], frame_interp),
    ];
}

/// Indicates whether [`calc_entity_lerp_positions`] interpolated between two snapshots or
/// evaluated the current trajectory directly.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum LerpEvaluationKind {
    Interpolated,
    EvaluatedTrajectory,
}

fn calc_entity_lerp_positions_kind(
    cent: &mut CEntity,
    now_ms: i32,
    snap_time: i32,
    next_snap_time: i32,
    frame_interp: f32,
) -> LerpEvaluationKind {
    let pos_type = cent.current_state.pos.tr_type;
    let is_client = (0..MAX_CLIENTS).contains(&cent.current_state.number);

    if cent.interpolate && (pos_type == TR_INTERPOLATE || (pos_type == TR_LINEAR_STOP && is_client))
    {
        interpolate_entity_position(cent, snap_time, next_snap_time, frame_interp);
        return LerpEvaluationKind::Interpolated;
    }

    cent.lerp_origin = evaluate_entity_trajectory(&cent.current_state.pos, now_ms);
    cent.lerp_angles = evaluate_entity_trajectory(&cent.current_state.apos, now_ms);
    LerpEvaluationKind::EvaluatedTrajectory
}

/// Compute `cent.lerp_origin` and `cent.lerp_angles` for the current frame
/// (`CG_CalcEntityLerpPositions`).
///
/// Interpolates between `current_state` and `next_state` when `cent.interpolate` is set and
/// `pos.tr_type` is [`TR_INTERPOLATE`] (or [`TR_LINEAR_STOP`] for client entities
/// `0..MAX_CLIENTS`). Otherwise evaluates `pos` and `apos` trajectories directly at `now_ms`.
pub fn calc_entity_lerp_positions(
    cent: &mut CEntity,
    now_ms: i32,
    snap_time: i32,
    next_snap_time: i32,
    frame_interp: f32,
) {
    let _ = calc_entity_lerp_positions_kind(cent, now_ms, snap_time, next_snap_time, frame_interp);
}

// ---------------------------------------------------------------------------
// Rotation matrix helpers & mover rider adjustment (`CG_AdjustPositionForMover`)
// ---------------------------------------------------------------------------

/// Build a 3x3 rotation matrix from Euler `angles` (`[pitch, yaw, roll]`) in degrees
/// (`CG_CreateRotationMatrix`).
#[must_use]
pub fn create_rotation_matrix(angles: [f32; 3]) -> [[f32; 3]; 3] {
    let (forward, right, up) = angle_vectors(&angles);
    [forward, [-right[0], -right[1], -right[2]], up]
}

/// Return the transpose of a 3x3 matrix (`CG_TransposeMatrix`).
#[must_use]
pub fn transpose_matrix(matrix: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    [
        [matrix[0][0], matrix[1][0], matrix[2][0]],
        [matrix[0][1], matrix[1][1], matrix[2][1]],
        [matrix[0][2], matrix[1][2], matrix[2][2]],
    ]
}

/// Transform a 3D point by multiplying with a 3x3 matrix (`CG_RotatePoint`).
#[must_use]
pub fn rotate_point(point: [f32; 3], matrix: &[[f32; 3]; 3]) -> [f32; 3] {
    [
        dot_product(&matrix[0], &point),
        dot_product(&matrix[1], &point),
        dot_product(&matrix[2], &point),
    ]
}

/// Adjust a standing rider's position and compute the angular delta caused by a moving or
/// rotating `ET_MOVER` between `from_time` and `to_time` (`CG_AdjustPositionForMover`).
///
/// Returns `(adjusted_origin, delta_angles)`. If `mover.e_type != ET_MOVER`, returns
/// `(in_pos, [0.0; 3])` unchanged.
#[must_use]
pub fn adjust_position_for_mover(
    in_pos: [f32; 3],
    mover: &EntityState,
    from_time: i32,
    to_time: i32,
) -> ([f32; 3], [f32; 3]) {
    if mover.e_type != ET_MOVER {
        return (in_pos, [0.0; 3]);
    }

    let old_origin = evaluate_entity_trajectory(&mover.pos, from_time);
    let old_angles = evaluate_entity_trajectory(&mover.apos, from_time);

    let origin = evaluate_entity_trajectory(&mover.pos, to_time);
    let angles = evaluate_entity_trajectory(&mover.apos, to_time);

    let mut delta_origin = vector_subtract(&origin, &old_origin);
    let delta_angles = vector_subtract(&angles, &old_angles);

    let transpose = create_rotation_matrix(delta_angles);
    let matrix = transpose_matrix(&transpose);
    let rel_org = vector_subtract(&in_pos, &old_origin);
    let rotated = rotate_point(rel_org, &matrix);
    let rot_move = vector_subtract(&rotated, &rel_org);
    delta_origin = vector_add(&delta_origin, &rot_move);

    let out_pos = vector_add(&in_pos, &delta_origin);
    (out_pos, delta_angles)
}

// ---------------------------------------------------------------------------
// Tag attachment (`CG_PositionEntityOnTag`, `CG_PositionRotatedEntityOnTag`)
// ---------------------------------------------------------------------------

/// Position `entity` directly onto `tag_name` of `parent` (`CG_PositionEntityOnTag`).
///
/// Queries `renderer.lerp_tag(parent_model, parent.oldframe, parent.frame, 1.0 - parent.backlerp, tag_name)`,
/// sets `entity.origin`, composes `entity.axis = lerped.axis * parent.axis`, and copies
/// `parent.backlerp` to `entity.backlerp`. If the tag is missing, applies the identity tag
/// on `parent` and returns [`TagAttachResult::TagMissing`].
pub fn position_entity_on_tag(
    entity: &mut RefEntity,
    parent: &RefEntity,
    parent_model: QHandle,
    tag_name: &str,
    renderer: &impl RefExport,
) -> TagAttachResult {
    let tag = renderer.lerp_tag(
        parent_model,
        parent.oldframe,
        parent.frame,
        1.0 - parent.backlerp,
        tag_name,
    );
    let (lerped, result) = match tag {
        Some(orientation) => (orientation, TagAttachResult::Attached),
        None => (Orientation::default(), TagAttachResult::TagMissing),
    };

    let mut origin = parent.origin;
    for i in 0..3 {
        origin = vector_ma(&origin, lerped.origin[i], &parent.axis[i]);
    }
    entity.origin = origin;
    entity.axis = matrix_multiply(&lerped.axis, &parent.axis);
    entity.backlerp = parent.backlerp;
    result
}

/// Position a pre-rotated `entity` onto `tag_name` of `parent` (`CG_PositionRotatedEntityOnTag`).
///
/// Preserves `entity.axis` as a local rotation prior to the tag and parent transforms:
/// `entity.axis = (entity.axis * lerped.axis) * parent.axis`. Unlike [`position_entity_on_tag`],
/// `entity.backlerp` is left untouched (matching C `cg_ents.c`).
pub fn position_rotated_entity_on_tag(
    entity: &mut RefEntity,
    parent: &RefEntity,
    parent_model: QHandle,
    tag_name: &str,
    renderer: &impl RefExport,
) -> TagAttachResult {
    let tag = renderer.lerp_tag(
        parent_model,
        parent.oldframe,
        parent.frame,
        1.0 - parent.backlerp,
        tag_name,
    );
    let (lerped, result) = match tag {
        Some(orientation) => (orientation, TagAttachResult::Attached),
        None => (Orientation::default(), TagAttachResult::TagMissing),
    };

    let mut origin = parent.origin;
    for i in 0..3 {
        origin = vector_ma(&origin, lerped.origin[i], &parent.axis[i]);
    }
    entity.origin = origin;
    let temp_axis = matrix_multiply(&entity.axis, &lerped.axis);
    entity.axis = matrix_multiply(&temp_axis, &parent.axis);
    result
}

// ---------------------------------------------------------------------------
// Item auto-rotation & continuous entity effects
// ---------------------------------------------------------------------------

/// Compute standard item auto-rotation angles `[0, yaw, 0]` at `now_ms` (`cg.autoAngles`).
///
/// Completes one full 360-degree revolution every `2048` ms.
#[must_use]
pub fn item_auto_angles(now_ms: i32) -> [f32; 3] {
    let phase = f64::from(now_ms & 2047);
    [0.0, f64_to_f32(phase * 360.0 / 2048.0), 0.0]
}

/// Compute fast health-item auto-rotation angles `[0, yaw, 0]` at `now_ms` (`cg.autoAnglesFast`).
///
/// Completes one full 360-degree revolution every `1024` ms.
#[must_use]
pub fn item_auto_angles_fast(now_ms: i32) -> [f32; 3] {
    let phase = f64::from(now_ms & 1023);
    [0.0, f64_to_f32(phase * 360.0 / 1024.0), 0.0]
}

/// Emit continuous entity dynamic lighting from `EntityState::constant_light` (`CG_EntityEffects`).
///
/// Unpacks `constant_light` as `[r, g, b, intensity_div_4]` little-endian bytes and calls
/// [`RefExport::add_light_to_scene`] at `cent.lerp_origin`. Returns the number of lights added
/// (`0` or `1`).
pub fn add_entity_effects(cent: &CEntity, renderer: &mut impl RefExport) -> usize {
    let cl = cent.current_state.constant_light;
    if cl == 0 {
        return 0;
    }
    let bytes = cl.to_le_bytes();
    let r = f32::from(bytes[0]) / 255.0;
    let g = f32::from(bytes[1]) / 255.0;
    let b = f32::from(bytes[2]) / 255.0;
    let intensity = f32::from(bytes[3]) * 4.0;
    renderer.add_light_to_scene(cent.lerp_origin, intensity, [r, g, b]);
    1
}

/// Submit a [`RefEntity`] along with active Quake III Arena powerup overlay passes
/// (`CG_AddRefEntityWithPowerups`).
///
/// Returns the total number of [`RefEntity`] submissions sent to `renderer`.
pub fn add_ref_entity_with_powerups(
    ent: &RefEntity,
    state: &EntityState,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    if (state.powerups & (1 << PW_INVIS)) != 0 {
        let mut invis_ent = *ent;
        let invis_shader = media.invis_shader();
        if invis_shader.is_valid() {
            invis_ent.custom_shader = invis_shader;
        }
        renderer.add_ref_entity_to_scene(&invis_ent);
        return 1;
    }

    renderer.add_ref_entity_to_scene(ent);
    let mut added = 1_usize;

    if (state.powerups & (1 << PW_QUAD)) != 0 {
        let quad_shader = media.quad_shader();
        if quad_shader.is_valid() {
            let mut quad_ent = *ent;
            quad_ent.custom_shader = quad_shader;
            renderer.add_ref_entity_to_scene(&quad_ent);
            added += 1;
        }
    }

    if (state.powerups & (1 << PW_REGEN)) != 0 && ((now_ms / 100) % 10) == 1 {
        let regen_shader = media.regen_shader();
        if regen_shader.is_valid() {
            let mut regen_ent = *ent;
            regen_ent.custom_shader = regen_shader;
            renderer.add_ref_entity_to_scene(&regen_ent);
            added += 1;
        }
    }

    if (state.powerups & (1 << PW_BATTLESUIT)) != 0 {
        let suit_shader = media.battlesuit_shader();
        if suit_shader.is_valid() {
            let mut suit_ent = *ent;
            suit_ent.custom_shader = suit_shader;
            renderer.add_ref_entity_to_scene(&suit_ent);
            added += 1;
        }
    }

    added
}

// ---------------------------------------------------------------------------
// Per-type entity render handlers (`code/cgame/cg_ents.c`)
// ---------------------------------------------------------------------------

/// Render a general model entity (`ET_GENERAL`, `CG_General`).
///
/// Returns `1` if a [`RefEntity`] was submitted, or `0` if skipped (`EF_NODRAW`, zero
/// `modelindex`, or invalid model handle).
pub fn add_general(
    cent: &CEntity,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if s1.modelindex == 0 || (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }
    let h_model = media.game_model(s1.modelindex);
    if !h_model.is_valid() {
        return 0;
    }

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        h_model,
        frame: s1.frame,
        oldframe: s1.frame,
        backlerp: 0.0,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        axis: angles_to_axis(&cent.lerp_angles),
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
    1
}

/// Internal spawn-scale phase for pickup items (avoids exact float equality checks).
#[derive(Clone, Copy, Debug)]
enum ItemScalePhase {
    Scaling(f32),
    FullSize,
}

/// Render a pickup item entity (`ET_ITEM`, `CG_Item`) with authentic Quake III Arena vertical
/// bobbing, continuous yaw rotation, respawn scale-in over [`ITEM_SCALEUP_TIME`], weapon
/// upscaling/barrel attachment, and companion health/powerup rings.
///
/// Returns the number of [`RefEntity`] records submitted to `renderer`.
pub fn add_item(
    cent: &mut CEntity,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if s1.modelindex == 0 || (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }

    let category = media.item_category(s1.modelindex);

    if media.item_render_mode() == ItemRenderMode::SimpleSprites && category != ItemCategory::Team {
        let icon = media.item_icon(s1.modelindex);
        let sprite = RefEntity {
            re_type: RefEntityType::Sprite,
            origin: cent.lerp_origin,
            radius: SIMPLE_ITEM_RADIUS,
            custom_shader: icon,
            shader_rgba: [255, 255, 255, 255],
            ..RefEntity::default()
        };
        renderer.add_ref_entity_to_scene(&sprite);
        return 1;
    }

    // Items bob up and down continuously: 4 + cos((time + 1000) * (0.005 + entNum * 0.00001)) * 4.
    let bob_scale = 0.005_f64 + f64::from(s1.number) * 0.00001_f64;
    let bob_z = f64_to_f32(4.0 + (f64::from(now_ms.wrapping_add(1000)) * bob_scale).cos() * 4.0);
    cent.lerp_origin[2] += bob_z;

    let angles = if category == ItemCategory::Health {
        item_auto_angles_fast(now_ms)
    } else {
        item_auto_angles(now_ms)
    };
    cent.lerp_angles = angles;
    let mut axis = angles_to_axis(&angles);

    if category == ItemCategory::Weapon {
        let midpoint = media.item_weapon_midpoint(s1.modelindex);
        cent.lerp_origin[0] -=
            midpoint[0] * axis[0][0] + midpoint[1] * axis[1][0] + midpoint[2] * axis[2][0];
        cent.lerp_origin[1] -=
            midpoint[0] * axis[0][1] + midpoint[1] * axis[1][1] + midpoint[2] * axis[2][1];
        cent.lerp_origin[2] -=
            midpoint[0] * axis[0][2] + midpoint[1] * axis[1][2] + midpoint[2] * axis[2][2];
        cent.lerp_origin[2] += WEAPON_ITEM_Z_BOOST;
    }

    let h_model = media.item_model(s1.modelindex);
    if !h_model.is_valid() {
        return 0;
    }

    let mut non_normalized_axes = false;
    let msec = i64::from(now_ms) - i64::from(cent.misc_time);
    let scale_phase = if (0..i64::from(ITEM_SCALEUP_TIME)).contains(&msec) {
        let frac = i64_to_f32(msec) / i32_to_f32(ITEM_SCALEUP_TIME);
        for row in &mut axis {
            *row = vector_scale(row, frac);
        }
        non_normalized_axes = true;
        ItemScalePhase::Scaling(frac)
    } else {
        ItemScalePhase::FullSize
    };

    let mut renderfx = 0;
    if matches!(category, ItemCategory::Weapon | ItemCategory::Armor) {
        renderfx |= RF_MINLIGHT;
    }

    if category == ItemCategory::Weapon {
        for row in &mut axis {
            *row = vector_scale(row, WEAPON_ITEM_SCALE);
        }
        non_normalized_axes = true;
    }

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        h_model,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        axis,
        non_normalized_axes,
        renderfx,
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
    1 + add_item_attachments(
        &ent,
        s1.modelindex,
        category,
        scale_phase,
        now_ms,
        media,
        renderer,
    )
}

/// Submit optional secondary item attachments: weapon barrel on `"tag_barrel"` and
/// companion health/powerup rings (`CG_Item`).
fn add_item_attachments(
    parent: &RefEntity,
    item_index: i32,
    category: ItemCategory,
    scale_phase: ItemScalePhase,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let mut added = 0_usize;

    if category == ItemCategory::Weapon {
        let barrel_model = media.item_weapon_barrel_model(item_index);
        if barrel_model.is_valid() {
            let mut barrel = RefEntity {
                re_type: RefEntityType::Model,
                h_model: barrel_model,
                lighting_origin: parent.lighting_origin,
                shadow_plane: parent.shadow_plane,
                renderfx: parent.renderfx,
                axis: AXIS_DEFAULT,
                ..RefEntity::default()
            };
            let _ = position_rotated_entity_on_tag(
                &mut barrel,
                parent,
                parent.h_model,
                "tag_barrel",
                &*renderer,
            );
            barrel.non_normalized_axes = parent.non_normalized_axes;
            renderer.add_ref_entity_to_scene(&barrel);
            added += 1;
        }
    }

    if matches!(category, ItemCategory::Health | ItemCategory::Powerup) {
        let secondary = media.item_secondary_model(item_index);
        if secondary.is_valid() {
            let mut ring = *parent;
            ring.h_model = secondary;
            let mut spin_angles = [0.0_f32; 3];
            if category == ItemCategory::Powerup {
                ring.origin[2] += POWERUP_RING_Z_OFFSET;
                spin_angles[1] = f64_to_f32(f64::from(now_ms & 1023) * 360.0 / -1024.0);
            }
            ring.axis = angles_to_axis(&spin_angles);
            if let ItemScalePhase::Scaling(frac) = scale_phase {
                for row in &mut ring.axis {
                    *row = vector_scale(row, frac);
                }
                ring.non_normalized_axes = true;
            } else {
                ring.non_normalized_axes = false;
            }
            renderer.add_ref_entity_to_scene(&ring);
            added += 1;
        }
    }

    added
}

/// Render an in-flight projectile entity (`ET_MISSILE`, `CG_Missile`).
///
/// Orients the projectile model along `pos.tr_delta`, applies continuous roll spin, submits
/// any weapon dynamic light to `renderer`, emits a [`MissileTrailEmit`] record when moving,
/// and renders plasma bolts (`WP_PLASMAGUN`) as billboard sprites.
pub fn add_missile(
    cent: &mut CEntity,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> MissileSubmitResult {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return MissileSubmitResult::default();
    }

    let weapon = s1.weapon;
    cent.lerp_angles = s1.angles;

    let mut result = MissileSubmitResult::default();

    // Emit trail metadata for moving projectiles and advance `trail_time`.
    if let Some(trail_spec) = media.missile_trail(weapon)
        && s1.pos.tr_type != TR_STATIONARY
    {
        let prev_time = if cent.trail_time == 0 || cent.trail_time > now_ms {
            s1.pos.tr_time.min(now_ms)
        } else {
            cent.trail_time
        };
        let start_origin = evaluate_entity_trajectory(&s1.pos, prev_time);
        cent.trail_time = now_ms;
        result.trail = Some(MissileTrailEmit {
            entity_num: s1.number,
            weapon,
            start_origin,
            end_origin: cent.lerp_origin,
            shader: trail_spec.shader,
            radius: trail_spec.radius,
            time_ms: now_ms,
        });
    }

    if let Some(dlight) = media.missile_dlight(weapon)
        && dlight.intensity > 0.0
    {
        renderer.add_light_to_scene(cent.lerp_origin, dlight.intensity, dlight.rgb);
        result.lights_added += 1;
    }

    if weapon == WP_PLASMAGUN {
        let sprite = RefEntity {
            re_type: RefEntityType::Sprite,
            origin: cent.lerp_origin,
            oldorigin: cent.lerp_origin,
            radius: PLASMA_BALL_RADIUS,
            rotation: 0.0,
            custom_shader: media.plasma_ball_shader(),
            ..RefEntity::default()
        };
        renderer.add_ref_entity_to_scene(&sprite);
        result.ref_entities_added = 1;
        return result;
    }

    let h_model = media.missile_model(weapon);
    let mut axis = AXIS_DEFAULT;
    let (speed, forward) = vector_normalize2(&s1.pos.tr_delta);
    if speed == 0.0 {
        axis[0] = [0.0, 0.0, 1.0];
    } else {
        axis[0] = forward;
    }

    let spin_deg = if s1.pos.tr_type == TR_STATIONARY {
        i32_to_f32(s1.time.rem_euclid(360))
    } else {
        i32_to_f32((now_ms / 4).rem_euclid(360))
    };
    rotate_around_direction(&mut axis, spin_deg);

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        skin_num: now_ms & 1,
        h_model,
        renderfx: media.missile_renderfx(weapon) | RF_NOSHADOW,
        axis,
        ..RefEntity::default()
    };

    result.ref_entities_added = add_ref_entity_with_powerups(&ent, s1, now_ms, media, renderer);
    result
}

/// Internal mover model submission without `constant_light` (used by [`add_centity`] so
/// `add_entity_effects` does not double-emit a mover's light).
fn add_mover_models(
    cent: &CEntity,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }

    let primary_model = if s1.solid == SOLID_BMODEL {
        media.inline_model(s1.modelindex)
    } else {
        media.game_model(s1.modelindex)
    };

    let mut ent = RefEntity {
        re_type: RefEntityType::Model,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        axis: angles_to_axis(&cent.lerp_angles),
        renderfx: RF_NOSHADOW,
        skin_num: (now_ms >> 6) & 1,
        h_model: primary_model,
        ..RefEntity::default()
    };

    let mut added = 0_usize;
    if primary_model.is_valid() {
        renderer.add_ref_entity_to_scene(&ent);
        added += 1;
    }

    if s1.modelindex2 != 0 {
        let secondary_model = media.game_model(s1.modelindex2);
        if secondary_model.is_valid() {
            ent.skin_num = 0;
            ent.h_model = secondary_model;
            renderer.add_ref_entity_to_scene(&ent);
            added += 1;
        }
    }

    added
}

/// Render a moving or rotating brush model entity (`ET_MOVER`, `CG_Mover`) along with any
/// `constant_light` glow attached to it.
///
/// Resolves inline BSP submodels (`*N`) via [`CgameMediaLookup::inline_model`] when
/// `solid == SOLID_BMODEL`, or standard models via [`CgameMediaLookup::game_model`] otherwise.
pub fn add_mover(
    cent: &CEntity,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> MoverSubmitResult {
    if (cent.current_state.e_flags & EF_NODRAW) != 0 {
        return MoverSubmitResult::default();
    }
    let ref_entities_added = add_mover_models(cent, now_ms, media, renderer);
    let lights_added = add_entity_effects(cent, renderer);
    MoverSubmitResult {
        ref_entities_added,
        lights_added,
    }
}

/// Render a straight beam entity (`ET_BEAM`, `CG_Beam`) connecting `pos.tr_base` to `origin2`.
///
/// Returns `1` if submitted, or `0` if skipped by [`EF_NODRAW`].
pub fn add_beam(
    cent: &CEntity,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }

    let ent = RefEntity {
        re_type: RefEntityType::Beam,
        origin: s1.pos.tr_base,
        oldorigin: s1.origin2,
        axis: AXIS_DEFAULT,
        renderfx: RF_NOSHADOW,
        custom_shader: media.beam_shader(),
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
    1
}

/// Render a portal or mirror camera surface entity (`ET_PORTAL`, `CG_Portal`).
///
/// Builds an orthonormal camera basis from `portal_camera` (if provided) or
/// `byte_to_dir(event_parm)`, maps `powerups` to `oldframe` (sway), `frame` to rotation speed,
/// and `client_num / 256.0 * 360.0` to `skin_num` (roll offset). Returns `1` if submitted, or
/// `0` if skipped by [`EF_NODRAW`].
pub fn add_portal(
    cent: &CEntity,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }

    let (target_origin, raw_dir, sway_flags, rotation_speed, roll_offset) =
        if let Some(cam) = media.portal_camera(s1.number) {
            (
                cam.target_origin,
                cam.forward_dir,
                cam.sway_flags,
                cam.rotation_speed,
                cam.roll_degrees,
            )
        } else {
            let roll = f64_to_i32((f64::from(s1.client_num) / 256.0) * 360.0);
            (
                s1.origin2,
                byte_to_dir(s1.event_parm),
                s1.powerups,
                s1.frame,
                roll,
            )
        };

    let (dir_len, normalized_dir) = vector_normalize2(&raw_dir);
    let forward = if dir_len == 0.0 {
        [1.0, 0.0, 0.0]
    } else {
        normalized_dir
    };
    let perp = perpendicular_vector(&forward);
    // Match CG_Portal: negate perpendicular vector so camera orientation matches map authoring.
    let left = [-perp[0], -perp[1], -perp[2]];
    let up = cross_product(&forward, &left);

    let ent = RefEntity {
        re_type: RefEntityType::PortalSurface,
        origin: cent.lerp_origin,
        oldorigin: target_origin,
        axis: [forward, left, up],
        oldframe: sway_flags,
        frame: rotation_speed,
        skin_num: roll_offset,
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
    1
}

/// Render a grappling hook anchored to world geometry (`ET_GRAPPLE`, `CG_Grapple`).
///
/// When `owner_pose` is supplied and lies at least 64 units from `cent.lerp_origin`, emits a
/// [`RefEntityType::Lightning`] cable from the owner to the hook before submitting the hook
/// model (`CG_GrappleTrail`). Returns the number of [`RefEntity`] objects submitted.
pub fn add_grapple(
    cent: &mut CEntity,
    now_ms: i32,
    owner_pose: Option<GrappleOwnerPose>,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }

    cent.lerp_angles = s1.angles;
    cent.trail_time = now_ms;

    let mut added = 0_usize;

    if let Some(owner) = owner_pose {
        let mut cable_origin = owner.origin;
        cable_origin[2] += GRAPPLE_OWNER_EYE_OFFSET_Z;
        let (_forward, _right, up) = angle_vectors(&owner.angles);
        cable_origin = vector_ma(&cable_origin, GRAPPLE_OWNER_UP_OFFSET, &up);

        let delta = vector_subtract(&cable_origin, &cent.lerp_origin);
        if vector_length(&delta) >= GRAPPLE_CABLE_MIN_DISTANCE {
            let beam = RefEntity {
                re_type: RefEntityType::Lightning,
                origin: cable_origin,
                oldorigin: cent.lerp_origin,
                axis: AXIS_DEFAULT,
                custom_shader: media.beam_shader(),
                shader_rgba: [255, 255, 255, 255],
                ..RefEntity::default()
            };
            renderer.add_ref_entity_to_scene(&beam);
            added += 1;
        }
    }

    let mut axis = AXIS_DEFAULT;
    let (speed, forward) = vector_normalize2(&s1.pos.tr_delta);
    if speed == 0.0 {
        axis[0] = [0.0, 0.0, 1.0];
    } else {
        axis[0] = forward;
    }
    rotate_around_direction(&mut axis, 0.0);

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        skin_num: now_ms & 1,
        h_model: media.missile_model(s1.weapon),
        renderfx: media.missile_renderfx(s1.weapon) | RF_NOSHADOW,
        axis,
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
    added += 1;

    added
}

/// Render a CTF team base or flag pedestal entity (`ET_TEAM`, `CG_TeamBase`).
///
/// Returns `1` if submitted, or `0` if skipped.
pub fn add_team_base(
    cent: &CEntity,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }
    let h_model = media.team_base_model(s1.modelindex);
    if !h_model.is_valid() {
        return 0;
    }

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        lighting_origin: cent.lerp_origin,
        axis: angles_to_axis(&s1.angles),
        h_model,
        ..RefEntity::default()
    };
    renderer.add_ref_entity_to_scene(&ent);
    1
}

/// Submit a minimal single-model representation for an `ET_PLAYER` entity when the caller's
/// [`CgameMediaLookup::player_model`] provides a valid handle.
fn add_player_basic(
    cent: &CEntity,
    now_ms: i32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> usize {
    let s1 = &cent.current_state;
    if (s1.e_flags & EF_NODRAW) != 0 {
        return 0;
    }
    let h_model = media.player_model(s1.client_num);
    if !h_model.is_valid() {
        return 0;
    }

    let ent = RefEntity {
        re_type: RefEntityType::Model,
        origin: cent.lerp_origin,
        oldorigin: cent.lerp_origin,
        axis: angles_to_axis(&cent.lerp_angles),
        h_model,
        ..RefEntity::default()
    };
    add_ref_entity_with_powerups(&ent, s1, now_ms, media, renderer)
}

/// Internal entity dispatch after `lerp_origin` / `lerp_angles` have already been computed.
fn dispatch_centity_render(
    cent: &mut CEntity,
    now_ms: i32,
    grapple_owner: Option<GrappleOwnerPose>,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> EntitySubmitOutcome {
    if (cent.current_state.e_flags & EF_NODRAW) != 0 {
        return EntitySubmitOutcome {
            disposition: EntityDisposition::SkippedNoDraw,
            ..EntitySubmitOutcome::default()
        };
    }

    let mut outcome = EntitySubmitOutcome::default();
    outcome.lights_added += add_entity_effects(cent, renderer);

    match cent.current_state.e_type {
        ET_GENERAL => {
            outcome.ref_entities_added += add_general(cent, media, renderer);
        }
        ET_PLAYER => {
            outcome.ref_entities_added += add_player_basic(cent, now_ms, media, renderer);
        }
        ET_ITEM => {
            outcome.ref_entities_added += add_item(cent, now_ms, media, renderer);
        }
        ET_MISSILE => {
            let missile = add_missile(cent, now_ms, media, renderer);
            outcome.ref_entities_added += missile.ref_entities_added;
            outcome.lights_added += missile.lights_added;
            outcome.missile_trail = missile.trail;
        }
        ET_MOVER => {
            outcome.ref_entities_added += add_mover_models(cent, now_ms, media, renderer);
        }
        ET_BEAM => {
            outcome.ref_entities_added += add_beam(cent, media, renderer);
        }
        ET_PORTAL => {
            outcome.ref_entities_added += add_portal(cent, media, renderer);
        }
        ET_SPEAKER => {
            if cent.current_state.client_num != 0 && now_ms >= cent.misc_time {
                cent.misc_time =
                    now_ms.saturating_add(cent.current_state.frame.saturating_mul(100));
                outcome.disposition = EntityDisposition::SpeakerTriggered;
                return outcome;
            }
        }
        ET_GRAPPLE => {
            outcome.ref_entities_added += add_grapple(cent, now_ms, grapple_owner, media, renderer);
        }
        ET_TEAM => {
            outcome.ref_entities_added += add_team_base(cent, media, renderer);
        }
        // `ET_INVISIBLE`, `ET_PUSH_TRIGGER`, `ET_TELEPORT_TRIGGER`, and unrecognized types emit no geometry.
        _ => {}
    }

    outcome.disposition = if outcome.ref_entities_added > 0 || outcome.lights_added > 0 {
        EntityDisposition::Submitted
    } else {
        EntityDisposition::SkippedNonVisual
    };

    outcome
}

/// Interpolate and submit a single packet entity to `renderer` (`CG_AddCEntity`).
///
/// Freestanding event entities (`e_type >= ET_EVENTS`) are skipped before interpolation.
/// Entities with [`EF_NODRAW`] have their lerp positions updated but emit no geometry or lights.
pub fn add_centity(
    cent: &mut CEntity,
    now_ms: i32,
    snap_time: i32,
    next_snap_time: i32,
    frame_interp: f32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> EntitySubmitOutcome {
    if cent.current_state.e_type >= ET_EVENTS {
        return EntitySubmitOutcome {
            disposition: EntityDisposition::SkippedEvent,
            ..EntitySubmitOutcome::default()
        };
    }

    calc_entity_lerp_positions(cent, now_ms, snap_time, next_snap_time, frame_interp);
    dispatch_centity_render(cent, now_ms, None, media, renderer)
}

/// Interpolate and submit an entire slice of packet entities for the current frame
/// (`CG_AddPacketEntities`).
///
/// Handles mover-rider adjustment (for non-interpolated entities whose `ground_entity_num`
/// references an `ET_MOVER` in `entities`), grappling-hook owner cable lookup, per-entity
/// lighting effects, and skips `EF_NODRAW` and freestanding `ET_EVENTS` entities.
pub fn add_packet_entities(
    entities: &mut [CEntity],
    now_ms: i32,
    snap_time: i32,
    next_snap_time: i32,
    frame_interp: f32,
    media: &impl CgameMediaLookup,
    renderer: &mut impl RefExport,
) -> PacketEntityStats {
    // Snapshot active movers once so riders referencing `ground_entity_num` can be adjusted
    // without borrow conflicts on `entities`.
    let movers: Vec<(i32, EntityState)> = entities
        .iter()
        .filter(|ent| {
            ent.current_state.e_type == ET_MOVER
                && (1..ENTITYNUM_MAX_NORMAL).contains(&ent.current_state.number)
        })
        .map(|ent| (ent.current_state.number, ent.current_state))
        .collect();

    let has_grapple = entities
        .iter()
        .any(|ent| ent.current_state.e_type == ET_GRAPPLE);

    // Pre-pass: compute lerp positions for all non-event entities so grapple cable owners
    // have up-to-date poses regardless of entity ordering.
    for cent in entities.iter_mut() {
        if cent.current_state.e_type >= ET_EVENTS {
            continue;
        }
        let kind =
            calc_entity_lerp_positions_kind(cent, now_ms, snap_time, next_snap_time, frame_interp);
        if kind == LerpEvaluationKind::EvaluatedTrajectory {
            let ground_num = cent.current_state.ground_entity_num;
            if (1..ENTITYNUM_MAX_NORMAL).contains(&ground_num)
                && ground_num != cent.current_state.number
                && let Some((_, mover_state)) = movers.iter().find(|(num, _)| *num == ground_num)
            {
                let (adj_origin, delta_angles) =
                    adjust_position_for_mover(cent.lerp_origin, mover_state, snap_time, now_ms);
                cent.lerp_origin = adj_origin;
                cent.lerp_angles = vector_add(&cent.lerp_angles, &delta_angles);
            }
        }
    }

    let owner_poses: Vec<(i32, GrappleOwnerPose)> = if has_grapple {
        entities
            .iter()
            .map(|ent| {
                (
                    ent.current_state.number,
                    GrappleOwnerPose {
                        origin: ent.lerp_origin,
                        angles: ent.lerp_angles,
                    },
                )
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut stats = PacketEntityStats::default();

    for cent in entities.iter_mut() {
        stats.entities_processed += 1;

        if cent.current_state.e_type >= ET_EVENTS {
            stats.skipped_events += 1;
            continue;
        }

        let grapple_owner = if cent.current_state.e_type == ET_GRAPPLE {
            let owner_num = cent.current_state.other_entity_num;
            owner_poses
                .iter()
                .find(|(num, _)| *num == owner_num)
                .map(|(_, pose)| *pose)
        } else {
            None
        };

        let outcome = dispatch_centity_render(cent, now_ms, grapple_owner, media, renderer);
        stats.ref_entities_added += outcome.ref_entities_added;
        stats.lights_added += outcome.lights_added;
        if let Some(trail) = outcome.missile_trail {
            stats.missile_trails.push(trail);
        }

        match outcome.disposition {
            EntityDisposition::Submitted => {}
            EntityDisposition::SkippedNoDraw => stats.skipped_nodraw += 1,
            EntityDisposition::SkippedEvent => stats.skipped_events += 1,
            EntityDisposition::SkippedNonVisual => stats.skipped_non_visual += 1,
            EntityDisposition::SpeakerTriggered => stats.speakers_triggered += 1,
        }
    }

    stats
}
