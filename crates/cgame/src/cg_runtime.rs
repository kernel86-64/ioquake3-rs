//! Unified native Quake III Arena `CGame` runtime orchestrator
//! (`code/cgame/cg_main.c` `CG_Init` / `CG_DrawActiveFrame` / `CG_Shutdown`).
//!
//! [`CgRuntime`] wires together the standalone native cgame subsystems:
//!
//! - [`SnapshotTimeline`] and [`ConfigStringTable`] (`cg_snapshot`) for snapshot
//!   interpolation, entity tracking, reliable server command parsing, and configstring
//!   diffs;
//! - [`CgPredictState`] and [`CgViewState`] (`cg_view`) for client-side movement
//!   prediction, error decay, viewport/FOV computation, view smoothing, and camera setup;
//! - [`LocalEntityPool`] and [`MarkPolyPool`] (`cg_localents`) for transient explosions,
//!   rail trails, smoke puffs, bouncing fragments, and persistent world impact decals;
//! - [`dispatch_entity_event`] (`cg_weapons`) for mapping networked `EV_*`
//!   entity events into concrete local effects and HUD notifications;
//! - [`CgHudMedia`], [`draw_2d`], and [`draw_scoreboard`] (`cg_draw`) for virtual
//!   640x480 2D HUD and scoreboard rendering over [`RefExport`];
//! - [`CgameGameState`], [`CgameSnapshot`], and [`ClientMessageParser`] / [`ParseOutcome`]
//!   (`cg_public`, `cl_parse`) for direct ingestion from live servers or `.dm_68` demos.

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::entity_state::{EntityState, Trajectory as WireTrajectory};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    AXIS_DEFAULT, angle_mod, angles_to_axis, lerp_angle, matrix_multiply, vector_length_squared,
    vector_ma,
};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_renderer::types::{
    QHandle, RF_DEPTHHACK, RF_FIRST_PERSON, RF_MINLIGHT, RF_THIRD_PERSON, RefDef, RefEntity,
    RefEntityType, RefExport, StereoFrame,
};

use crate::cg_draw::{
    AspectMode, CgHudMedia, GameType, HudDrawConfig, HudDrawStats, HudToggle, PlayerHudData,
    SCORE_NOT_PRESENT, ScoreEntry, ScoreboardData, ScreenScale, Team, draw_2d, draw_scoreboard,
};
use crate::cg_effects::{FeedbackSound, PlayerFeedbackState};
use crate::cg_ents::{
    EF_FIRING, PW_BATTLESUIT, PW_INVIS, PW_QUAD, PW_REGEN, position_rotated_entity_on_tag,
};
use crate::cg_localents::{
    ExplosionKind, ExplosionParams, LocalEntityEvent, LocalEntityFlags, LocalEntityPool,
    MarkPolyPool, SmokePuffParams, Trajectory as LocalTrajectory, TrajectoryType,
    evaluate_trajectory,
};
use crate::cg_public::{CgameGameState, CgameSnapshot};
use crate::cg_snapshot::{
    CS_INTERMISSION, CS_LEVEL_START_TIME, CS_MODELS, CS_PLAYERS, CS_SCORES1, CS_SCORES2,
    CS_SHADERSTATE, CgSnapshot, ChatChannel, ConfigStringChange, ConfigStringTable, ET_EVENTS,
    ET_INVISIBLE, MAX_CLIENTS, MAX_MODELS, ServerCmdEvent, ServerInfo, SnapshotTimeline,
    TR_INTERPOLATE, TrackedEntity, parse_server_command,
};
use crate::cg_view::{
    CameraMode, CgCollisionWorld, CgPredictState, CgViewState, DEFAULT_FOV, DF_FIXED_FOV,
    FixedFovMode, InterpolateAngleMode, MAX_FOV, MIN_FOV, PM_DEAD, PM_INTERMISSION,
    PM_SPINTERMISSION, PMF_FOLLOW, PmovePredictor, SOLID_BMODEL, STAT_HEALTH, SolidEntity,
    StepSmoothingMode, ViewConfig, ZoomState, build_damage_blend_entity, calc_view_values,
    effective_camera_mode,
};
use crate::cg_weapons::{
    CgameEffect, EV_EVENT_BITS, EV_FIRE_WEAPON, EV_FOOTSPLASH, EV_FOOTSTEP, EV_FOOTSTEP_METAL,
    EV_FOOTWADE, EV_SWIM, ViewWeaponTransform, WEAPON_VISUAL_TABLE, WP_BFG, WP_GAUNTLET,
    WP_GRENADE_LAUNCHER, WP_LIGHTNING, WP_MACHINEGUN, WP_PLASMAGUN, WP_RAILGUN, WP_ROCKET_LAUNCHER,
    WP_SHOTGUN, apply_view_weapon_offset, calculate_weapon_position, dispatch_entity_event,
};
use crate::cl_parse::{ClientMessageParser, ParseOutcome};

// ---------------------------------------------------------------------------
// Quake III Arena gameplay & entity constants (`bg_public.h`)
// ---------------------------------------------------------------------------

/// `ET_MOVER` — inline BSP brush submodel entity (doors, plats, rotating movers).
const ET_MOVER: i32 = 4;
/// `ET_BEAM` — point-to-point beam entity.
const ET_BEAM: i32 = 5;
/// `ET_PORTAL` — portal/mirror surface anchor entity.
const ET_PORTAL: i32 = 6;
/// `ET_SPEAKER` — non-visual sound emitter entity.
const ET_SPEAKER: i32 = 7;
/// `ET_PUSH_TRIGGER` — non-visual jump pad trigger entity.
const ET_PUSH_TRIGGER: i32 = 8;
/// `ET_TELEPORT_TRIGGER` — non-visual teleporter trigger entity.
const ET_TELEPORT_TRIGGER: i32 = 9;
/// `ET_TEAM` — non-visual team metadata entity.
const ET_TEAM: i32 = 12;

/// `STAT_WEAPONS` — owned weapons bitmask index in `PlayerState::stats`.
const STAT_WEAPONS: usize = 2;
/// `STAT_ARMOR` — player armor index in `PlayerState::stats`.
const STAT_ARMOR: usize = 3;

/// `PERS_SCORE` — player score index in `PlayerState::persistant`.
const PERS_SCORE: usize = 0;
/// `PERS_RANK` — zero-based rank (with optional `RANK_TIED_FLAG`) in `PlayerState::persistant`.
const PERS_RANK: usize = 2;
/// `PERS_TEAM` — player team index in `PlayerState::persistant`.
const PERS_TEAM: usize = 3;
/// `PERS_ATTACKER` — most recent attacker client number in `PlayerState::persistant`.
const PERS_ATTACKER: usize = 6;

/// `RANK_TIED_FLAG` — bit OR'd into `PERS_RANK` when tied with another player.
const RANK_TIED_FLAG: i32 = 0x4000;

/// Maximum chat messages retained in [`CgRuntime::chat_log`].
const MAX_CHAT_HISTORY: usize = 64;

/// Maximum console print messages retained in [`CgRuntime::console_prints`].
const MAX_PRINT_HISTORY: usize = 64;

/// Default prediction-error smoothing duration in milliseconds (`cg_errorDecay`).
const DEFAULT_ERROR_DECAY_I32: i32 = 100;

/// Linear-stop trajectory type (`TR_LINEAR_STOP`), interpolated between snapshots for clients.
const TR_LINEAR_STOP: i32 = 3;

/// Maximum bounded fallback extrapolation window (ms) for `TR_INTERPOLATE` entities when
/// `next_snap` has not arrived yet (e.g., transient packet jitter).
const MAX_ENTITY_EXTRAPOLATE_MS: i32 = 100;

/// Weapon state constants matching `weaponstate_t` in `bg_public.h`.
const WEAPON_RAISING: i32 = 1;
const WEAPON_DROPPING: i32 = 2;
const WEAPON_FIRING: i32 = 3;

/// Muzzle flash visible window in milliseconds (`MUZZLE_FLASH_TIME`).
const MUZZLE_FLASH_TIME_MS: i32 = 40;

/// Machinegun / Gauntlet / BFG barrel spin rate in degrees per millisecond (`SPIN_SPEED`).
const BARREL_SPIN_SPEED: f32 = 0.9;

/// Barrel spin-down inertia coast duration in milliseconds (`COAST_TIME`).
const BARREL_COAST_TIME_MS: i32 = 1_000;

/// Hand attack animation frame count (`TORSO_ATTACK` mapped to `*_hand.md3` frames `1..=6`).
const HAND_ATTACK_FRAMES: i32 = 6;

/// Hand attack frame duration in milliseconds (15 fps -> 66.67 ms/frame, 400 ms total).
const HAND_ATTACK_FRAME_MS: f32 = 1000.0 / 15.0;

/// First hand drop frame (`TORSO_DROP` mapped via `CG_MapTorsoToWeaponFrame`: frames `6..=10`).
const HAND_DROP_FIRST_FRAME: i32 = 6;

/// Number of hand drop frames (`6..=10`).
const HAND_DROP_FRAMES: i32 = 5;

/// Total weapon drop duration in milliseconds (`bg_pmove.c`: 200 ms).
const HAND_DROP_DURATION_MS: i32 = 200;

/// First hand raise frame (`TORSO_RAISE` mapped via `CG_MapTorsoToWeaponFrame`: frames `11..=15`).
const HAND_RAISE_FIRST_FRAME: i32 = 11;

/// Number of hand raise frames (`11..=15` -> `0`).
const HAND_RAISE_FRAMES: i32 = 5;

/// Total weapon raise duration in milliseconds (`bg_pmove.c`: 250 ms).
const HAND_RAISE_DURATION_MS: i32 = 250;

/// Railgun core glow recharge window in milliseconds (`CG_AddPlayerWeapon`).
const RAILGUN_REFIRE_MS: i32 = 1_500;

/// Base railgun entity glow RGB (`c1RGBA` cyan default).
const RAIL_GLOW_RGB: [f32; 3] = [0.25, 0.80, 1.0];

/// Fallback hand tag-carrier MD3 when a weapon has no dedicated `*_hand.md3`.
const FALLBACK_HAND_MODEL: &str = "models/weapons2/shotgun/shotgun_hand.md3";

// ---------------------------------------------------------------------------
// Public configuration, telemetry, and state types
// ---------------------------------------------------------------------------

/// Configuration parameters supplied to [`CgRuntime::init`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CgRuntimeConfig {
    /// Physical framebuffer width in pixels (`glconfig.vidWidth`).
    pub screen_width: i32,
    /// Physical framebuffer height in pixels (`glconfig.vidHeight`).
    pub screen_height: i32,
    /// Base horizontal field of view in degrees (`cg_fov`).
    pub fov: f32,
    /// Master toggle for 2D HUD and scoreboard rendering (`cg_draw2D`).
    pub draw_2d: HudToggle,
    /// Camera perspective mode (`cg_thirdPerson`).
    pub camera_mode: CameraMode,
    /// Prediction-error smoothing decay window in milliseconds (`cg_errorDecay`).
    pub error_decay_ms: i32,
}

impl Default for CgRuntimeConfig {
    fn default() -> Self {
        Self {
            screen_width: 640,
            screen_height: 480,
            fov: DEFAULT_FOV,
            draw_2d: HudToggle::Enabled,
            camera_mode: CameraMode::FirstPerson,
            error_decay_ms: DEFAULT_ERROR_DECAY_I32,
        }
    }
}

/// Telemetry and rendering counts produced by one [`CgRuntime::draw_active_frame`] call.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CgFrameReport {
    /// Effective client render timestamp in milliseconds (`cg.time`).
    pub render_time_ms: i32,
    /// Number of snapshot transitions performed during this frame.
    pub snapshots_transitioned: usize,
    /// Total 3D scene entities submitted to [`RefExport::add_ref_entity_to_scene`].
    pub entities_submitted: usize,
    /// Total entity events dispatched plus local-entity physics events emitted this frame.
    pub local_events_count: usize,
    /// Number of impact mark polygons submitted via [`MarkPolyPool::add_marks`].
    pub marks_drawn: usize,
    /// Aggregate 2D HUD and scoreboard draw statistics (`pics` + `chars`).
    pub hud_stats: HudDrawStats,
    /// Number of reliable server commands parsed and applied this frame.
    pub server_commands_processed: usize,
}

/// Controls whether client-side `pmove` prediction runs (`cg_nopredict`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PredictionMode {
    /// Run client-side `pmove` prediction over unacknowledged `UserCmd`s (`cg_nopredict 0`).
    #[default]
    Enabled,
    /// Skip `pmove` prediction and interpolate snapshots while preserving instant local mouse look (`cg_nopredict 1`).
    Disabled,
}

/// Controls whether the full scoreboard overlay is drawn during [`CgRuntime::draw_active_frame`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ScoreboardVisibility {
    /// Hide the scoreboard overlay during normal play.
    #[default]
    Hidden,
    /// Render the scoreboard overlay (`+scores` held or match intermission).
    Visible,
}

/// First-person view weapon display mode (`cg_drawGun` in `cg_weapons.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DrawGunMode {
    /// `cg_drawGun 0`: hide first-person weapon viewmodel completely.
    Hidden,
    /// `cg_drawGun 1`: normal right-handed animated bobbing viewmodel (default).
    #[default]
    Normal,
    /// `cg_drawGun 2`: static frame-0 non-bobbing viewmodel.
    StaticFrame0,
    /// `cg_drawGun 3`: centered lateral offset.
    Center,
}

impl DrawGunMode {
    /// Parse a `cg_drawGun` integer cvar value.
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        match value {
            0 => Self::Hidden,
            2 => Self::StaticFrame0,
            3 => Self::Center,
            _ => Self::Normal,
        }
    }
}

/// Controls whether persistent world impact mark polygons are rendered (`cg_marks`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum MarksMode {
    /// Submit persistent impact marks (`cg_marks != 0`, default).
    #[default]
    Enabled,
    /// Skip submitting persistent impact marks (`cg_marks 0`).
    Disabled,
}

impl MarksMode {
    /// Parse a `cg_marks` integer cvar value.
    #[must_use]
    pub const fn from_cvar_int(value: i32) -> Self {
        if value != 0 {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }
}

/// Active center-screen banner populated by `cp` reliable server commands.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CenterPrintBanner {
    /// Notification text (may include `\n` line breaks and `^0`..`^7` color escapes).
    pub text: String,
    /// Client render timestamp in milliseconds when the banner started.
    pub start_time_ms: i32,
}

/// Active item pickup banner populated by `EV_ITEM_PICKUP` / `EV_GLOBAL_ITEM_PICKUP`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PickupBanner {
    /// 1-based `bg_itemlist` item index carried in `event_parm`.
    pub item_index: i32,
    /// Human-readable item display name rendered in the lower-left HUD.
    pub name: String,
    /// Registered shader handle for the pickup icon.
    pub icon: QHandle,
    /// Client render timestamp in milliseconds when the pickup occurred.
    pub start_time_ms: i32,
}

/// Chat line received from a `chat` or `tchat` reliable server command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatMessage {
    /// Sanitized chat text with `\x19` escape bytes stripped.
    pub text: String,
    /// Destination channel (`All` vs `Team`).
    pub channel: ChatChannel,
    /// Client render timestamp in milliseconds when the message was processed.
    pub received_time_ms: i32,
}

/// Cached per-client metadata decoded from `CS_PLAYERS + client_num`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClientPlayerInfo {
    /// Player display name (`n` key in `CS_PLAYERS`).
    pub name: String,
    /// Player team assignment (`t` key in `CS_PLAYERS`).
    pub team: Team,
    /// Player body model/skin string (`model` key in `CS_PLAYERS`, e.g. `"sarge"` or `"visor/blue"`).
    pub model: String,
}

/// Registered first-person viewmodel handles for a single weapon (`weaponInfo_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ViewWeaponHandles {
    hand: QHandle,
    weapon: QHandle,
    barrel: QHandle,
    flash: QHandle,
    flash_dlight_color: [f32; 3],
}

/// Whether the view weapon's spinning barrel trigger is currently active.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum BarrelTrigger {
    #[default]
    Idle,
    Firing,
}

/// Interpolated MD3 hand animation frame triple (`hand.oldframe`, `hand.frame`, `hand.backlerp`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct HandFrameLerp {
    old_frame: i32,
    frame: i32,
    backlerp: f32,
}

/// Persistent first-person view-weapon animation state (recoil, drop/raise, barrel spin, muzzle flash).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ViewWeaponAnimState {
    last_weapon: i32,
    last_weaponstate: i32,
    last_weapon_time: i32,
    fire_start_ms: Option<i32>,
    muzzle_flash_time_ms: Option<i32>,
    rail_fire_ms: Option<i32>,
    barrel_time_ms: i32,
    barrel_angle: f32,
    barrel_spinning: bool,
    barrel_active: bool,
}

impl ViewWeaponAnimState {
    const fn record_fire(&mut self, weapon: i32, now_ms: i32) {
        self.fire_start_ms = Some(now_ms);
        self.muzzle_flash_time_ms = Some(now_ms);
        if weapon == WP_RAILGUN {
            self.rail_fire_ms = Some(now_ms);
        }
    }

    fn sync_from_ps(&mut self, ps: &PlayerState, now_ms: i32) {
        if ps.weapon != self.last_weapon {
            self.barrel_spinning = false;
            self.barrel_active = false;
            self.muzzle_flash_time_ms = None;
            if ps.weaponstate != WEAPON_FIRING {
                self.fire_start_ms = None;
            }
        }

        if ps.weaponstate == WEAPON_FIRING {
            let entered_firing = self.last_weaponstate != WEAPON_FIRING;
            let refired = ps.weapon_time > self.last_weapon_time;
            if (entered_firing || refired || self.fire_start_ms.is_none())
                && self.muzzle_flash_time_ms != Some(now_ms)
            {
                self.record_fire(ps.weapon, now_ms);
            }
        }

        self.last_weapon = ps.weapon;
        self.last_weaponstate = ps.weaponstate;
        self.last_weapon_time = ps.weapon_time;
    }

    fn hand_frames(&self, ps: &PlayerState, now_ms: i32) -> HandFrameLerp {
        match ps.weaponstate {
            WEAPON_DROPPING => {
                let elapsed = HAND_DROP_DURATION_MS
                    .saturating_sub(ps.weapon_time)
                    .clamp(0, HAND_DROP_DURATION_MS - 1);
                let frame_ms = i32_to_f32(HAND_DROP_DURATION_MS) / i32_to_f32(HAND_DROP_FRAMES);
                let pos = i32_to_f32(elapsed) / frame_ms;
                let step = f32_to_i32_floor(pos).clamp(0, HAND_DROP_FRAMES - 1);
                let frac = (pos - i32_to_f32(step)).clamp(0.0, 1.0);
                let old_frame = HAND_DROP_FIRST_FRAME + step;
                let frame = (old_frame + 1).min(HAND_DROP_FIRST_FRAME + HAND_DROP_FRAMES - 1);
                return HandFrameLerp {
                    old_frame,
                    frame,
                    backlerp: 1.0 - frac,
                };
            }
            WEAPON_RAISING => {
                let elapsed = HAND_RAISE_DURATION_MS
                    .saturating_sub(ps.weapon_time)
                    .clamp(0, HAND_RAISE_DURATION_MS - 1);
                let frame_ms = i32_to_f32(HAND_RAISE_DURATION_MS) / i32_to_f32(HAND_RAISE_FRAMES);
                let pos = i32_to_f32(elapsed) / frame_ms;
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
                };
            }
            _ => {}
        }

        let attack_total_ms = i32_to_f32(HAND_ATTACK_FRAMES) * HAND_ATTACK_FRAME_MS;
        if let Some(start_ms) = self.fire_start_ms {
            let elapsed_ms = now_ms.saturating_sub(start_ms);
            if elapsed_ms >= 0 && i32_to_f32(elapsed_ms) < attack_total_ms {
                return attack_hand_lerp(elapsed_ms);
            }
        }

        if ps.weaponstate == WEAPON_FIRING && ps.weapon_time > 0 {
            let refire_ms = weapon_refire_ms(ps.weapon);
            let elapsed_ms = refire_ms.saturating_sub(ps.weapon_time).clamp(0, refire_ms);
            if i32_to_f32(elapsed_ms) < attack_total_ms {
                return attack_hand_lerp(elapsed_ms);
            }
        }

        HandFrameLerp::default()
    }

    fn update_barrel_spin(&mut self, now_ms: i32, trigger: BarrelTrigger) -> f32 {
        let is_firing = trigger == BarrelTrigger::Firing;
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

    fn is_muzzle_flash_active(&self, ps: &PlayerState, now_ms: i32) -> bool {
        let continuous_weapon = ps.weapon == WP_LIGHTNING || ps.weapon == WP_GAUNTLET;
        if continuous_weapon && ((ps.e_flags & EF_FIRING) != 0 || ps.weaponstate == WEAPON_FIRING) {
            return true;
        }
        self.muzzle_flash_time_ms.is_some_and(|start_ms| {
            let elapsed = now_ms.saturating_sub(start_ms);
            (0..=MUZZLE_FLASH_TIME_MS).contains(&elapsed)
        })
    }

    fn railgun_shader_rgba(&self, now_ms: i32) -> [u8; 4] {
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

/// Number of indexed weapon slots (`0` = `WP_NONE`, `1..=9` = base Q3A weapons).
const NUM_VIEW_WEAPONS: usize = 10;

/// `TEAM_SPECTATOR` value in `PlayerState::persistant[PERS_TEAM]`.
const TEAM_SPECTATOR: i32 = 3;

/// Registered shader handles used for transient local entities and impact effects.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CgEffectMedia {
    /// Rocket explosion billboard shader (`rocketExplosion`).
    pub rocket_explosion: QHandle,
    /// Grenade explosion billboard shader (`grenadeExplosion`).
    pub grenade_explosion: QHandle,
    /// Plasma bolt impact explosion shader (`plasmaExplosion`).
    pub plasma_explosion: QHandle,
    /// Railgun impact explosion shader (`railExplosion`).
    pub rail_explosion: QHandle,
    /// BFG impact explosion shader (`bfgExplosion`).
    pub bfg_explosion: QHandle,
    /// Bullet wall-spark explosion shader (`bulletExplosion`).
    pub bullet_explosion: QHandle,
    /// Railgun core beam shader (`railCore`).
    pub rail_core: QHandle,
    /// Blood hit mist shader (`bloodExplosion`).
    pub blood_explosion: QHandle,
    /// Falling gib blood trail shader (`bloodTrail`).
    pub blood_trail: QHandle,
    /// First-person directional damage blood blend shader (`viewBloodBlend`).
    pub view_blood: QHandle,
    /// Teleporter arrival/departure flash shader (`teleportEffect`).
    pub teleport_effect: QHandle,
    /// Energy impact decal shader (`gfx/damage/plasma_mrk`).
    pub energy_mark: QHandle,
    /// Third-person Quad Damage shell overlay shader (`powerups/quad`).
    pub quad_shader: QHandle,
    /// First-person / weapon Quad Damage overlay shader (`powerups/quadWeapon`).
    pub quad_weapon_shader: QHandle,
    /// Third-person Battle Suit shell overlay shader (`powerups/battleSuit`).
    pub battle_suit_shader: QHandle,
    /// First-person / weapon Battle Suit overlay shader (`powerups/battleWeapon`).
    pub battle_weapon_shader: QHandle,
    /// Invisibility replacement shader (`powerups/invisibility`).
    pub invis_shader: QHandle,
    /// Regeneration pulse overlay shader (`powerups/regen`).
    pub regen_shader: QHandle,
}

impl CgEffectMedia {
    /// Register all core visual effect shaders through `renderer`.
    pub fn register(renderer: &mut impl RefExport) -> Self {
        Self {
            rocket_explosion: renderer.register_shader("rocketExplosion"),
            grenade_explosion: renderer.register_shader("grenadeExplosion"),
            plasma_explosion: renderer.register_shader("plasmaExplosion"),
            rail_explosion: renderer.register_shader("railExplosion"),
            bfg_explosion: renderer.register_shader("bfgExplosion"),
            bullet_explosion: renderer.register_shader("bulletExplosion"),
            rail_core: renderer.register_shader("railCore"),
            blood_explosion: renderer.register_shader("bloodExplosion"),
            blood_trail: renderer.register_shader("bloodTrail"),
            view_blood: renderer.register_shader("viewBloodBlend"),
            teleport_effect: renderer.register_shader("teleportEffect"),
            energy_mark: renderer.register_shader("gfx/damage/plasma_mrk"),
            quad_shader: renderer.register_shader("powerups/quad"),
            quad_weapon_shader: renderer.register_shader("powerups/quadWeapon"),
            battle_suit_shader: renderer.register_shader("powerups/battleSuit"),
            battle_weapon_shader: renderer.register_shader("powerups/battleWeapon"),
            invis_shader: renderer.register_shader("powerups/invisibility"),
            regen_shader: renderer.register_shader("powerups/regen"),
        }
    }
}

// ---------------------------------------------------------------------------
// Unified native CGame runtime orchestrator (`CgRuntime`)
// ---------------------------------------------------------------------------

/// Unified native Quake III Arena client-game runtime orchestrator
/// (`CG_Init` -> `CG_DrawActiveFrame` -> `CG_Shutdown`).
#[derive(Clone, Debug)]
pub struct CgRuntime {
    /// Snapshot queue, active/next snapshot window, interpolation state, and tracked entities.
    pub snapshots: SnapshotTimeline,
    /// 1024-entry configstring store with semantic change notifications.
    pub configstrings: ConfigStringTable,
    /// Client-side player movement prediction and error-decay state.
    pub predict: CgPredictState,
    /// View smoothing, bobbing, damage kick, and buffered announcer sound state.
    pub view: CgViewState,
    /// Pool of transient client-side visual effects (explosions, rail trails, smoke, fragments).
    pub local_entities: LocalEntityPool,
    /// Pool of persistent world-projected impact decal polygons.
    pub marks: MarkPolyPool,
    /// Registered 2D HUD and scoreboard shader handles.
    pub hud_media: CgHudMedia,
    /// 2D HUD panel toggles and crosshair configuration.
    pub hud_config: HudDrawConfig,
    /// Scoreboard state updated from `scores` server commands and `CS_PLAYERS`.
    pub scoreboard: ScoreboardData,
    /// 3D viewport, FOV, camera perspective, and walk-bob configuration.
    pub view_config: ViewConfig,
    /// Active center-screen notification banner set by `cp` commands.
    pub active_center_print: Option<CenterPrintBanner>,
    /// Active lower-left item pickup banner set by `EV_ITEM_PICKUP`.
    pub pickup_banner: Option<PickupBanner>,
    /// Whether the full scoreboard overlay is currently requested.
    pub score_visible: ScoreboardVisibility,
    /// Whether the runtime has been initialized and not yet shut down.
    pub initialized: bool,
    /// Prediction-error smoothing decay duration in milliseconds (`cg_errorDecay`).
    pub error_decay_ms: i32,
    /// Client-side `pmove` prediction toggle (`cg_nopredict`).
    pub prediction_mode: PredictionMode,
    /// Virtual 640x480 HUD projection mode (`Stretch` vs `PreserveAspect`).
    pub aspect_mode: AspectMode,
    /// Registered shaders for explosions, rail trails, bullet impacts, and blood blends.
    pub effect_media: CgEffectMedia,
    /// First-person view-weapon visibility and animation mode (`cg_drawGun`).
    pub draw_gun: DrawGunMode,
    /// First-person view-weapon manual offset `[cg_gunX, cg_gunY, cg_gunZ]`.
    pub gun_offset: [f32; 3],
    /// Whether persistent world impact mark polygons are rendered (`cg_marks`).
    pub marks_mode: MarksMode,
    view_weapons: [ViewWeaponHandles; NUM_VIEW_WEAPONS],
    view_weapon_anim: ViewWeaponAnimState,
    /// Registered model handles corresponding to `CS_MODELS + i` (`0..MAX_MODELS`).
    pub game_models: Vec<QHandle>,
    /// Lazily registered inline BSP brush submodel handles (`*1`, `*2`, ...).
    pub inline_models: Vec<QHandle>,
    /// Parsed `CS_SERVERINFO` match metadata (map name, gametype, frag/time/capture limits).
    pub server_info: ServerInfo,
    /// Match start timestamp in milliseconds (`CS_LEVEL_START_TIME`).
    pub level_start_time_ms: i32,
    /// Non-zero when match intermission is active (`CS_INTERMISSION`).
    pub intermission: i32,
    /// Leading or red team score (`CS_SCORES1` / `scores`).
    pub scores1: i32,
    /// Runner-up or blue team score (`CS_SCORES2` / `scores`).
    pub scores2: i32,
    /// Recent chat messages received from `chat` and `tchat` reliable server commands.
    pub chat_log: Vec<ChatMessage>,
    /// Recent console print strings received from `print` reliable server commands.
    pub console_prints: Vec<String>,
    /// Most recently constructed and rendered [`RefDef`].
    pub last_refdef: Option<RefDef>,
    /// Most recently predicted [`PlayerState`].
    pub last_predicted_ps: Option<PlayerState>,
    /// Dispatched [`CgameEffect`] values from the most recent frame.
    pub last_effects: Vec<CgameEffect>,
    /// Physics/bounce [`LocalEntityEvent`] values emitted during the most recent frame.
    pub last_local_events: Vec<LocalEntityEvent>,
    /// Number of `map_restart` reliable server commands processed since [`Self::init`].
    pub map_restart_count: usize,
    /// Smoothed frames-per-second estimate updated on each rendered frame.
    pub fps: i32,
    /// Highlighted weapon slot in the weapon selection bar (`0..10`).
    pub weapon_select: usize,
    /// Timestamp when the weapon selection bar was opened (`0` = inactive).
    pub weapon_select_time_ms: i32,
    /// Display name of the most recent attacker.
    pub attacker_name: String,
    /// Timestamp when damage from the most recent attacker was observed.
    pub attacker_time_ms: i32,
    client_infos: Vec<ClientPlayerInfo>,
    ps_transitions: PlayerFeedbackState,
    footstep_seed: i32,
    world_loaded_path: Option<String>,
    pending_model_registrations: Vec<usize>,
    pending_shader_remaps: Option<String>,
    pending_server_commands: Vec<String>,
    last_frame_time_ms: Option<i32>,
}

impl CgRuntime {
    /// Initialize a native Quake III Arena `CGame` runtime (`CG_Init`).
    ///
    /// Registers 2D HUD and effect shaders through `renderer` and initializes the
    /// snapshot timeline, configstring table, prediction/view states, local entity pool,
    /// and impact mark pool.
    #[must_use]
    pub fn init(config: CgRuntimeConfig, renderer: &mut impl RefExport) -> Self {
        let hud_media = CgHudMedia::register(renderer);
        let effect_media = CgEffectMedia::register(renderer);
        let fallback_hand = renderer.register_model(FALLBACK_HAND_MODEL);
        let mut view_weapons = [ViewWeaponHandles::default(); NUM_VIEW_WEAPONS];
        for spec in WEAPON_VISUAL_TABLE {
            if let Ok(wp_idx) = usize::try_from(spec.weapon_id)
                && let Some(slot) = view_weapons.get_mut(wp_idx)
            {
                let hand = renderer.register_model(spec.hand_model);
                slot.hand = if hand.is_valid() { hand } else { fallback_hand };
                slot.weapon = renderer.register_model(spec.weapon_model);
                slot.barrel = spec
                    .barrel_model
                    .map_or(QHandle::INVALID, |path| renderer.register_model(path));
                slot.flash = renderer.register_model(spec.flash_model);
                slot.flash_dlight_color = spec.flash_dlight_color;
            }
        }

        let mut local_entities = LocalEntityPool::new();
        local_entities.set_number_shaders(hud_media.numbers);
        local_entities.set_blood_trail_shader(effect_media.blood_trail);

        let mut marks = MarkPolyPool::new();
        if effect_media.energy_mark.is_valid() {
            marks.set_energy_mark_shader(effect_media.energy_mark);
        }

        let hud_config = HudDrawConfig {
            draw_2d: config.draw_2d,
            ..HudDrawConfig::default()
        };

        let view_config = ViewConfig {
            fov: config.fov,
            third_person: config.camera_mode,
            screen_width: config.screen_width.max(1),
            screen_height: config.screen_height.max(1),
            ..ViewConfig::default()
        };

        Self {
            snapshots: SnapshotTimeline::new(),
            configstrings: ConfigStringTable::new(),
            predict: CgPredictState::new(),
            view: CgViewState::new(),
            local_entities,
            marks,
            hud_media,
            hud_config,
            scoreboard: ScoreboardData::default(),
            view_config,
            active_center_print: None,
            pickup_banner: None,
            score_visible: ScoreboardVisibility::Hidden,
            initialized: true,
            error_decay_ms: config.error_decay_ms.max(0),
            prediction_mode: PredictionMode::Enabled,
            aspect_mode: AspectMode::Stretch,
            effect_media,
            draw_gun: DrawGunMode::Normal,
            gun_offset: [0.0; 3],
            marks_mode: MarksMode::Enabled,
            view_weapons,
            view_weapon_anim: ViewWeaponAnimState::default(),
            game_models: vec![QHandle::INVALID; MAX_MODELS],
            inline_models: Vec::new(),
            server_info: ServerInfo::default(),
            level_start_time_ms: 0,
            intermission: 0,
            scores1: 0,
            scores2: SCORE_NOT_PRESENT,
            chat_log: Vec::new(),
            console_prints: Vec::new(),
            last_refdef: None,
            last_predicted_ps: None,
            last_effects: Vec::new(),
            last_local_events: Vec::new(),
            map_restart_count: 0,
            fps: 0,
            weapon_select: 0,
            weapon_select_time_ms: 0,
            attacker_name: String::new(),
            attacker_time_ms: 0,
            client_infos: vec![ClientPlayerInfo::default(); MAX_CLIENTS],
            ps_transitions: PlayerFeedbackState::new(),
            footstep_seed: 0,
            world_loaded_path: None,
            pending_model_registrations: Vec::new(),
            pending_shader_remaps: None,
            pending_server_commands: Vec::new(),
            last_frame_time_ms: None,
        }
    }

    /// Returns whether the runtime is initialized and ready to process frames.
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Show or hide the full scoreboard overlay (`+scores` / `-scores`).
    pub const fn set_scoreboard_visibility(&mut self, visibility: ScoreboardVisibility) {
        self.score_visible = visibility;
    }

    /// Enable or disable 2D HUD and scoreboard rendering (`cg_draw2D`).
    pub const fn set_hud_draw_2d(&mut self, toggle: HudToggle) {
        self.hud_config.draw_2d = toggle;
    }

    /// Switch between first-person and third-person camera perspectives (`cg_thirdPerson`).
    pub const fn set_camera_mode(&mut self, mode: CameraMode) {
        self.view_config.third_person = mode;
    }

    /// Update base horizontal field of view in degrees (`cg_fov`), clamping finite values to
    /// [`MIN_FOV`]..=[`MAX_FOV`].
    pub const fn set_fov(&mut self, fov: f32) {
        if fov.is_finite() {
            self.view_config.fov = fov.clamp(MIN_FOV, MAX_FOV);
        }
    }

    /// Set the first-person view-weapon display mode (`cg_drawGun`).
    pub const fn set_draw_gun(&mut self, mode: DrawGunMode) {
        self.draw_gun = mode;
    }

    /// Set the first-person view-weapon manual offset `[cg_gunX, cg_gunY, cg_gunZ]`.
    pub const fn set_gun_offset(&mut self, offset: [f32; 3]) {
        self.gun_offset = offset;
    }

    /// Enable or disable persistent world impact mark rendering (`cg_marks`).
    pub const fn set_marks_mode(&mut self, mode: MarksMode) {
        self.marks_mode = mode;
    }

    /// Select the virtual 640x480 HUD projection mode (`Stretch` vs `PreserveAspect`).
    pub const fn set_aspect_mode(&mut self, mode: AspectMode) {
        self.aspect_mode = mode;
    }

    /// Update the FOV zoom transition state (`+zoom` / `-zoom`).
    pub const fn set_zoom_state(&mut self, zoom: ZoomState) {
        self.view_config.zoom_state = zoom;
    }

    /// Update prediction-error smoothing decay window in milliseconds (`cg_errordecay`).
    pub const fn set_error_decay_ms(&mut self, error_decay_ms: i32) {
        self.error_decay_ms = if error_decay_ms < 0 {
            0
        } else {
            error_decay_ms
        };
    }

    /// Enable or disable client-side `pmove` prediction (`cg_nopredict`).
    pub const fn set_prediction_mode(&mut self, mode: PredictionMode) {
        self.prediction_mode = mode;
    }

    /// Highlight a weapon slot in the weapon selection HUD bar at `now_ms`.
    pub const fn select_weapon(&mut self, weapon_slot: usize, now_ms: i32) {
        self.weapon_select = weapon_slot;
        self.weapon_select_time_ms = now_ms;
    }

    /// Look up cached display name and team for `client_num` (`0..MAX_CLIENTS`).
    #[must_use]
    pub fn client_info(&self, client_num: usize) -> Option<&ClientPlayerInfo> {
        self.client_infos.get(client_num)
    }

    /// Ingest a packed [`CgameGameState`] (from [`ClientMessageParser::game_state`] or
    /// server handshake) into [`ConfigStringTable`] and refresh match metadata.
    ///
    /// World BSP loading, `CS_MODELS` registration, and `CS_SHADERSTATE` remapping are
    /// queued and applied automatically on the next [`Self::draw_active_frame`] call.
    pub fn ingest_gamestate(&mut self, gamestate: &CgameGameState) {
        self.configstrings = ConfigStringTable::from_game_state(gamestate);
        self.ps_transitions = PlayerFeedbackState::new();
        self.view_weapon_anim = ViewWeaponAnimState::default();
        self.last_predicted_ps = None;
        self.refresh_from_configstrings();
    }

    /// Enqueue a parsed [`CgameSnapshot`] into [`SnapshotTimeline`].
    pub fn ingest_parsed_snapshot(&mut self, snap: CgameSnapshot) {
        self.snapshots.push_snapshot(CgSnapshot::from(snap));
    }

    /// Enqueue a [`CgameSnapshot`] together with its reliable server command strings.
    pub fn ingest_parsed_snapshot_with_commands(
        &mut self,
        snap: CgameSnapshot,
        server_commands: Vec<String>,
    ) {
        let mut cg_snap = CgSnapshot::from(snap);
        cg_snap.server_commands = server_commands;
        self.snapshots.push_snapshot(cg_snap);
    }

    /// Enqueue a native [`CgSnapshot`] directly into [`SnapshotTimeline`].
    pub fn ingest_snapshot(&mut self, snap: CgSnapshot) {
        self.snapshots.push_snapshot(snap);
    }

    /// Bridge a [`ClientMessageParser::parse_server_message`] [`ParseOutcome`] directly
    /// into this runtime's [`ConfigStringTable`] and [`SnapshotTimeline`].
    pub fn ingest_parse_outcome(&mut self, parser: &ClientMessageParser, outcome: &ParseOutcome) {
        if outcome.received_gamestate {
            self.ingest_gamestate(&parser.game_state);
        }

        let cmds: Vec<String> = outcome
            .server_commands
            .iter()
            .map(|(_, text)| text.clone())
            .collect();

        if let Some(parsed) = &outcome.snapshot {
            self.snapshots
                .push_snapshot(CgSnapshot::from_parsed(parsed, 0, cmds));
        } else if !cmds.is_empty() {
            self.pending_server_commands.extend(cmds);
        }
    }

    /// Queue a standalone reliable server command string (`cs`, `scores`, `cp`, `chat`,
    /// `tchat`, `print`, `map_restart`, `loaddefered`) to execute on the next frame.
    pub fn queue_server_command(&mut self, command: impl Into<String>) {
        self.pending_server_commands.push(command.into());
    }

    /// Execute one complete native `CGame` frame (`CG_DrawActiveFrame`):
    ///
    /// 1. Synchronizes any pending gamestate world map, model handles, and shader remaps
    ///    with `renderer`.
    /// 2. Advances [`SnapshotTimeline::process_snapshots`] to `render_time_ms`.
    /// 3. Parses and dispatches reliable server commands (`cs`, `scores`, `cp`, `chat`,
    ///    `tchat`, `print`, `map_restart`).
    /// 4. Dispatches deduplicated entity events via [`dispatch_entity_event`], spawning
    ///    explosions, rail trails, bullet impacts, and teleport flashes into
    ///    [`LocalEntityPool`] and updating item pickup HUD banners.
    /// 5. Runs client-side player-state prediction via [`CgPredictState`] and builds the
    ///    3D [`RefDef`] via [`calc_view_values`].
    /// 6. Clears the scene, submits interpolated snapshot entities, damage blend sprites,
    ///    [`LocalEntityPool::add_local_entities`], and [`MarkPolyPool::add_marks`], then
    ///    invokes [`RefExport::render_scene`].
    /// 7. Renders the 2D HUD via [`draw_2d`] and, when active, the scoreboard via
    ///    [`draw_scoreboard`].
    pub fn draw_active_frame<R: RefExport, P: PmovePredictor>(
        &mut self,
        render_time_ms: i32,
        usercmds: &[UserCmd],
        clip: Option<&ClipMap>,
        predictor: &mut P,
        renderer: &mut R,
    ) -> CgFrameReport {
        if !self.initialized {
            return CgFrameReport {
                render_time_ms,
                ..CgFrameReport::default()
            };
        }

        self.sync_renderer_assets(renderer);

        let step = self.snapshots.process_snapshots(render_time_ms);
        let effective_time = self.snapshots.time;
        if step.teleported {
            self.predict.mark_teleport();
        }
        let (server_commands_processed, dispatched_entity_events) = self
            .process_step_commands_and_events(
                step.server_commands,
                &step.new_events,
                effective_time,
                renderer,
            );

        let Some(cur_snap) = self.snapshots.snap.clone() else {
            return CgFrameReport {
                render_time_ms: effective_time,
                snapshots_transitioned: step.transitioned_count,
                local_events_count: dispatched_entity_events,
                server_commands_processed,
                ..CgFrameReport::default()
            };
        };

        if !cur_snap.is_active() {
            renderer.clear_scene();
            return CgFrameReport {
                render_time_ms: effective_time,
                snapshots_transitioned: step.transitioned_count,
                local_events_count: dispatched_entity_events,
                server_commands_processed,
                ..CgFrameReport::default()
            };
        }

        let solid_entities = self.collect_solid_entities(&cur_snap, effective_time);
        let collision_world = CgCollisionWorld::new(clip, &solid_entities);

        let (predicted_ps, error_offset) = self.resolve_predicted_player_state(
            &cur_snap,
            usercmds,
            effective_time,
            clip,
            predictor,
        );

        let predicted_events_dispatched = self.transition_predicted_player_state(
            &cur_snap,
            &predicted_ps,
            &step.new_events,
            effective_time,
        );

        let mut effective_view_config = self.view_config;
        effective_view_config.third_person =
            effective_camera_mode(self.view_config.third_person, &predicted_ps);

        let mut view_values = calc_view_values(
            &mut self.view,
            &predicted_ps,
            &effective_view_config,
            &collision_world,
            error_offset,
            effective_time,
            StereoFrame::Center,
        );
        view_values.refdef.areamask = cur_snap.areamask;

        self.maybe_emit_powerup_wearoff(&predicted_ps, effective_time);
        self.update_frame_timing(effective_time);
        self.local_entities
            .set_view_origin(view_values.refdef.vieworg);

        let (entities_submitted, marks_drawn, local_ent_events) = self.render_3d_scene(
            &cur_snap,
            &predicted_ps,
            effective_view_config.third_person,
            &view_values.refdef,
            effective_time,
            clip,
            renderer,
        );

        let local_events_count = dispatched_entity_events
            .saturating_add(predicted_events_dispatched)
            .saturating_add(local_ent_events.len());
        self.last_local_events = local_ent_events;
        self.last_refdef = Some(view_values.refdef);
        self.last_predicted_ps = Some(predicted_ps);

        let hud_stats = self.render_2d_hud(&predicted_ps, effective_time, renderer);

        CgFrameReport {
            render_time_ms: effective_time,
            snapshots_transitioned: step.transitioned_count,
            entities_submitted,
            local_events_count,
            marks_drawn,
            hud_stats,
            server_commands_processed,
        }
    }

    fn apply_view_transition(
        &mut self,
        cur_snap: &CgSnapshot,
        predicted_ps: &PlayerState,
        effective_time: i32,
    ) {
        let prev_damage_event = self.view.last_predicted_ps.map(|ps| ps.damage_event);
        let pre_axis = angles_to_axis(&predicted_ps.viewangles);
        let step_smoothing = self.step_smoothing_mode(cur_snap);
        self.view.transition_player_state_with_mode(
            effective_time,
            predicted_ps,
            &pre_axis,
            step_smoothing,
        );
        self.view.client_frame = self.view.client_frame.wrapping_add(1);

        if prev_damage_event.is_some_and(|prev| prev != predicted_ps.damage_event)
            && predicted_ps.damage_count > 0
        {
            self.record_attacker_from_ps(predicted_ps, effective_time);
        }
    }

    const fn step_smoothing_mode(&self, cur_snap: &CgSnapshot) -> StepSmoothingMode {
        if (cur_snap.ps.pm_flags & PMF_FOLLOW) != 0
            || matches!(self.prediction_mode, PredictionMode::Disabled)
        {
            StepSmoothingMode::Disabled
        } else {
            StepSmoothingMode::Enabled
        }
    }

    fn resolve_predicted_player_state<P: PmovePredictor>(
        &mut self,
        cur_snap: &CgSnapshot,
        usercmds: &[UserCmd],
        effective_time: i32,
        clip: Option<&ClipMap>,
        predictor: &mut P,
    ) -> (PlayerState, [f32; 3]) {
        if (cur_snap.ps.pm_flags & PMF_FOLLOW) != 0 {
            let next_ps = self.snapshots.next_snap.as_ref().map(|s| &s.ps);
            let next_time = self
                .snapshots
                .next_snap
                .as_ref()
                .map_or(cur_snap.server_time, |s| s.server_time);
            let ps = self.predict.interpolate_player_state(
                &cur_snap.ps,
                cur_snap.server_time,
                next_ps,
                next_time,
                effective_time,
                InterpolateAngleMode::Interpolate,
            );
            return (ps, [0.0; 3]);
        }

        if self.prediction_mode == PredictionMode::Disabled {
            let next_ps = self.snapshots.next_snap.as_ref().map(|s| &s.ps);
            let next_time = self
                .snapshots
                .next_snap
                .as_ref()
                .map_or(cur_snap.server_time, |s| s.server_time);
            let angle_mode = usercmds.last().copied().map_or(
                InterpolateAngleMode::Interpolate,
                InterpolateAngleMode::GrabLatestCmd,
            );
            let ps = self.predict.interpolate_player_state(
                &cur_snap.ps,
                cur_snap.server_time,
                next_ps,
                next_time,
                effective_time,
                angle_mode,
            );
            return (ps, [0.0; 3]);
        }

        let error_decay_f32 = i32_to_f32(self.error_decay_ms.max(0));
        // Match authentic `CG_PredictPlayerState`: predict from `nextSnap->ps` when
        // available and not teleporting so local prediction starts from the freshest
        // authoritative state while remote entities interpolate between `snap` and `nextSnap`.
        let base_ps = match self.snapshots.next_snap.as_ref() {
            Some(next)
                if !self.snapshots.next_frame_teleport && !self.snapshots.this_frame_teleport =>
            {
                &next.ps
            }
            _ => &cur_snap.ps,
        };
        let predicted = self.predict.predict_player_state_with_map(
            base_ps,
            usercmds,
            effective_time,
            error_decay_f32,
            clip,
            predictor,
        );
        (predicted.ps, predicted.error_offset)
    }

    fn process_step_commands_and_events<R: RefExport>(
        &mut self,
        step_commands: Vec<String>,
        new_events: &[(i32, i32, i32)],
        effective_time: i32,
        renderer: &mut R,
    ) -> (usize, usize) {
        let mut queued_cmds = std::mem::take(&mut self.pending_server_commands);
        queued_cmds.extend(step_commands);

        let local_client_num = self.snapshots.snap.as_ref().map(|s| s.ps.client_num);
        let mut server_commands_processed = 0_usize;
        for raw_cmd in &queued_cmds {
            self.dispatch_server_command(raw_cmd, effective_time, local_client_num, renderer);
            server_commands_processed += 1;
        }

        self.last_effects.clear();
        for &(entity_num, event, event_parm) in new_events {
            self.handle_entity_event(
                entity_num,
                event,
                event_parm,
                effective_time,
                local_client_num,
            );
        }

        (server_commands_processed, new_events.len())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal 3D scene submission helper threading snapshot, view, time, clipmap, and renderer"
    )]
    fn render_3d_scene<R: RefExport>(
        &mut self,
        cur_snap: &CgSnapshot,
        predicted_ps: &PlayerState,
        camera_mode: CameraMode,
        refdef: &RefDef,
        effective_time: i32,
        clip: Option<&ClipMap>,
        renderer: &mut R,
    ) -> (usize, usize, Vec<LocalEntityEvent>) {
        let mut counting = CountingRefExport::new(renderer);
        counting.clear_scene();

        self.add_packet_entities(
            cur_snap,
            predicted_ps,
            camera_mode,
            effective_time,
            &mut counting,
        );

        // Emit authentic local player Quad Damage blue dynamic light (`CG_PlayerPowerups`).
        if let Ok(quad_idx) = usize::try_from(PW_QUAD)
            && predicted_ps.powerups.get(quad_idx).copied().unwrap_or(0) > effective_time
        {
            counting.add_light_to_scene(
                predicted_ps.origin,
                quad_dlight_intensity(effective_time),
                [0.2, 0.2, 1.0],
            );
        }

        if camera_mode == CameraMode::FirstPerson {
            self.add_view_weapon(predicted_ps, refdef, effective_time, &mut counting);
            if let Some(blend_entity) = build_damage_blend_entity(
                &self.view,
                refdef,
                effective_time,
                self.effect_media.view_blood,
            ) {
                counting.add_ref_entity_to_scene(&blend_entity);
            }
        }

        let local_ent_events =
            self.local_entities
                .add_local_entities(effective_time, clip, &mut counting);
        let marks_drawn = if self.marks_mode == MarksMode::Enabled {
            self.marks.add_marks(effective_time, &mut counting)
        } else {
            0
        };

        counting.render_scene(refdef);
        (counting.entities_submitted, marks_drawn, local_ent_events)
    }

    fn render_2d_hud<R: RefExport>(
        &mut self,
        predicted_ps: &PlayerState,
        effective_time: i32,
        renderer: &mut R,
    ) -> HudDrawStats {
        let scale = ScreenScale::new(
            i32_to_f32(self.view_config.screen_width),
            i32_to_f32(self.view_config.screen_height),
            self.aspect_mode,
        );
        let hud_data = self.build_player_hud_data(predicted_ps, effective_time);
        let mut hud_stats = draw_2d(
            renderer,
            &scale,
            &self.hud_media,
            &self.hud_config,
            &hud_data,
        );

        let show_scoreboard = self.hud_config.draw_2d == HudToggle::Enabled
            && (self.score_visible == ScoreboardVisibility::Visible
                || self.intermission != 0
                || predicted_ps.pm_type == PM_INTERMISSION
                || predicted_ps.pm_type == PM_SPINTERMISSION);
        if show_scoreboard {
            self.scoreboard.now_ms = effective_time;
            let sb_stats = draw_scoreboard(renderer, &scale, &self.hud_media, &self.scoreboard);
            hud_stats.accumulate(sb_stats);
        }
        hud_stats
    }

    /// Shut down the runtime, clearing transient local entity/mark pools and banners
    /// (`CG_Shutdown`).
    pub fn shutdown(&mut self) {
        self.local_entities.clear();
        self.marks.clear();
        self.active_center_print = None;
        self.pickup_banner = None;
        self.score_visible = ScoreboardVisibility::Hidden;
        self.pending_server_commands.clear();
        self.pending_model_registrations.clear();
        self.pending_shader_remaps = None;
        self.last_effects.clear();
        self.last_local_events.clear();
        self.ps_transitions = PlayerFeedbackState::new();
        self.view_weapon_anim = ViewWeaponAnimState::default();
        self.last_predicted_ps = None;
        self.initialized = false;
    }

    // -----------------------------------------------------------------------
    // Internal gamestate / asset / command / entity orchestration
    // -----------------------------------------------------------------------

    fn refresh_from_configstrings(&mut self) {
        self.server_info = self.configstrings.server_info();
        self.apply_server_info();

        self.level_start_time_ms = self
            .configstrings
            .get(CS_LEVEL_START_TIME)
            .map_or(0, parse_c_int);
        self.intermission = self
            .configstrings
            .get(CS_INTERMISSION)
            .map_or(0, parse_c_int);

        if let Some(s1) = self.configstrings.get(CS_SCORES1)
            && !s1.is_empty()
        {
            self.scores1 = parse_c_int(s1);
            self.scoreboard.team_scores[0] = self.scores1;
        }
        if let Some(s2) = self.configstrings.get(CS_SCORES2)
            && !s2.is_empty()
        {
            self.scores2 = parse_c_int(s2);
            self.scoreboard.team_scores[1] = self.scores2;
        }

        for client_num in 0..MAX_CLIENTS {
            let info = self
                .configstrings
                .get(CS_PLAYERS + client_num)
                .unwrap_or("");
            update_client_info_slot(&mut self.client_infos, client_num, info);
        }

        self.game_models.fill(QHandle::INVALID);
        self.inline_models.clear();
        self.pending_model_registrations.clear();
        for model_idx in 1..MAX_MODELS {
            if let Some(path) = self.configstrings.get(CS_MODELS + model_idx)
                && !path.is_empty()
            {
                self.pending_model_registrations.push(model_idx);
            }
        }

        if let Some(shader_state) = self.configstrings.get(CS_SHADERSTATE)
            && !shader_state.is_empty()
        {
            self.pending_shader_remaps = Some(shader_state.to_owned());
        } else {
            self.pending_shader_remaps = None;
        }

        self.world_loaded_path = None;
    }

    fn apply_server_info(&mut self) {
        self.view_config.fixed_fov = if (self.server_info.dmflags & DF_FIXED_FOV) != 0 {
            FixedFovMode::Fixed90
        } else {
            FixedFovMode::UserSelectable
        };
        self.scoreboard.gametype = game_type_from_i32(self.server_info.gametype);
        self.scoreboard.frag_limit = self.server_info.fraglimit;
        self.scoreboard.capture_limit = self.server_info.capturelimit;
        self.scoreboard.time_limit = self.server_info.timelimit;
    }

    fn sync_renderer_assets(&mut self, renderer: &mut impl RefExport) {
        if !self.server_info.map_path.is_empty()
            && self.world_loaded_path.as_deref() != Some(self.server_info.map_path.as_str())
        {
            renderer.load_world(&self.server_info.map_path);
            self.world_loaded_path = Some(self.server_info.map_path.clone());
        }

        if !self.pending_model_registrations.is_empty() {
            let pending = std::mem::take(&mut self.pending_model_registrations);
            for model_idx in pending {
                if let Some(path) = self.configstrings.get(CS_MODELS + model_idx)
                    && !path.is_empty()
                {
                    let handle = renderer.register_model(path);
                    if let Some(slot) = self.game_models.get_mut(model_idx) {
                        *slot = handle;
                    }
                }
            }
        }

        if let Some(remaps) = self.pending_shader_remaps.take() {
            apply_shader_state(&remaps, renderer);
        }
    }

    fn dispatch_server_command(
        &mut self,
        raw_cmd: &str,
        effective_time: i32,
        local_client_num: Option<i32>,
        renderer: &mut impl RefExport,
    ) {
        match parse_server_command(raw_cmd) {
            ServerCmdEvent::ConfigString { index, value } => {
                let change = self.configstrings.update(index, value);
                self.handle_configstring_change(change, renderer);
            }
            ServerCmdEvent::Scores {
                score1,
                score2,
                rows,
                ..
            } => {
                self.scores1 = score1;
                self.scores2 = score2;
                self.scoreboard.team_scores = [score1, score2];
                self.scoreboard.now_ms = effective_time;
                self.scoreboard.entries = rows
                    .iter()
                    .map(|row| {
                        let client_idx = usize::try_from(row.client).unwrap_or(0);
                        let cached = self.client_infos.get(client_idx);
                        let name = cached.filter(|info| !info.name.is_empty()).map_or_else(
                            || format!("Player{client_idx}"),
                            |info| info.name.clone(),
                        );
                        let team = cached.map_or(Team::Free, |info| info.team);
                        ScoreEntry {
                            client_num: client_idx,
                            name,
                            score: row.score,
                            ping: row.ping,
                            time_min: row.time,
                            team,
                            is_local_player: local_client_num.is_some_and(|c| c == row.client),
                            is_ready: (row.score_flags & 1) != 0,
                            is_spectator: matches!(team, Team::Spectator),
                        }
                    })
                    .collect();
            }
            ServerCmdEvent::CenterPrint(text) => {
                self.active_center_print = Some(CenterPrintBanner {
                    text,
                    start_time_ms: effective_time,
                });
            }
            ServerCmdEvent::Chat { text, team } => {
                if self.chat_log.len() >= MAX_CHAT_HISTORY {
                    let _ = self.chat_log.remove(0);
                }
                self.chat_log.push(ChatMessage {
                    text,
                    channel: team,
                    received_time_ms: effective_time,
                });
            }
            ServerCmdEvent::Print(text) => {
                if self.console_prints.len() >= MAX_PRINT_HISTORY {
                    let _ = self.console_prints.remove(0);
                }
                self.console_prints.push(text);
            }
            ServerCmdEvent::MapRestart => {
                self.map_restart_count = self.map_restart_count.saturating_add(1);
                self.local_entities.clear();
                self.marks.clear();
                self.active_center_print = None;
                self.pickup_banner = None;
                self.intermission = 0;
                self.view.reset_transitions();
                self.view_weapon_anim = ViewWeaponAnimState::default();
                self.predict.mark_teleport();
                self.snapshots.next_frame_teleport = true;
            }
            ServerCmdEvent::LoadDeferred | ServerCmdEvent::Unknown(_) => {}
        }
    }

    fn handle_configstring_change(
        &mut self,
        change: ConfigStringChange,
        renderer: &mut impl RefExport,
    ) {
        match change {
            ConfigStringChange::ServerInfo { parsed, .. } => {
                let map_changed = !parsed.map_path.is_empty()
                    && self.world_loaded_path.as_deref() != Some(parsed.map_path.as_str());
                self.server_info = parsed;
                self.apply_server_info();
                if map_changed {
                    renderer.load_world(&self.server_info.map_path);
                    self.world_loaded_path = Some(self.server_info.map_path.clone());
                }
            }
            ConfigStringChange::LevelStartTime(time_ms) => {
                self.level_start_time_ms = time_ms;
            }
            ConfigStringChange::Scores1(score) => {
                self.scores1 = score;
                self.scoreboard.team_scores[0] = score;
            }
            ConfigStringChange::Scores2(score) => {
                self.scores2 = score;
                self.scoreboard.team_scores[1] = score;
            }
            ConfigStringChange::Intermission(val) => {
                self.intermission = val;
            }
            ConfigStringChange::Model { model_index, path } => {
                let handle = if path.is_empty() {
                    QHandle::INVALID
                } else {
                    renderer.register_model(&path)
                };
                if let Some(slot) = self.game_models.get_mut(model_index) {
                    *slot = handle;
                }
            }
            ConfigStringChange::PlayerInfo { client_num, info } => {
                update_client_info_slot(&mut self.client_infos, client_num, &info);
            }
            ConfigStringChange::ShaderState(state) => {
                apply_shader_state(&state, renderer);
            }
            ConfigStringChange::OutOfRange { .. }
            | ConfigStringChange::Unchanged { .. }
            | ConfigStringChange::SystemInfo(_)
            | ConfigStringChange::Music(_)
            | ConfigStringChange::Warmup(_)
            | ConfigStringChange::FlagStatus { .. }
            | ConfigStringChange::Sound { .. }
            | ConfigStringChange::Other { .. } => {}
        }
    }

    fn handle_entity_event(
        &mut self,
        entity_num: i32,
        event: i32,
        event_parm: i32,
        effective_time: i32,
        local_client_num: Option<i32>,
    ) {
        let entity_idx = usize::try_from(entity_num).ok();
        let snap_time = self
            .snapshots
            .snap
            .as_ref()
            .map_or(effective_time, |s| s.server_time);
        let next_snap_time = self.snapshots.next_snap.as_ref().map(|s| s.server_time);
        let (origin, old_origin, weapon, ent_powerups) = entity_idx
            .and_then(|idx| self.snapshots.entity(idx))
            .map_or(([0.0; 3], [0.0; 3], 0, 0), |cent| {
                let pos = evaluate_entity_origin(
                    cent,
                    snap_time,
                    next_snap_time,
                    self.snapshots.frame_interpolation,
                    effective_time,
                );
                (
                    pos,
                    cent.current_state.origin2,
                    cent.current_state.weapon,
                    cent.current_state.powerups,
                )
            });

        let dir_byte = u8::try_from(event_parm & 0xff).unwrap_or(0);
        let effective_parm = self.footstep_variant_parm(event, event_parm);
        let effects = dispatch_entity_event(
            event,
            effective_parm,
            origin,
            old_origin,
            dir_byte,
            weapon,
            entity_num,
        );

        if event == EV_FIRE_WEAPON {
            if local_client_num == Some(entity_num) {
                self.view_weapon_anim.record_fire(weapon, effective_time);
            }
            let local_has_quad = local_client_num == Some(entity_num)
                && self.snapshots.snap.as_ref().is_some_and(|s| {
                    usize::try_from(PW_QUAD).is_ok_and(|idx| {
                        s.ps.powerups.get(idx).copied().unwrap_or(0) > effective_time
                    })
                });
            if (ent_powerups & (1_i32 << PW_QUAD)) != 0 || local_has_quad {
                self.last_effects.push(CgameEffect::PlaySound {
                    path: "sound/items/damage3.wav",
                    origin,
                    entity_num,
                });
            }
        }

        for effect in effects {
            self.apply_cgame_effect(&effect, entity_num, effective_time, local_client_num);
            self.last_effects.push(effect);
        }
    }

    fn transition_predicted_player_state(
        &mut self,
        cur_snap: &CgSnapshot,
        predicted_ps: &PlayerState,
        step_events: &[(i32, i32, i32)],
        effective_time: i32,
    ) -> usize {
        let old_ps = self.last_predicted_ps.unwrap_or(cur_snap.ps);
        let ps_transition =
            self.ps_transitions
                .transition_player_state(&old_ps, predicted_ps, effective_time);
        let mut dispatched = 0_usize;
        for ps_ev in &ps_transition.events {
            let already_dispatched = step_events.iter().any(|&(ent_num, raw_ev, _)| {
                ent_num == predicted_ps.client_num && (raw_ev & !EV_EVENT_BITS) == ps_ev.event
            });
            if !already_dispatched {
                self.handle_predicted_player_event(
                    predicted_ps,
                    ps_ev.event,
                    ps_ev.parm,
                    effective_time,
                );
                dispatched += 1;
            }
        }

        for &sound in &ps_transition.sounds {
            if matches!(sound, FeedbackSound::HitBeep | FeedbackSound::HitTeam) {
                self.last_effects.push(CgameEffect::PlaySound {
                    path: sound.sound_path(),
                    origin: predicted_ps.origin,
                    entity_num: predicted_ps.client_num,
                });
                dispatched += 1;
            }
        }

        self.apply_view_transition(cur_snap, predicted_ps, effective_time);

        dispatched
    }

    fn handle_predicted_player_event(
        &mut self,
        predicted_ps: &PlayerState,
        event: i32,
        event_parm: i32,
        effective_time: i32,
    ) {
        let entity_num = predicted_ps.client_num;
        let origin = predicted_ps.origin;
        let dir_byte = u8::try_from(event_parm & 0xff).unwrap_or(0);
        let effective_parm = self.footstep_variant_parm(event, event_parm);
        let effects = dispatch_entity_event(
            event,
            effective_parm,
            origin,
            [0.0; 3],
            dir_byte,
            predicted_ps.weapon,
            entity_num,
        );

        if (event & !EV_EVENT_BITS) == EV_FIRE_WEAPON {
            self.view_weapon_anim
                .record_fire(predicted_ps.weapon, effective_time);
            if usize::try_from(PW_QUAD).is_ok_and(|idx| {
                predicted_ps.powerups.get(idx).copied().unwrap_or(0) > effective_time
            }) {
                self.last_effects.push(CgameEffect::PlaySound {
                    path: "sound/items/damage3.wav",
                    origin,
                    entity_num,
                });
            }
        }

        for effect in effects {
            self.apply_cgame_effect(&effect, entity_num, effective_time, Some(entity_num));
            self.last_effects.push(effect);
        }
    }

    fn footstep_variant_parm(&mut self, event: i32, event_parm: i32) -> i32 {
        let base_event = event & !EV_EVENT_BITS;
        if event_parm == 0
            && matches!(
                base_event,
                EV_FOOTSTEP | EV_FOOTSTEP_METAL | EV_FOOTSPLASH | EV_FOOTWADE | EV_SWIM
            )
        {
            let seed = self.footstep_seed;
            self.footstep_seed = self.footstep_seed.wrapping_add(1);
            seed
        } else {
            event_parm
        }
    }

    fn apply_cgame_effect(
        &mut self,
        effect: &CgameEffect,
        entity_num: i32,
        effective_time: i32,
        local_client_num: Option<i32>,
    ) {
        match effect {
            CgameEffect::SpawnExplosion {
                origin,
                normal,
                weapon,
            } => {
                let (shader, duration_ms, light, light_color) =
                    self.explosion_style_for_weapon(*weapon);
                let _ = self.local_entities.spawn_explosion(&ExplosionParams {
                    now_ms: effective_time,
                    origin: *origin,
                    dir: *normal,
                    model: QHandle::INVALID,
                    shader,
                    duration_ms,
                    kind: ExplosionKind::Sprite,
                    light,
                    light_color,
                });
            }
            CgameEffect::SpawnRailTrail { start, end } => {
                let _ = self.local_entities.spawn_rail_trail_fade(
                    effective_time,
                    *start,
                    *end,
                    [0.4, 0.7, 1.0, 1.0],
                    400,
                    self.effect_media.rail_core,
                );
            }
            CgameEffect::SpawnBulletImpact {
                origin,
                normal,
                flesh,
            } => {
                if *flesh {
                    let _ = self.local_entities.spawn_smoke_puff(&SmokePuffParams {
                        start_time: effective_time,
                        origin: *origin,
                        velocity: [normal[0] * 30.0, normal[1] * 30.0, normal[2] * 30.0],
                        radius: 12.0,
                        color: [1.0, 0.1, 0.1, 1.0],
                        duration_ms: 400,
                        fade_in_time: 0,
                        flags: LocalEntityFlags::NONE,
                        shader: self.effect_media.blood_explosion,
                    });
                } else {
                    let _ = self.local_entities.spawn_explosion(&ExplosionParams {
                        now_ms: effective_time,
                        origin: *origin,
                        dir: *normal,
                        model: QHandle::INVALID,
                        shader: self.effect_media.bullet_explosion,
                        duration_ms: 300,
                        kind: ExplosionKind::Sprite,
                        light: 80.0,
                        light_color: [1.0, 0.9, 0.6],
                    });
                }
            }
            CgameEffect::SpawnTeleportEffect { origin } => {
                let _ = self.local_entities.spawn_explosion(&ExplosionParams {
                    now_ms: effective_time,
                    origin: *origin,
                    dir: [0.0, 0.0, 1.0],
                    model: QHandle::INVALID,
                    shader: self.effect_media.teleport_effect,
                    duration_ms: 600,
                    kind: ExplosionKind::Sprite,
                    light: 200.0,
                    light_color: [0.6, 0.8, 1.0],
                });
            }
            CgameEffect::TriggerPickup { item_index } => {
                if local_client_num.is_none_or(|local| local == entity_num) {
                    self.pickup_banner = Some(PickupBanner {
                        item_index: *item_index,
                        name: item_display_name(*item_index).to_owned(),
                        icon: item_pickup_icon(&self.hud_media, *item_index),
                        start_time_ms: effective_time,
                    });
                }
            }
            CgameEffect::PlaySound { .. }
            | CgameEffect::TriggerPain { .. }
            | CgameEffect::TriggerDeath { .. } => {}
        }
    }

    const fn explosion_style_for_weapon(&self, weapon: i32) -> (QHandle, i32, f32, [f32; 3]) {
        match weapon {
            WP_ROCKET_LAUNCHER => (
                self.effect_media.rocket_explosion,
                600,
                300.0,
                [1.0, 0.75, 0.0],
            ),
            WP_GRENADE_LAUNCHER => (
                self.effect_media.grenade_explosion,
                600,
                300.0,
                [1.0, 0.75, 0.0],
            ),
            WP_PLASMAGUN => (
                self.effect_media.plasma_explosion,
                400,
                150.0,
                [0.6, 0.6, 1.0],
            ),
            WP_RAILGUN => (
                self.effect_media.rail_explosion,
                500,
                200.0,
                [0.5, 0.8, 1.0],
            ),
            WP_BFG => (self.effect_media.bfg_explosion, 700, 350.0, [0.3, 1.0, 0.3]),
            _ => (
                self.effect_media.rocket_explosion,
                500,
                200.0,
                [1.0, 0.75, 0.0],
            ),
        }
    }

    fn collect_solid_entities(&self, snap: &CgSnapshot, time_ms: i32) -> Vec<SolidEntity> {
        let next_snap_time = self.snapshots.next_snap.as_ref().map(|s| s.server_time);
        let frac = self.snapshots.frame_interpolation;
        let mut solids = Vec::new();
        for es in &snap.entities {
            let Some(mut solid) = SolidEntity::from_entity_state(es) else {
                continue;
            };
            if let Ok(idx) = usize::try_from(es.number)
                && let Some(cent) = self.snapshots.entity(idx)
            {
                solid.origin =
                    evaluate_entity_origin(cent, snap.server_time, next_snap_time, frac, time_ms);
                solid.angles =
                    evaluate_entity_angles(cent, snap.server_time, next_snap_time, frac, time_ms);
            }
            solids.push(solid);
        }
        solids
    }

    fn add_packet_entities(
        &mut self,
        snap: &CgSnapshot,
        predicted_ps: &PlayerState,
        camera_mode: CameraMode,
        time_ms: i32,
        renderer: &mut impl RefExport,
    ) {
        let next_snap_time = self.snapshots.next_snap.as_ref().map(|s| s.server_time);
        let frac = self.snapshots.frame_interpolation;

        for es in &snap.entities {
            if !is_renderable_entity_type(es.e_type) {
                continue;
            }

            let (origin, angles) = usize::try_from(es.number)
                .ok()
                .and_then(|idx| self.snapshots.entity(idx))
                .map_or(
                    (fallback_entity_origin(es), fallback_entity_angles(es)),
                    |cent| {
                        (
                            evaluate_entity_origin(
                                cent,
                                snap.server_time,
                                next_snap_time,
                                frac,
                                time_ms,
                            ),
                            evaluate_entity_angles(
                                cent,
                                snap.server_time,
                                next_snap_time,
                                frac,
                                time_ms,
                            ),
                        )
                    },
                );

            if es.constant_light != 0 {
                let (intensity, rgb) = decode_constant_light(es.constant_light);
                if intensity > 0.0 {
                    renderer.add_light_to_scene(origin, intensity, rgb);
                }
            }

            if (es.powerups & (1_i32 << PW_QUAD)) != 0 && es.number != predicted_ps.client_num {
                renderer.add_light_to_scene(
                    origin,
                    quad_dlight_intensity(time_ms),
                    [0.2, 0.2, 1.0],
                );
            }

            let mut renderfx = 0_i32;
            if es.number == predicted_ps.client_num && camera_mode == CameraMode::FirstPerson {
                renderfx |= RF_THIRD_PERSON;
            }

            let ref_entity = match es.e_type {
                ET_BEAM => RefEntity {
                    re_type: RefEntityType::Beam,
                    renderfx,
                    origin,
                    oldorigin: es.origin2,
                    custom_shader: self.effect_media.rail_core,
                    ..RefEntity::default()
                },
                ET_PORTAL => RefEntity {
                    re_type: RefEntityType::PortalSurface,
                    renderfx,
                    origin,
                    oldorigin: es.origin2,
                    axis: angles_to_axis(&angles),
                    skin_num: es.event_parm,
                    ..RefEntity::default()
                },
                _ => {
                    let h_model = self.resolve_entity_model(es, renderer);
                    let axis = if vector_length_squared(&angles) > 0.0 {
                        angles_to_axis(&angles)
                    } else {
                        AXIS_DEFAULT
                    };
                    RefEntity {
                        re_type: RefEntityType::Model,
                        renderfx,
                        h_model,
                        origin,
                        oldorigin: origin,
                        axis,
                        frame: es.frame,
                        oldframe: es.frame,
                        skin_num: es.client_num,
                        ..RefEntity::default()
                    }
                }
            };

            if ref_entity.re_type == RefEntityType::Model && es.powerups != 0 {
                self.submit_model_with_powerups(&ref_entity, es.powerups, time_ms, renderer);
            } else {
                renderer.add_ref_entity_to_scene(&ref_entity);
            }
        }
    }

    fn submit_model_with_powerups(
        &self,
        ent: &RefEntity,
        powerups: i32,
        now_ms: i32,
        renderer: &mut impl RefExport,
    ) {
        if (powerups & (1_i32 << PW_INVIS)) != 0 && self.effect_media.invis_shader.is_valid() {
            let mut invis_ent = *ent;
            invis_ent.custom_shader = self.effect_media.invis_shader;
            renderer.add_ref_entity_to_scene(&invis_ent);
            return;
        }

        renderer.add_ref_entity_to_scene(ent);

        if (powerups & (1_i32 << PW_QUAD)) != 0 && self.effect_media.quad_shader.is_valid() {
            let mut quad_ent = *ent;
            quad_ent.custom_shader = self.effect_media.quad_shader;
            renderer.add_ref_entity_to_scene(&quad_ent);
        }
        if (powerups & (1_i32 << PW_REGEN)) != 0
            && ((now_ms / 100) % 10) == 1
            && self.effect_media.regen_shader.is_valid()
        {
            let mut regen_ent = *ent;
            regen_ent.custom_shader = self.effect_media.regen_shader;
            renderer.add_ref_entity_to_scene(&regen_ent);
        }
        if (powerups & (1_i32 << PW_BATTLESUIT)) != 0
            && self.effect_media.battle_suit_shader.is_valid()
        {
            let mut battle_ent = *ent;
            battle_ent.custom_shader = self.effect_media.battle_suit_shader;
            renderer.add_ref_entity_to_scene(&battle_ent);
        }
    }

    fn resolve_entity_model(&mut self, es: &EntityState, renderer: &mut impl RefExport) -> QHandle {
        let Ok(model_idx) = usize::try_from(es.modelindex) else {
            return QHandle::INVALID;
        };
        if model_idx == 0 {
            return QHandle::INVALID;
        }
        if es.e_type == ET_MOVER || es.solid == SOLID_BMODEL {
            if model_idx >= self.inline_models.len() {
                self.inline_models.resize(model_idx + 1, QHandle::INVALID);
            }
            let cached = self.inline_models[model_idx];
            if cached.is_valid() {
                return cached;
            }
            let handle = renderer.register_model(&format!("*{model_idx}"));
            self.inline_models[model_idx] = handle;
            return handle;
        }
        self.game_models
            .get(model_idx)
            .copied()
            .unwrap_or(QHandle::INVALID)
    }

    fn submit_weapon_with_powerups(
        &self,
        ent: &RefEntity,
        powerups_mask: i32,
        renderer: &mut impl RefExport,
    ) {
        if (powerups_mask & (1_i32 << PW_INVIS)) != 0 && self.effect_media.invis_shader.is_valid() {
            let mut invis_ent = *ent;
            invis_ent.custom_shader = self.effect_media.invis_shader;
            renderer.add_ref_entity_to_scene(&invis_ent);
            return;
        }

        renderer.add_ref_entity_to_scene(ent);

        if (powerups_mask & (1_i32 << PW_BATTLESUIT)) != 0 {
            let shader = if self.effect_media.battle_weapon_shader.is_valid() {
                self.effect_media.battle_weapon_shader
            } else {
                self.effect_media.battle_suit_shader
            };
            if shader.is_valid() {
                let mut battle_ent = *ent;
                battle_ent.custom_shader = shader;
                renderer.add_ref_entity_to_scene(&battle_ent);
            }
        }

        if (powerups_mask & (1_i32 << PW_QUAD)) != 0 {
            let shader = if self.effect_media.quad_weapon_shader.is_valid() {
                self.effect_media.quad_weapon_shader
            } else {
                self.effect_media.quad_shader
            };
            if shader.is_valid() {
                let mut quad_ent = *ent;
                quad_ent.custom_shader = shader;
                renderer.add_ref_entity_to_scene(&quad_ent);
            }
        }
    }

    fn add_view_weapon(
        &mut self,
        ps: &PlayerState,
        refdef: &RefDef,
        effective_time: i32,
        renderer: &mut impl RefExport,
    ) {
        self.view_weapon_anim.sync_from_ps(ps, effective_time);

        if self.draw_gun == DrawGunMode::Hidden
            || ps.pm_type == PM_DEAD
            || ps.pm_type == PM_INTERMISSION
            || ps.pm_type == PM_SPINTERMISSION
            || ps.persistant[PERS_TEAM] == TEAM_SPECTATOR
            || ps.stats[STAT_HEALTH] <= 0
            || ps.weapon <= 0
        {
            return;
        }
        let Ok(wp_idx) = usize::try_from(ps.weapon) else {
            return;
        };
        let Some(handles) = self.view_weapons.get(wp_idx).copied() else {
            return;
        };
        if !handles.weapon.is_valid() {
            return;
        }

        let xform = if self.draw_gun == DrawGunMode::StaticFrame0 {
            ViewWeaponTransform {
                origin: refdef.vieworg,
                angles: self.view.refdef_view_angles,
            }
        } else {
            calculate_weapon_position(
                refdef.vieworg,
                self.view.refdef_view_angles,
                self.view.bob_cycle,
                self.view.bob_frac_sin,
                self.view.xyspeed,
                self.view.land_time,
                self.view.land_change,
                effective_time,
            )
        };
        let hand_origin = apply_view_weapon_offset(
            xform.origin,
            refdef.viewaxis,
            self.gun_offset,
            self.view_config.fov,
        );
        let hand_axis = angles_to_axis(&xform.angles);
        let hand_lerp = if self.draw_gun == DrawGunMode::StaticFrame0 {
            HandFrameLerp::default()
        } else {
            self.view_weapon_anim.hand_frames(ps, effective_time)
        };
        let renderfx = RF_DEPTHHACK | RF_FIRST_PERSON | RF_MINLIGHT;
        let powerups_mask = powerups_bitmask_from_ps(ps, effective_time);

        let shader_rgba = if ps.weapon == WP_RAILGUN {
            self.view_weapon_anim.railgun_shader_rgba(effective_time)
        } else {
            [255, 255, 255, 255]
        };

        let mut gun = RefEntity {
            re_type: RefEntityType::Model,
            h_model: handles.weapon,
            origin: hand_origin,
            oldorigin: hand_origin,
            axis: hand_axis,
            renderfx,
            shader_rgba,
            ..RefEntity::default()
        };
        if handles.hand.is_valid()
            && let Some(tag) = renderer.lerp_tag(
                handles.hand,
                hand_lerp.old_frame,
                hand_lerp.frame,
                1.0 - hand_lerp.backlerp,
                "tag_weapon",
            )
        {
            let mut origin = vector_ma(&hand_origin, tag.origin[0], &hand_axis[0]);
            if self.draw_gun != DrawGunMode::Center {
                origin = vector_ma(&origin, tag.origin[1], &hand_axis[1]);
            }
            origin = vector_ma(&origin, tag.origin[2], &hand_axis[2]);
            gun.origin = origin;
            gun.oldorigin = origin;
            gun.axis = matrix_multiply(&tag.axis, &hand_axis);
            gun.backlerp = hand_lerp.backlerp;
        }
        self.submit_weapon_with_powerups(&gun, powerups_mask, renderer);

        self.submit_view_weapon_barrel(
            ps,
            handles,
            &gun,
            renderfx,
            powerups_mask,
            effective_time,
            renderer,
        );
        self.submit_view_weapon_muzzle_flash(ps, handles, &gun, renderfx, effective_time, renderer);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper attaching spinning barrel onto the rendered view weapon"
    )]
    fn submit_view_weapon_barrel(
        &mut self,
        ps: &PlayerState,
        handles: ViewWeaponHandles,
        gun: &RefEntity,
        renderfx: i32,
        powerups_mask: i32,
        effective_time: i32,
        renderer: &mut impl RefExport,
    ) {
        if !handles.barrel.is_valid() {
            return;
        }
        let trigger = if (ps.e_flags & EF_FIRING) != 0 || ps.weaponstate == WEAPON_FIRING {
            BarrelTrigger::Firing
        } else {
            BarrelTrigger::Idle
        };
        let spin_deg = self
            .view_weapon_anim
            .update_barrel_spin(effective_time, trigger);
        let mut barrel = RefEntity {
            re_type: RefEntityType::Model,
            h_model: handles.barrel,
            axis: angles_to_axis(&[0.0, 0.0, spin_deg]),
            renderfx,
            shader_rgba: [255, 255, 255, 255],
            ..RefEntity::default()
        };
        let _ = position_rotated_entity_on_tag(
            &mut barrel,
            gun,
            handles.weapon,
            "tag_barrel",
            renderer,
        );
        barrel.oldorigin = barrel.origin;
        self.submit_weapon_with_powerups(&barrel, powerups_mask, renderer);
    }

    fn submit_view_weapon_muzzle_flash(
        &self,
        ps: &PlayerState,
        handles: ViewWeaponHandles,
        gun: &RefEntity,
        renderfx: i32,
        effective_time: i32,
        renderer: &mut impl RefExport,
    ) {
        if !handles.flash.is_valid()
            || !self
                .view_weapon_anim
                .is_muzzle_flash_active(ps, effective_time)
        {
            return;
        }
        let mut flash = RefEntity {
            re_type: RefEntityType::Model,
            h_model: handles.flash,
            axis: angles_to_axis(&[0.0, 0.0, flash_roll_jitter(effective_time)]),
            renderfx,
            shader_rgba: if ps.weapon == WP_RAILGUN {
                [
                    float_to_u8(RAIL_GLOW_RGB[0]),
                    float_to_u8(RAIL_GLOW_RGB[1]),
                    float_to_u8(RAIL_GLOW_RGB[2]),
                    255,
                ]
            } else {
                [255, 255, 255, 255]
            },
            ..RefEntity::default()
        };
        let _ =
            position_rotated_entity_on_tag(&mut flash, gun, handles.weapon, "tag_flash", renderer);
        flash.oldorigin = flash.origin;
        renderer.add_ref_entity_to_scene(&flash);

        let c = handles.flash_dlight_color;
        if c[0] > 0.0 || c[1] > 0.0 || c[2] > 0.0 {
            renderer.add_light_to_scene(
                flash.origin,
                muzzle_flash_dlight_intensity(effective_time),
                c,
            );
        }
    }

    fn record_attacker_from_ps(&mut self, ps: &PlayerState, time_ms: i32) {
        let attacker = ps.persistant[PERS_ATTACKER];
        if attacker == ps.client_num {
            return;
        }
        let Ok(idx) = usize::try_from(attacker) else {
            return;
        };
        if let Some(info) = self.client_infos.get(idx)
            && !info.name.is_empty()
        {
            self.attacker_name.clone_from(&info.name);
            self.attacker_time_ms = time_ms;
        }
    }

    fn maybe_emit_powerup_wearoff(&mut self, ps: &PlayerState, effective_time: i32) {
        if let Some(old_time) = self.last_frame_time_ms
            && powerup_wearoff_crossed(&ps.powerups, old_time, effective_time)
        {
            self.last_effects.push(CgameEffect::PlaySound {
                path: "sound/items/wearoff.wav",
                origin: ps.origin,
                entity_num: ps.client_num,
            });
        }
    }

    fn update_frame_timing(&mut self, effective_time: i32) {
        let dt = self
            .last_frame_time_ms
            .map_or(0, |prev| effective_time.saturating_sub(prev).max(0));
        self.view.frametime = dt;
        self.view.old_time = effective_time;
        if dt > 0 {
            self.fps = (1000 / dt).clamp(1, 999);
        }
        self.last_frame_time_ms = Some(effective_time);
    }

    fn build_player_hud_data(&self, ps: &PlayerState, effective_time: i32) -> PlayerHudData {
        let gametype = game_type_from_i32(self.server_info.gametype);
        let weapon = usize::try_from(ps.weapon).unwrap_or(0);
        let ammo = ps.ammo.get(weapon).copied().unwrap_or(-1);
        let weapons_mask = u32::try_from(ps.stats[STAT_WEAPONS] & 0xffff).unwrap_or(0);

        let (score, score2) = if gametype.is_team_game() {
            (self.scores1, self.scores2)
        } else {
            let local_score = if ps.persistant[PERS_TEAM] == 3 {
                self.scores1
            } else {
                ps.persistant[PERS_SCORE]
            };
            let runner_up = if self.scores1 == local_score {
                self.scores2
            } else {
                self.scores1
            };
            (local_score, runner_up)
        };

        let raw_rank = ps.persistant[PERS_RANK];
        let rank = raw_rank & !RANK_TIED_FLAG;
        let is_tied = (raw_rank & RANK_TIED_FLAG) != 0;

        let (pickup_name, pickup_icon, pickup_time_ms) = self.pickup_banner.as_ref().map_or_else(
            || (String::new(), QHandle::INVALID, 0),
            |banner| (banner.name.clone(), banner.icon, banner.start_time_ms),
        );

        let (center_print, center_print_time_ms) = self.active_center_print.as_ref().map_or_else(
            || (String::new(), 0),
            |banner| (banner.text.clone(), banner.start_time_ms),
        );

        PlayerHudData {
            health: ps.stats[STAT_HEALTH],
            armor: ps.stats[STAT_ARMOR],
            ammo,
            weapon,
            weapons_mask,
            score,
            score2,
            rank,
            is_tied,
            time_ms: effective_time,
            level_start_time_ms: self.level_start_time_ms,
            fps: self.fps,
            pickup_name,
            pickup_icon,
            pickup_time_ms,
            attacker_name: self.attacker_name.clone(),
            attacker_time_ms: self.attacker_time_ms,
            center_print,
            center_print_time_ms,
            weapon_select: self.weapon_select,
            weapon_select_time_ms: self.weapon_select_time_ms,
            damage_time_ms: self.view.damage_time,
            damage_value: f32_to_i32_trunc(self.view.damage_value),
            gametype,
            powerups: ps.powerups,
        }
    }
}

// ---------------------------------------------------------------------------
// Counting RefExport adapter (tracks exact entities submitted per frame)
// ---------------------------------------------------------------------------

struct CountingRefExport<'a, R> {
    inner: &'a mut R,
    entities_submitted: usize,
}

impl<'a, R> CountingRefExport<'a, R> {
    const fn new(inner: &'a mut R) -> Self {
        Self {
            inner,
            entities_submitted: 0,
        }
    }
}

impl<R: RefExport> RefExport for CountingRefExport<'_, R> {
    fn begin_registration(&mut self) -> ioq3_renderer::types::GlConfig {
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
        self.entities_submitted = 0;
        self.inner.clear_scene();
    }

    fn add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.entities_submitted = self.entities_submitted.saturating_add(1);
        self.inner.add_ref_entity_to_scene(entity);
    }

    fn add_poly_to_scene(&mut self, shader: QHandle, verts: &[ioq3_renderer::types::PolyVert]) {
        self.inner.add_poly_to_scene(shader, verts);
    }

    fn light_for_point(&self, point: [f32; 3]) -> Option<ioq3_renderer::types::EntityLight> {
        self.inner.light_for_point(point)
    }

    fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.inner.add_light_to_scene(org, intensity, rgb);
    }

    fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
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
    ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::types::MarkFragment>) {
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
    ) -> Option<ioq3_renderer::types::Orientation> {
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

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

const fn is_renderable_entity_type(e_type: i32) -> bool {
    e_type >= 0
        && e_type < ET_EVENTS
        && !matches!(
            e_type,
            ET_SPEAKER | ET_PUSH_TRIGGER | ET_TELEPORT_TRIGGER | ET_INVISIBLE | ET_TEAM
        )
}

const fn game_type_from_i32(raw: i32) -> GameType {
    match raw {
        1 => GameType::Tournament,
        2 => GameType::SinglePlayer,
        3 => GameType::Team,
        4 => GameType::Ctf,
        _ => GameType::Ffa,
    }
}

const fn team_from_i32(raw: i32) -> Team {
    match raw {
        1 => Team::Red,
        2 => Team::Blue,
        3 => Team::Spectator,
        _ => Team::Free,
    }
}

const fn trajectory_type_from_i32(raw: i32) -> TrajectoryType {
    match raw {
        1 => TrajectoryType::Interpolate,
        2 => TrajectoryType::Linear,
        3 => TrajectoryType::LinearStop,
        4 => TrajectoryType::Sine,
        5 => TrajectoryType::Gravity,
        _ => TrajectoryType::Stationary,
    }
}

fn wire_to_local_trajectory(tr: &WireTrajectory) -> LocalTrajectory {
    LocalTrajectory {
        tr_type: trajectory_type_from_i32(tr.tr_type),
        tr_time: tr.tr_time,
        tr_duration: tr.tr_duration,
        tr_base: tr.tr_base,
        tr_delta: tr.tr_delta,
    }
}

fn fallback_entity_origin(es: &EntityState) -> [f32; 3] {
    if vector_length_squared(&es.pos.tr_base) > 0.0 {
        es.pos.tr_base
    } else {
        es.origin
    }
}

fn fallback_entity_angles(es: &EntityState) -> [f32; 3] {
    if vector_length_squared(&es.apos.tr_base) > 0.0 {
        es.apos.tr_base
    } else {
        es.angles
    }
}

fn is_client_entity(entity_num: i32) -> bool {
    usize::try_from(entity_num).is_ok_and(|idx| idx < MAX_CLIENTS)
}

fn evaluate_entity_origin(
    cent: &TrackedEntity,
    snap_time: i32,
    next_snap_time: Option<i32>,
    frame_interpolation: f32,
    time_ms: i32,
) -> [f32; 3] {
    let es = &cent.current_state;
    let should_interp_pair = es.pos.tr_type == TR_INTERPOLATE
        || (es.pos.tr_type == TR_LINEAR_STOP && is_client_entity(es.number));
    if should_interp_pair {
        if cent.interpolate
            && let Some(next_time) = next_snap_time
        {
            let cur = if es.pos.tr_type == TR_INTERPOLATE {
                es.pos.tr_base
            } else {
                evaluate_trajectory(&wire_to_local_trajectory(&es.pos), snap_time)
            };
            let next = if cent.next_state.pos.tr_type == TR_INTERPOLATE {
                cent.next_state.pos.tr_base
            } else {
                evaluate_trajectory(&wire_to_local_trajectory(&cent.next_state.pos), next_time)
            };
            return [
                cur[0] + frame_interpolation * (next[0] - cur[0]),
                cur[1] + frame_interpolation * (next[1] - cur[1]),
                cur[2] + frame_interpolation * (next[2] - cur[2]),
            ];
        }
        if es.pos.tr_type == TR_INTERPOLATE {
            let base = fallback_entity_origin(es);
            let dt_ms = time_ms.wrapping_sub(snap_time);
            if dt_ms > 0 && vector_length_squared(&es.pos.tr_delta) > 0.0 {
                let dt_sec = i32_to_f32(dt_ms.min(MAX_ENTITY_EXTRAPOLATE_MS)) * 0.001_f32;
                return [
                    base[0] + es.pos.tr_delta[0] * dt_sec,
                    base[1] + es.pos.tr_delta[1] * dt_sec,
                    base[2] + es.pos.tr_delta[2] * dt_sec,
                ];
            }
            return base;
        }
        return evaluate_trajectory(&wire_to_local_trajectory(&es.pos), time_ms);
    }
    if es.pos.tr_type == 0 {
        return fallback_entity_origin(es);
    }
    evaluate_trajectory(&wire_to_local_trajectory(&es.pos), time_ms)
}

fn evaluate_entity_angles(
    cent: &TrackedEntity,
    snap_time: i32,
    next_snap_time: Option<i32>,
    frame_interpolation: f32,
    time_ms: i32,
) -> [f32; 3] {
    let es = &cent.current_state;
    let should_interp_pair = es.apos.tr_type == TR_INTERPOLATE
        || (es.apos.tr_type == TR_LINEAR_STOP && is_client_entity(es.number));
    if should_interp_pair {
        if cent.interpolate
            && let Some(next_time) = next_snap_time
        {
            let cur = if es.apos.tr_type == TR_INTERPOLATE {
                es.apos.tr_base
            } else {
                evaluate_trajectory(&wire_to_local_trajectory(&es.apos), snap_time)
            };
            let next = if cent.next_state.apos.tr_type == TR_INTERPOLATE {
                cent.next_state.apos.tr_base
            } else {
                evaluate_trajectory(&wire_to_local_trajectory(&cent.next_state.apos), next_time)
            };
            return [
                lerp_angle(cur[0], next[0], frame_interpolation),
                lerp_angle(cur[1], next[1], frame_interpolation),
                lerp_angle(cur[2], next[2], frame_interpolation),
            ];
        }
        if es.apos.tr_type == TR_INTERPOLATE {
            return fallback_entity_angles(es);
        }
        return evaluate_trajectory(&wire_to_local_trajectory(&es.apos), time_ms);
    }
    if es.apos.tr_type == 0 {
        return fallback_entity_angles(es);
    }
    evaluate_trajectory(&wire_to_local_trajectory(&es.apos), time_ms)
}

fn decode_constant_light(constant_light: i32) -> (f32, [f32; 3]) {
    let bytes = constant_light.to_le_bytes();
    let r = f32::from(bytes[0]) / 255.0;
    let g = f32::from(bytes[1]) / 255.0;
    let b = f32::from(bytes[2]) / 255.0;
    let intensity = f32::from(bytes[3]) * 4.0;
    (intensity, [r, g, b])
}

/// Decode player display name (`n`), team (`t`), and body model (`model`) from `CS_PLAYERS + client_num`.
fn update_client_info_slot(client_infos: &mut [ClientPlayerInfo], client_num: usize, info: &str) {
    let Some(slot) = client_infos.get_mut(client_num) else {
        return;
    };
    if info.is_empty() {
        *slot = ClientPlayerInfo::default();
        return;
    }
    let bytes = info.as_bytes();
    let name_bytes = info_value_for_key(bytes, b"n").unwrap_or_default();
    let team_bytes = info_value_for_key(bytes, b"t").unwrap_or_default();
    let model_bytes = info_value_for_key(bytes, b"model").unwrap_or_default();
    slot.name = String::from_utf8_lossy(&name_bytes).into_owned();
    let team_str = String::from_utf8_lossy(&team_bytes);
    slot.team = team_from_i32(parse_c_int(&team_str));
    slot.model = String::from_utf8_lossy(&model_bytes).into_owned();
}

/// Apply `CS_SHADERSTATE` remaps (`old=new:timeOffset@old2=new2:time2@`).
fn apply_shader_state(shader_state: &str, renderer: &mut impl RefExport) {
    for entry in shader_state.split('@') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((old_shader, rest)) = trimmed.split_once('=') else {
            continue;
        };
        let (new_shader, time_offset) = rest.split_once(':').unwrap_or((rest, "0"));
        if !old_shader.is_empty() && !new_shader.is_empty() {
            renderer.remap_shader(old_shader, new_shader, time_offset);
        }
    }
}

/// C-compatible `atoi` over a string slice (leading whitespace, optional sign, base-10 digits).
fn parse_c_int(s: &str) -> i32 {
    let bytes = s.as_bytes();
    let mut i = 0_usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut sign = 1_i32;
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        if bytes[i] == b'-' {
            sign = -1;
        }
        i += 1;
    }
    let mut value = 0_i32;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        value = value
            .wrapping_mul(10)
            .wrapping_add(i32::from(bytes[i] - b'0'));
        i += 1;
    }
    value.wrapping_mul(sign)
}

const fn item_display_name(item_index: i32) -> &'static str {
    match item_index {
        1 => "Armor Shard",
        2 => "Armor",
        3 => "Heavy Armor",
        4 => "5 Health",
        5 => "25 Health",
        6 => "50 Health",
        7 => "Mega Health",
        8 => "Gauntlet",
        9 => "Shotgun",
        10 => "Machinegun",
        11 => "Grenade Launcher",
        12 => "Rocket Launcher",
        13 => "Lightning Gun",
        14 => "Railgun",
        15 => "Plasma Gun",
        16 => "BFG10K",
        17 => "Grappling Hook",
        18 => "Shells",
        19 => "Bullets",
        20 => "Grenades",
        21 => "Cells",
        22 => "Lightning",
        23 => "Rockets",
        24 => "Slugs",
        25 => "Bfg Ammo",
        26 => "Personal Teleporter",
        27 => "Medkit",
        28 => "Quad Damage",
        29 => "Battle Suit",
        30 => "Speed",
        31 => "Invisibility",
        32 => "Regeneration",
        33 => "Flight",
        34 => "Red Flag",
        35 => "Blue Flag",
        _ => "Item",
    }
}

const fn item_pickup_icon(media: &CgHudMedia, item_index: i32) -> QHandle {
    match item_index {
        1..=3 => media.armor_icon,
        8 => media.weapon_icons[1],
        9 => media.weapon_icons[3],
        10 => media.weapon_icons[2],
        11 => media.weapon_icons[4],
        12 => media.weapon_icons[5],
        13 => media.weapon_icons[6],
        14 => media.weapon_icons[7],
        15 => media.weapon_icons[8],
        16 => media.weapon_icons[9],
        18..=25 => media.ammo_icon,
        28 => media.powerup_icons[1],
        29 => media.powerup_icons[2],
        30 => media.powerup_icons[3],
        31 => media.powerup_icons[4],
        32 => media.powerup_icons[5],
        33 => media.powerup_icons[6],
        34 => media.flag_icons.red[0],
        35 => media.flag_icons.blue[0],
        // Health pickups (4..=7), medkit (27), and fallback items use health_icon.
        _ => media.health_icon,
    }
}

fn attack_hand_lerp(elapsed_ms: i32) -> HandFrameLerp {
    let pos = i32_to_f32(elapsed_ms.max(0)) / HAND_ATTACK_FRAME_MS;
    let step = f32_to_i32_floor(pos).clamp(0, HAND_ATTACK_FRAMES - 1);
    let frac = (pos - i32_to_f32(step)).clamp(0.0, 1.0);
    let old_frame = 1 + step;
    let frame = if step + 1 < HAND_ATTACK_FRAMES {
        old_frame + 1
    } else {
        0
    };
    HandFrameLerp {
        old_frame,
        frame,
        backlerp: 1.0 - frac,
    }
}

const fn weapon_refire_ms(weapon: i32) -> i32 {
    match weapon {
        WP_LIGHTNING => 50,
        WP_MACHINEGUN | WP_PLASMAGUN => 100,
        WP_BFG => 200,
        WP_GRENADE_LAUNCHER | WP_ROCKET_LAUNCHER => 800,
        WP_SHOTGUN => 1_000,
        WP_RAILGUN => 1_500,
        // `WP_GAUNTLET` and unknown weapons default to 400 ms.
        _ => 400,
    }
}

fn powerups_bitmask_from_ps(ps: &PlayerState, now_ms: i32) -> i32 {
    let mut mask = 0_i32;
    for (slot, &until) in ps.powerups.iter().enumerate() {
        if until > now_ms {
            mask |= 1_i32 << slot;
        }
    }
    mask
}

fn flash_roll_jitter(now_ms: i32) -> f32 {
    let hash = now_ms.wrapping_mul(1_103_515_245).wrapping_add(12_345);
    let bucket = ((hash >> 16) & 255) - 128;
    i32_to_f32(bucket) / 128.0 * 10.0
}

fn muzzle_flash_dlight_intensity(now_ms: i32) -> f32 {
    let hash = now_ms.wrapping_mul(1_103_515_245).wrapping_add(12_345);
    let jitter = (hash >> 16) & 31;
    300.0 + i32_to_f32(jitter)
}

fn quad_dlight_intensity(now_ms: i32) -> f32 {
    let hash = now_ms.wrapping_mul(1_103_515_245).wrapping_add(12_345);
    let jitter = (hash >> 16) & 31;
    200.0 + i32_to_f32(jitter)
}

fn powerup_wearoff_crossed(powerups: &[i32; 16], old_time_ms: i32, now_ms: i32) -> bool {
    const BLINK_WINDOW_MS: i32 = 5_000;
    const BLINK_STEP_MS: i32 = 1_000;
    if now_ms <= old_time_ms {
        return false;
    }
    for &until in powerups {
        if until <= now_ms || until == i32::MAX {
            continue;
        }
        let rem_now = until.saturating_sub(now_ms);
        if rem_now >= BLINK_WINDOW_MS {
            continue;
        }
        let rem_old = until.saturating_sub(old_time_ms);
        if rem_now / BLINK_STEP_MS != rem_old / BLINK_STEP_MS {
            return true;
        }
    }
    false
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "screen dimensions and millisecond decay intervals convert i32 to f32 matching Q3 C"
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

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "damage kick intensity is finite and clamped before narrowing to i32 for HUD display"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(0.0, 1000.0) as i32
}
