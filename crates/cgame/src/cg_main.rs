//! Native client-game (`cgame`) cvar registry, console command dispatcher, and
//! particle pool (`code/cgame/cg_main.c`, `cg_consolecmds.c`, `cg_particles.c`).
//!
//! This module implements three foundational subsystems of Quake III Arena's
//! client-game module:
//!
//! - **Cvar Registry (`cg_main.c`)**: [`CG_CVAR_TABLE`] holds the authentic
//!   baseq3 `cg_*` and shared engine cvar declarations (`cvarTable[]`), and
//!   [`CgCvars`] registers them into [`CvarSystem`] and synchronizes a
//!   strongly-typed snapshot each frame (`CG_RegisterCvars` / `CG_UpdateCvars`).
//! - **Console Command Dispatcher (`cg_consolecmds.c`)**:
//!   [`dispatch_cg_console_command`] parses local console commands with
//!   Quake III's [`CmdSystem`] tokenizer and maps them to typed
//!   [`CgConsoleAction`] variants (`+scores`, `-scores`, `viewpos`, `weapnext`,
//!   `weapprev`, `weapon`, `+zoom`, `-zoom`, `sizeup`, `sizedown`,
//!   `tell_target`, `tell_attacker`, `tcmd`, `testgun`, `testmodel`,
//!   `nextframe`, `prevframe`, `nextskin`, `prevskin`, `startOrbit`,
//!   `loaddeferred`).
//! - **Particle Pool (`cg_particles.c`)**: [`ParticlePool`] manages up to
//!   [`MAX_PARTICLES`] (`1024`) active particles with oldest-entry recycling,
//!   kinematic integration (`p = o + v*t + 0.5*a*t^2`), size/alpha
//!   interpolation, expiry, composite emitters (`spawn_smoke_cloud`,
//!   `spawn_spark_burst`, `spawn_blood_spray`), and camera-aligned quad
//!   submission through [`RefExport::add_poly_to_scene`].

use std::collections::VecDeque;
use std::f64::consts::PI as PI64;

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::cvar::{
    CVAR_ARCHIVE, CVAR_CHEAT, CVAR_ROM, CVAR_SYSTEMINFO, CVAR_USERINFO, CvarSystem,
};
use ioq3_qcommon::player_state::MAX_WEAPONS;
use ioq3_qcommon::q_math::{
    q_crandom, q_random, vector_length, vector_ma, vector_normalize2, vector_subtract,
};
use ioq3_renderer::types::{PolyVert, QHandle, RefExport};

// ============================================================================
// Constants (`code/cgame/cg_main.c`, `cg_local.h`, `cg_particles.c`)
// ============================================================================

/// Default player model cvar value registered by `CG_RegisterCvars` (`DEFAULT_MODEL`).
pub const DEFAULT_MODEL: &str = "sarge";

/// Default team player model cvar value registered by `CG_RegisterCvars` (`DEFAULT_TEAM_MODEL`).
pub const DEFAULT_TEAM_MODEL: &str = "sarge";

/// Default team player head model cvar value registered by `CG_RegisterCvars` (`DEFAULT_TEAM_HEAD`).
pub const DEFAULT_TEAM_HEAD: &str = "sarge";

/// Minimum allowed viewport percentage (`cg_viewsize` clamp in `CG_CalcVrect`).
pub const MIN_VIEWSIZE: i32 = 30;

/// Maximum allowed viewport percentage (`cg_viewsize` clamp in `CG_CalcVrect`).
pub const MAX_VIEWSIZE: i32 = 100;

/// Step size in percentage points for `sizeup` and `sizedown` (`CG_SizeUp_f` / `CG_SizeDown_f`).
pub const VIEWSIZE_STEP: i32 = 10;

/// Maximum byte length of formatted `tell` client commands (`char command[128]` minus NUL).
pub const MAX_TELL_COMMAND_LEN: usize = 127;

/// Maximum number of active particles in [`ParticlePool`] (`MAX_PARTICLES` in `cg_particles.c`).
pub const MAX_PARTICLES: usize = 1024;

/// Standard downward particle gravity in units/sec^2 (`PARTICLE_GRAVITY` in `cg_particles.c`).
pub const PARTICLE_GRAVITY: f32 = 40.0;

/// Maximum camera distance in world units for weather/bubble particle submission (`cg_particles.c`).
pub const PARTICLE_MAX_WEATHER_DIST: f32 = 1024.0;

/// Default deterministic LCG seed for composite particle emitters.
const DEFAULT_PARTICLE_SEED: i32 = 0x1337_5eed;

/// Cvar flag bitmasks stored as `u32` in [`CgCvarDef::flags`].
const FLAG_NONE: u32 = 0;
const FLAG_ARCHIVE: u32 = CVAR_ARCHIVE.cast_unsigned();
const FLAG_USERINFO: u32 = CVAR_USERINFO.cast_unsigned();
const FLAG_SYSTEMINFO: u32 = CVAR_SYSTEMINFO.cast_unsigned();
const FLAG_ROM: u32 = CVAR_ROM.cast_unsigned();
const FLAG_CHEAT: u32 = CVAR_CHEAT.cast_unsigned();

// ============================================================================
// Focused numeric conversion helpers (explicit C-parity narrowing/precision)
// ============================================================================

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts millisecond integer deltas directly to float for particle kinematics"
)]
const fn i64_to_f32(value: i64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C evaluates trig in double (math.h) then stores back to float"
)]
fn deg_to_rad_f32(degrees: f32) -> f32 {
    (f64::from(degrees) * PI64 / 180.0) as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "value is checked finite and clamped to 0.0..=255.0 before narrowing to u8"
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
    clippy::cast_possible_truncation,
    reason = "matches C (int) truncation toward zero in CG_Viewpos_f"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    const MIN_SAFE: f32 = -2_147_483_648.0;
    const MAX_SAFE: f32 = 2_147_483_520.0;
    if !value.is_finite() {
        return 0;
    }
    value.clamp(MIN_SAFE, MAX_SAFE) as i32
}

// ============================================================================
// Part 1: Authentic CGame Cvar Table (`code/cgame/cg_main.c`)
// ============================================================================

/// Binary toggle state backed by an integer cvar (`0` = disabled, non-zero = enabled).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CvarToggle {
    /// Feature is disabled (`0`).
    #[default]
    Disabled,
    /// Feature is enabled (non-zero).
    Enabled,
}

impl CvarToggle {
    /// Converts a raw Quake III integer cvar value into a [`CvarToggle`].
    pub const fn from_cvar_int(value: i32) -> Self {
        if value == 0 {
            Self::Disabled
        } else {
            Self::Enabled
        }
    }

    /// Returns whether this toggle is enabled.
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// Whether `cg_forceModel` changed during [`CgCvars::update_cvars`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ForceModelChange {
    /// `cg_forceModel` modification count did not change.
    #[default]
    Unchanged,
    /// `cg_forceModel` changed; caller should reload player client models (`CG_ForceModelChange`).
    Changed,
}

/// Whether `teamoverlay` was synchronized during [`CgCvars::update_cvars`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TeamOverlaySync {
    /// `cg_drawTeamOverlay` modification count did not change.
    #[default]
    Unchanged,
    /// `teamoverlay` was updated to `"0"` (server stops sending overlay info).
    Disabled,
    /// `teamoverlay` was updated to `"1"` (server begins sending overlay info).
    Enabled,
}

/// Side-effect report returned by [`CgCvars::update_cvars`] (`CG_UpdateCvars`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct CvarUpdateReport {
    /// Result of syncing `cg_drawTeamOverlay` into `teamoverlay`.
    pub team_overlay: TeamOverlaySync,
    /// Whether `cg_forceModel` changed and requires refreshing player models.
    pub force_model: ForceModelChange,
}

/// Static declaration of a client-game cvar (`cvarTable_t` in `code/cgame/cg_main.c`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CgCvarDef {
    /// Cvar name registered in [`CvarSystem`].
    pub name: &'static str,
    /// Default string value registered when the cvar does not yet exist.
    pub default_value: &'static str,
    /// Bitmask of Quake III cvar flags (`CVAR_ARCHIVE`, `CVAR_CHEAT`, etc.).
    pub flags: u32,
}

/// Authentic baseq3 client-game cvar table (`cvarTable[]` in `code/cgame/cg_main.c`).
pub const CG_CVAR_TABLE: &[CgCvarDef] = &[
    CgCvarDef {
        name: "cg_ignore",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_autoswitch",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawGun",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_zoomfov",
        default_value: "22.5",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_fov",
        default_value: "90",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_viewsize",
        default_value: "100",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_shadows",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_gibs",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_draw2D",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawStatus",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawTimer",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawFPS",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawSnapshot",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_draw3dIcons",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawIcons",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawAmmoWarning",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawAttacker",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawCrosshair",
        default_value: "4",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawCrosshairNames",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawRewards",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_crosshairSize",
        default_value: "24",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_crosshairHealth",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_crosshairX",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_crosshairY",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_brassTime",
        default_value: "2500",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_simpleItems",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_marks",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_lagometer",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_railTrailTime",
        default_value: "400",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_gunX",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_gunY",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_gunZ",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_centertime",
        default_value: "3",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_runpitch",
        default_value: "0.002",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_runroll",
        default_value: "0.005",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_bobup",
        default_value: "0.005",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_bobpitch",
        default_value: "0.002",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_bobroll",
        default_value: "0.002",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_swingSpeed",
        default_value: "0.3",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_animspeed",
        default_value: "1",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_debuganim",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_debugposition",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_debugevents",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_errordecay",
        default_value: "100",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_nopredict",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_noplayeranims",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_showmiss",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_footsteps",
        default_value: "1",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_tracerchance",
        default_value: "0.4",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_tracerwidth",
        default_value: "1",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_tracerlength",
        default_value: "100",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_thirdPersonRange",
        default_value: "40",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_thirdPersonAngle",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_thirdPerson",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_teamChatTime",
        default_value: "3000",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_teamChatHeight",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_forceModel",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_predictItems",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_deferPlayers",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_drawTeamOverlay",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "teamoverlay",
        default_value: "0",
        flags: FLAG_ROM | FLAG_USERINFO,
    },
    CgCvarDef {
        name: "cg_stats",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_drawFriend",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_teamChatsOnly",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "com_buildScript",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cl_paused",
        default_value: "0",
        flags: FLAG_ROM,
    },
    CgCvarDef {
        name: "com_blood",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "g_synchronousClients",
        default_value: "0",
        flags: FLAG_SYSTEMINFO,
    },
    CgCvarDef {
        name: "cg_cameraOrbit",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "cg_cameraOrbitDelay",
        default_value: "50",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_timescaleFadeEnd",
        default_value: "1",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_timescaleFadeSpeed",
        default_value: "0",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "timescale",
        default_value: "1",
        flags: FLAG_NONE,
    },
    CgCvarDef {
        name: "cg_scorePlums",
        default_value: "1",
        flags: FLAG_USERINFO | FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_smoothClients",
        default_value: "0",
        flags: FLAG_USERINFO | FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "com_cameraMode",
        default_value: "0",
        flags: FLAG_CHEAT,
    },
    CgCvarDef {
        name: "pmove_fixed",
        default_value: "0",
        flags: FLAG_SYSTEMINFO,
    },
    CgCvarDef {
        name: "pmove_msec",
        default_value: "8",
        flags: FLAG_SYSTEMINFO,
    },
    CgCvarDef {
        name: "cg_noProjectileTrail",
        default_value: "0",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_oldRail",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_oldRocket",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_oldPlasma",
        default_value: "1",
        flags: FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "cg_trueLightning",
        default_value: "0.0",
        flags: FLAG_ARCHIVE,
    },
];

/// Player model userinfo cvars registered directly by `CG_RegisterCvars`.
const PLAYER_MODEL_CVARS: &[CgCvarDef] = &[
    CgCvarDef {
        name: "model",
        default_value: DEFAULT_MODEL,
        flags: FLAG_USERINFO | FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "headmodel",
        default_value: DEFAULT_MODEL,
        flags: FLAG_USERINFO | FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "team_model",
        default_value: DEFAULT_TEAM_MODEL,
        flags: FLAG_USERINFO | FLAG_ARCHIVE,
    },
    CgCvarDef {
        name: "team_headmodel",
        default_value: DEFAULT_TEAM_HEAD,
        flags: FLAG_USERINFO | FLAG_ARCHIVE,
    },
];

/// Looks up a cvar definition in [`CG_CVAR_TABLE`] using ASCII case-insensitive matching.
pub fn lookup_cvar_def(name: &str) -> Option<&'static CgCvarDef> {
    CG_CVAR_TABLE
        .iter()
        .find(|def| def.name.eq_ignore_ascii_case(name))
}

/// Strongly-typed snapshot of Quake III Arena's client-game cvars (`cg_main.c`).
///
/// Use [`CgCvars::register_into`] once during client-game initialization to
/// register every entry of [`CG_CVAR_TABLE`] (plus player model userinfo cvars)
/// into a [`CvarSystem`], then call [`CgCvars::sync_from`] (or
/// [`CgCvars::update_cvars`]) each frame to pull live cvar changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CgCvars {
    /// Debug scratch cvar (`cg_ignore`).
    pub ignore: i32,
    /// Automatically switch to newly picked-up weapons (`cg_autoswitch`).
    pub autoswitch: CvarToggle,
    /// First-person view weapon display mode: `0` off, `1` right, `2` left, `3` center (`cg_drawGun`).
    pub draw_gun: i32,
    /// Base horizontal field of view in degrees (`cg_fov`).
    pub fov: f32,
    /// Zoomed horizontal field of view in degrees (`cg_zoomfov`).
    pub zoom_fov: f32,
    /// Viewport size percentage, nominally `30..=100` (`cg_viewsize`).
    pub viewsize: i32,
    /// Shadow rendering mode: `0` off, `1` blob mark, `2` stencil, `3` projection (`cg_shadows`).
    pub shadows: i32,
    /// Spawn gib fragments when players are gibbed (`cg_gibs`).
    pub gibs: CvarToggle,
    /// Master toggle for 2D HUD rendering (`cg_draw2D`).
    pub draw_2d: CvarToggle,
    /// Draw bottom status bar (`cg_drawStatus`).
    pub draw_status: CvarToggle,
    /// Draw match timer in upper right (`cg_drawTimer`).
    pub draw_timer: CvarToggle,
    /// Draw frames-per-second counter (`cg_drawFPS`).
    pub draw_fps: CvarToggle,
    /// Draw server snapshot diagnostics (`cg_drawSnapshot`).
    pub draw_snapshot: CvarToggle,
    /// Render rotating 3D models for HUD icons (`cg_draw3dIcons`).
    pub draw_3d_icons: CvarToggle,
    /// Render 2D HUD icons (`cg_drawIcons`).
    pub draw_icons: CvarToggle,
    /// Show low-ammo and out-of-ammo center warnings (`cg_drawAmmoWarning`).
    pub draw_ammo_warning: CvarToggle,
    /// Show recent attacker's head and name (`cg_drawAttacker`).
    pub draw_attacker: CvarToggle,
    /// Show award medals and sounds (`cg_drawRewards`).
    pub draw_rewards: CvarToggle,
    /// Crosshair index (`0` disables crosshair, `1..=10` selects style; `cg_drawCrosshair`).
    pub draw_crosshair: i32,
    /// Display target player name under crosshair (`cg_drawCrosshairNames`).
    pub draw_crosshair_names: CvarToggle,
    /// Crosshair width and height in 640x480 virtual pixels (`cg_crosshairSize`).
    pub crosshair_size: f32,
    /// Tint crosshair color according to player health (`cg_crosshairHealth`).
    pub crosshair_health: CvarToggle,
    /// Horizontal crosshair offset in virtual pixels (`cg_crosshairX`).
    pub crosshair_x: i32,
    /// Vertical crosshair offset in virtual pixels (`cg_crosshairY`).
    pub crosshair_y: i32,
    /// Ejected brass shell lifetime in milliseconds (`cg_brassTime`).
    pub brass_time: i32,
    /// Render 2D sprites instead of 3D item models (`cg_simpleItems`).
    pub simple_items: CvarToggle,
    /// Project persistent weapon impact decals onto world geometry (`cg_marks` / `cg_addMarks`).
    pub add_marks: CvarToggle,
    /// Draw network latency/snapshot lagometer (`cg_lagometer`).
    pub lagometer: CvarToggle,
    /// Railgun beam persistence in milliseconds (`cg_railTrailTime`).
    pub rail_trail_time: f32,
    /// View-weapon forward offset (`cg_gunX`).
    pub gun_x: f32,
    /// View-weapon lateral offset (`cg_gunY`).
    pub gun_y: f32,
    /// View-weapon vertical offset (`cg_gunZ`).
    pub gun_z: f32,
    /// Center-print display duration in seconds (`cg_centertime`).
    pub centertime: f32,
    /// Forward-velocity view pitch tilt multiplier (`cg_runpitch`).
    pub run_pitch: f32,
    /// Lateral-velocity view roll tilt multiplier (`cg_runroll`).
    pub run_roll: f32,
    /// Vertical walk-bob amplitude multiplier (`cg_bobup`).
    pub bob_up: f32,
    /// Pitch walk-bob amplitude multiplier (`cg_bobpitch`).
    pub bob_pitch: f32,
    /// Roll walk-bob amplitude multiplier (`cg_bobroll`).
    pub bob_roll: f32,
    /// Torso/leg yaw swing speed (`cg_swingSpeed`).
    pub swing_speed: f32,
    /// Player animation playback speed multiplier (`cg_animspeed`).
    pub anim_speed: f32,
    /// Prediction-error decay window in milliseconds (`cg_errordecay` / `cg_errorDecay`).
    pub error_decay: f32,
    /// Disable client-side movement prediction (`cg_nopredict`).
    pub nopredict: CvarToggle,
    /// Disable player animation updates (`cg_noplayeranims`).
    pub no_player_anims: CvarToggle,
    /// Log client-side prediction misses (`cg_showmiss`).
    pub showmiss: CvarToggle,
    /// Play footstep audio (`cg_footsteps`).
    pub footsteps: CvarToggle,
    /// Probability of spawning a bullet tracer (`cg_tracerchance`).
    pub tracer_chance: f32,
    /// Bullet tracer quad width (`cg_tracerwidth`).
    pub tracer_width: f32,
    /// Bullet tracer quad length (`cg_tracerlength`).
    pub tracer_length: f32,
    /// Third-person chase camera distance in world units (`cg_thirdPersonRange`).
    pub third_person_range: f32,
    /// Third-person chase camera yaw offset in degrees (`cg_thirdPersonAngle`).
    pub third_person_angle: f32,
    /// Enable third-person chase camera (`cg_thirdPerson`).
    pub third_person: CvarToggle,
    /// Team chat message lifetime in milliseconds (`cg_teamChatTime`).
    pub team_chat_time: i32,
    /// Maximum visible team chat lines (`cg_teamChatHeight`).
    pub team_chat_height: i32,
    /// Force all players to render with local player's model (`cg_forceModel`).
    pub force_model: CvarToggle,
    /// Predict item pickups locally (`cg_predictItems`).
    pub predict_items: CvarToggle,
    /// Defer loading newly joined player models until death/scoreboard (`cg_deferPlayers`).
    pub defer_players: CvarToggle,
    /// Team overlay corner placement (`0` off, `1..=3` corner; `cg_drawTeamOverlay`).
    pub draw_team_overlay: i32,
    /// Print per-frame client statistics (`cg_stats`).
    pub stats: CvarToggle,
    /// Draw friendly-player triangle markers (`cg_drawFriend`).
    pub draw_friend: CvarToggle,
    /// Filter HUD chat to team messages only (`cg_teamChatsOnly`).
    pub team_chats_only: CvarToggle,
    /// Enable blood effects (`com_blood`).
    pub blood: CvarToggle,
    /// Whether the client is paused (`cl_paused`).
    pub paused: CvarToggle,
    /// Server synchronous-client demo recording flag (`g_synchronousClients`).
    pub synchronous_clients: CvarToggle,
    /// Orbit camera angular step per tick (`cg_cameraOrbit`).
    pub camera_orbit: f32,
    /// Orbit camera step interval in milliseconds (`cg_cameraOrbitDelay`).
    pub camera_orbit_delay: i32,
    /// Target timescale for fade interpolation (`cg_timescaleFadeEnd`).
    pub timescale_fade_end: f32,
    /// Timescale fade rate per second (`cg_timescaleFadeSpeed`).
    pub timescale_fade_speed: f32,
    /// Current engine time scale (`timescale`).
    pub timescale: f32,
    /// Show floating score plums on frag (`cg_scorePlums`).
    pub score_plums: CvarToggle,
    /// Smooth remote player positions (`cg_smoothClients`).
    pub smooth_clients: CvarToggle,
    /// Disable third-person camera wall clipping (`com_cameraMode`).
    pub camera_mode: CvarToggle,
    /// Fixed-interval player movement (`pmove_fixed`).
    pub pmove_fixed: CvarToggle,
    /// Fixed player-movement step duration in milliseconds (`pmove_msec`).
    pub pmove_msec: i32,
    /// Suppress smoke trails behind rockets and grenades (`cg_noProjectileTrail`).
    pub no_projectile_trail: CvarToggle,
    /// Use classic Quake III railgun beam style (`cg_oldRail`).
    pub old_rail: CvarToggle,
    /// Use classic Quake III rocket explosion style (`cg_oldRocket`).
    pub old_rocket: CvarToggle,
    /// Use classic Quake III plasma trail style (`cg_oldPlasma`).
    pub old_plasma: CvarToggle,
    /// Lightning shaft client-prediction blend factor in `0.0..=1.0` (`cg_trueLightning`).
    pub true_lightning: f32,
    /// Last observed `cg_forceModel` modification count (`forceModelModificationCount`).
    force_model_mod_count: i32,
    /// Last observed `cg_drawTeamOverlay` modification count (`drawTeamOverlayModificationCount`).
    draw_team_overlay_mod_count: i32,
}

impl Default for CgCvars {
    fn default() -> Self {
        Self {
            ignore: 0,
            autoswitch: CvarToggle::Enabled,
            draw_gun: 1,
            fov: 90.0,
            zoom_fov: 22.5,
            viewsize: MAX_VIEWSIZE,
            shadows: 1,
            gibs: CvarToggle::Enabled,
            draw_2d: CvarToggle::Enabled,
            draw_status: CvarToggle::Enabled,
            draw_timer: CvarToggle::Disabled,
            draw_fps: CvarToggle::Disabled,
            draw_snapshot: CvarToggle::Disabled,
            draw_3d_icons: CvarToggle::Enabled,
            draw_icons: CvarToggle::Enabled,
            draw_ammo_warning: CvarToggle::Enabled,
            draw_attacker: CvarToggle::Enabled,
            draw_rewards: CvarToggle::Enabled,
            draw_crosshair: 4,
            draw_crosshair_names: CvarToggle::Enabled,
            crosshair_size: 24.0,
            crosshair_health: CvarToggle::Enabled,
            crosshair_x: 0,
            crosshair_y: 0,
            brass_time: 2500,
            simple_items: CvarToggle::Disabled,
            add_marks: CvarToggle::Enabled,
            lagometer: CvarToggle::Enabled,
            rail_trail_time: 400.0,
            gun_x: 0.0,
            gun_y: 0.0,
            gun_z: 0.0,
            centertime: 3.0,
            run_pitch: 0.002,
            run_roll: 0.005,
            bob_up: 0.005,
            bob_pitch: 0.002,
            bob_roll: 0.002,
            swing_speed: 0.3,
            anim_speed: 1.0,
            error_decay: 100.0,
            nopredict: CvarToggle::Disabled,
            no_player_anims: CvarToggle::Disabled,
            showmiss: CvarToggle::Disabled,
            footsteps: CvarToggle::Enabled,
            tracer_chance: 0.4,
            tracer_width: 1.0,
            tracer_length: 100.0,
            third_person_range: 40.0,
            third_person_angle: 0.0,
            third_person: CvarToggle::Disabled,
            team_chat_time: 3000,
            team_chat_height: 0,
            force_model: CvarToggle::Disabled,
            predict_items: CvarToggle::Enabled,
            defer_players: CvarToggle::Enabled,
            draw_team_overlay: 0,
            stats: CvarToggle::Disabled,
            draw_friend: CvarToggle::Enabled,
            team_chats_only: CvarToggle::Disabled,
            blood: CvarToggle::Enabled,
            paused: CvarToggle::Disabled,
            synchronous_clients: CvarToggle::Disabled,
            camera_orbit: 0.0,
            camera_orbit_delay: 50,
            timescale_fade_end: 1.0,
            timescale_fade_speed: 0.0,
            timescale: 1.0,
            score_plums: CvarToggle::Enabled,
            smooth_clients: CvarToggle::Disabled,
            camera_mode: CvarToggle::Disabled,
            pmove_fixed: CvarToggle::Disabled,
            pmove_msec: 8,
            no_projectile_trail: CvarToggle::Disabled,
            old_rail: CvarToggle::Enabled,
            old_rocket: CvarToggle::Enabled,
            old_plasma: CvarToggle::Enabled,
            true_lightning: 0.0,
            force_model_mod_count: -1,
            draw_team_overlay_mod_count: -1,
        }
    }
}

impl CgCvars {
    /// Registers every cvar in [`CG_CVAR_TABLE`] and player model userinfo cvars
    /// into `cvars`, then returns the synchronized [`CgCvars`] snapshot
    /// (`CG_RegisterCvars` in `code/cgame/cg_main.c`).
    pub fn register_into(cvars: &mut CvarSystem) -> Self {
        for def in CG_CVAR_TABLE.iter().chain(PLAYER_MODEL_CVARS.iter()) {
            let _ = cvars.get(
                Some(def.name.as_bytes()),
                Some(def.default_value.as_bytes()),
                def.flags.cast_signed(),
            );
        }

        let mut snapshot = Self::default();
        snapshot.sync_from(cvars);
        snapshot.force_model_mod_count = cvars.modification_count(b"cg_forceModel");
        snapshot.draw_team_overlay_mod_count = -1;
        snapshot
    }

    /// Reads all client-game cvars from `cvars` into this typed snapshot.
    pub fn sync_from(&mut self, cvars: &CvarSystem) {
        self.ignore = cvars.variable_integer_value(b"cg_ignore");
        self.autoswitch = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_autoswitch"));
        self.draw_gun = cvars.variable_integer_value(b"cg_drawGun");
        self.fov = cvars.variable_value(b"cg_fov");
        self.zoom_fov = cvars.variable_value(b"cg_zoomfov");
        self.viewsize = cvars.variable_integer_value(b"cg_viewsize");
        self.shadows = cvars.variable_integer_value(b"cg_shadows");
        self.gibs = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_gibs"));
        self.draw_2d = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_draw2D"));
        self.draw_status =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawStatus"));
        self.draw_timer = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawTimer"));
        self.draw_fps = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawFPS"));
        self.draw_snapshot =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawSnapshot"));
        self.draw_3d_icons =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_draw3dIcons"));
        self.draw_icons = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawIcons"));
        self.draw_ammo_warning =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawAmmoWarning"));
        self.draw_attacker =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawAttacker"));
        self.draw_rewards =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawRewards"));
        self.draw_crosshair = cvars.variable_integer_value(b"cg_drawCrosshair");
        self.draw_crosshair_names =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawCrosshairNames"));
        self.crosshair_size = cvars.variable_value(b"cg_crosshairSize");
        self.crosshair_health =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_crosshairHealth"));
        self.crosshair_x = cvars.variable_integer_value(b"cg_crosshairX");
        self.crosshair_y = cvars.variable_integer_value(b"cg_crosshairY");
        self.brass_time = cvars.variable_integer_value(b"cg_brassTime");
        self.simple_items =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_simpleItems"));
        self.add_marks = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_marks"));
        self.lagometer = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_lagometer"));
        self.rail_trail_time = cvars.variable_value(b"cg_railTrailTime");
        self.gun_x = cvars.variable_value(b"cg_gunX");
        self.gun_y = cvars.variable_value(b"cg_gunY");
        self.gun_z = cvars.variable_value(b"cg_gunZ");
        self.centertime = cvars.variable_value(b"cg_centertime");
        self.run_pitch = cvars.variable_value(b"cg_runpitch");
        self.run_roll = cvars.variable_value(b"cg_runroll");
        self.bob_up = cvars.variable_value(b"cg_bobup");
        self.bob_pitch = cvars.variable_value(b"cg_bobpitch");
        self.bob_roll = cvars.variable_value(b"cg_bobroll");
        self.swing_speed = cvars.variable_value(b"cg_swingSpeed");
        self.anim_speed = cvars.variable_value(b"cg_animspeed");
        self.error_decay = cvars.variable_value(b"cg_errordecay");
        self.nopredict = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_nopredict"));
        self.no_player_anims =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_noplayeranims"));
        self.showmiss = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_showmiss"));
        self.footsteps = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_footsteps"));
        self.tracer_chance = cvars.variable_value(b"cg_tracerchance");
        self.tracer_width = cvars.variable_value(b"cg_tracerwidth");
        self.tracer_length = cvars.variable_value(b"cg_tracerlength");
        self.third_person_range = cvars.variable_value(b"cg_thirdPersonRange");
        self.third_person_angle = cvars.variable_value(b"cg_thirdPersonAngle");
        self.third_person =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_thirdPerson"));
        self.team_chat_time = cvars.variable_integer_value(b"cg_teamChatTime");
        self.team_chat_height = cvars.variable_integer_value(b"cg_teamChatHeight");
        self.force_model =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_forceModel"));
        self.predict_items =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_predictItems"));
        self.defer_players =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_deferPlayers"));
        self.draw_team_overlay = cvars.variable_integer_value(b"cg_drawTeamOverlay");
        self.stats = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_stats"));
        self.draw_friend =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_drawFriend"));
        self.team_chats_only =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_teamChatsOnly"));
        self.blood = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"com_blood"));
        self.paused = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cl_paused"));
        self.synchronous_clients =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"g_synchronousClients"));
        self.camera_orbit = cvars.variable_value(b"cg_cameraOrbit");
        self.camera_orbit_delay = cvars.variable_integer_value(b"cg_cameraOrbitDelay");
        self.timescale_fade_end = cvars.variable_value(b"cg_timescaleFadeEnd");
        self.timescale_fade_speed = cvars.variable_value(b"cg_timescaleFadeSpeed");
        self.timescale = cvars.variable_value(b"timescale");
        self.score_plums =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_scorePlums"));
        self.smooth_clients =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_smoothClients"));
        self.camera_mode =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"com_cameraMode"));
        self.pmove_fixed = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"pmove_fixed"));
        self.pmove_msec = cvars.variable_integer_value(b"pmove_msec");
        self.no_projectile_trail =
            CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_noProjectileTrail"));
        self.old_rail = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_oldRail"));
        self.old_rocket = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_oldRocket"));
        self.old_plasma = CvarToggle::from_cvar_int(cvars.variable_integer_value(b"cg_oldPlasma"));
        self.true_lightning = cvars.variable_value(b"cg_trueLightning");
    }

    /// Synchronizes all cvars and runs `CG_UpdateCvars` modification hooks:
    /// mirrors `cg_drawTeamOverlay` into `teamoverlay` and reports when
    /// `cg_forceModel` changed.
    pub fn update_cvars(&mut self, cvars: &mut CvarSystem) -> CvarUpdateReport {
        self.sync_from(cvars);

        let mut report = CvarUpdateReport::default();

        let overlay_mod = cvars.modification_count(b"cg_drawTeamOverlay");
        if self.draw_team_overlay_mod_count != overlay_mod {
            self.draw_team_overlay_mod_count = overlay_mod;
            if self.draw_team_overlay > 0 {
                cvars.set(b"teamoverlay", b"1");
                report.team_overlay = TeamOverlaySync::Enabled;
            } else {
                cvars.set(b"teamoverlay", b"0");
                report.team_overlay = TeamOverlaySync::Disabled;
            }
        }

        let force_mod = cvars.modification_count(b"cg_forceModel");
        if self.force_model_mod_count != force_mod {
            self.force_model_mod_count = force_mod;
            report.force_model = ForceModelChange::Changed;
        }

        report
    }
}

// ============================================================================
// Part 2: CGame Console Command Dispatcher (`code/cgame/cg_consolecmds.c`)
// ============================================================================

/// Local client-game console command names (`commands[]` in `code/cgame/cg_consolecmds.c`).
pub const CG_CONSOLE_COMMANDS: &[&str] = &[
    "testgun",
    "testmodel",
    "nextframe",
    "prevframe",
    "nextskin",
    "prevskin",
    "viewpos",
    "+scores",
    "-scores",
    "+zoom",
    "-zoom",
    "sizeup",
    "sizedown",
    "weapnext",
    "weapprev",
    "weapon",
    "tcmd",
    "tell_target",
    "tell_attacker",
    "startOrbit",
    "loaddeferred",
];

/// Server-forwarded commands registered for console tab completion (`CG_InitConsoleCommands`).
pub const CG_SERVER_FORWARDED_COMMANDS: &[&str] = &[
    "kill",
    "say",
    "say_team",
    "tell",
    "give",
    "god",
    "notarget",
    "noclip",
    "where",
    "team",
    "follow",
    "follownext",
    "followprev",
    "levelshot",
    "addbot",
    "setviewpos",
    "callvote",
    "vote",
    "callteamvote",
    "teamvote",
    "stats",
    "teamtask",
    "loaddefered",
];

/// Scoreboard display toggle produced by `+scores` and `-scores`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ScoreToggle {
    /// Display scoreboard and request fresh scores (`+scores`).
    Show,
    /// Hide scoreboard and begin fade-out (`-scores`).
    Hide,
}

/// Sniper zoom toggle produced by `+zoom` and `-zoom`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ZoomToggle {
    /// Engage zoom FOV transition (`+zoom`).
    ZoomIn,
    /// Release zoom FOV transition (`-zoom`).
    ZoomOut,
}

/// Client-game state snapshot read by [`dispatch_cg_console_command`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CgCommandContext {
    /// Current camera origin in world coordinates (`cg.refdef.vieworg`).
    pub view_origin: [f32; 3],
    /// Current camera yaw angle in degrees (`cg.refdefViewAngles[YAW]`).
    pub view_yaw: f32,
    /// Client slot currently under the crosshair (`CG_CrosshairPlayer`), if any.
    pub crosshair_client: Option<i32>,
    /// Client slot of the most recent attacker (`CG_LastAttacker`), if any.
    pub attacker_client: Option<i32>,
    /// Current viewport size percentage (`cg_viewsize.integer`).
    pub view_size: i32,
}

impl Default for CgCommandContext {
    fn default() -> Self {
        Self {
            view_origin: [0.0; 3],
            view_yaw: 0.0,
            crosshair_client: None,
            attacker_client: None,
            view_size: MAX_VIEWSIZE,
        }
    }
}

/// Action produced by [`dispatch_cg_console_command`] (`CG_ConsoleCommand`).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum CgConsoleAction {
    /// Toggle scoreboard visibility (`+scores` / `-scores`).
    ShowScores(ScoreToggle),
    /// Formatted current camera position `"(X Y Z) : YAW"` (`viewpos`).
    ViewPos(String),
    /// Cycle to the next selectable weapon (`weapnext`).
    WeaponNext,
    /// Cycle to the previous selectable weapon (`weapprev`).
    WeaponPrev,
    /// Select a specific weapon slot in `1..MAX_WEAPONS` (`weapon <num>`).
    WeaponSelect(i32),
    /// Toggle sniper zoom (`+zoom` / `-zoom`).
    Zoom(ZoomToggle),
    /// Clamped viewport percentage delta so `ctx.view_size + delta` lies in `30..=100` (`sizeup` / `sizedown`).
    ViewSizeDelta(i32),
    /// Server client-command `"tell <client> <msg>"` targeting the crosshair player (`tell_target`).
    TellTarget(String),
    /// Server client-command `"tell <client> <msg>"` targeting the last attacker (`tell_attacker`).
    TellAttacker(String),
    /// Server client-command `"gc <client> <cmd>"` targeting the crosshair player (`tcmd`).
    TargetCommand(String),
    /// Attach the test model as a first-person view gun (`testgun`).
    TestGun,
    /// Spawn or clear the debug test model (`testmodel [modelpath]`).
    TestModel(Option<String>),
    /// Advance the test model animation frame (`nextframe`).
    NextFrame,
    /// Step back the test model animation frame (`prevframe`).
    PrevFrame,
    /// Advance the test model skin index (`nextskin`).
    NextSkin,
    /// Step back the test model skin index (`prevskin`).
    PrevSkin,
    /// Toggle developer camera orbit mode (`startOrbit`).
    StartOrbit,
    /// Load any deferred player models immediately (`loaddeferred`).
    LoadDeferredPlayers,
    /// Recognized cgame command that intentionally performed no action (e.g., no target or invalid weapon index).
    NoOp,
    /// Command not owned by cgame; caller should forward it to the server.
    Unhandled,
}

impl CgConsoleAction {
    /// Returns whether the command was recognized locally by cgame (mirrors `CG_ConsoleCommand`'s `qboolean`).
    pub const fn is_handled(&self) -> bool {
        !matches!(self, Self::Unhandled)
    }
}

/// Parses an ASCII integer prefix matching C `atoi` semantics.
fn c_atoi_str(s: &str) -> i32 {
    let bytes = s.as_bytes();
    let mut i = 0_usize;
    while i < bytes.len() && bytes[i] <= b' ' {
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

/// Truncates `text` to at most `max_bytes` on a UTF-8 character boundary.
fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Formats `"tell <client> <message>"` within Quake III's 128-byte command buffer.
fn format_tell_command(client_num: i32, raw_args: &[u8]) -> String {
    let message = String::from_utf8_lossy(raw_args);
    let truncated_msg = truncate_utf8(&message, MAX_TELL_COMMAND_LEN);
    let formatted = format!("tell {client_num} {truncated_msg}");
    truncate_utf8(&formatted, MAX_TELL_COMMAND_LEN)
}

/// Computes the clamped viewport percentage delta for `sizeup` / `sizedown`.
fn clamped_viewsize_delta(current_size: i32, step: i32) -> i32 {
    let next = current_size
        .saturating_add(step)
        .clamp(MIN_VIEWSIZE, MAX_VIEWSIZE);
    next.saturating_sub(current_size)
}

/// Dispatches a local client-game console command line (`CG_ConsoleCommand` in
/// `code/cgame/cg_consolecmds.c`).
///
/// Command matching is ASCII case-insensitive (`Q_stricmp`). Tokenization uses
/// Quake III's [`CmdSystem`] rules (quoted strings, whitespace, and `//` /
/// `/* */` comments). Unrecognized commands return [`CgConsoleAction::Unhandled`]
/// so the client can forward them to the server.
pub fn dispatch_cg_console_command(line: &str, ctx: &CgCommandContext) -> CgConsoleAction {
    let mut cmd_sys = CmdSystem::new();
    cmd_sys.tokenize_string(Some(line.as_bytes()));
    if cmd_sys.argc() == 0 {
        return CgConsoleAction::Unhandled;
    }

    let cmd = String::from_utf8_lossy(cmd_sys.argv(0)).to_ascii_lowercase();
    match cmd.as_str() {
        "+scores" => CgConsoleAction::ShowScores(ScoreToggle::Show),
        "-scores" => CgConsoleAction::ShowScores(ScoreToggle::Hide),
        "+zoom" => CgConsoleAction::Zoom(ZoomToggle::ZoomIn),
        "-zoom" => CgConsoleAction::Zoom(ZoomToggle::ZoomOut),
        "viewpos" => {
            let x = f32_to_i32_trunc(ctx.view_origin[0]);
            let y = f32_to_i32_trunc(ctx.view_origin[1]);
            let z = f32_to_i32_trunc(ctx.view_origin[2]);
            let yaw = f32_to_i32_trunc(ctx.view_yaw);
            CgConsoleAction::ViewPos(format!("({x} {y} {z}) : {yaw}"))
        }
        "weapnext" => CgConsoleAction::WeaponNext,
        "weapprev" => CgConsoleAction::WeaponPrev,
        "weapon" => {
            if cmd_sys.argc() < 2 {
                return CgConsoleAction::NoOp;
            }
            let arg = String::from_utf8_lossy(cmd_sys.argv(1));
            let num = c_atoi_str(&arg);
            let max_weapon = i32::try_from(MAX_WEAPONS).unwrap_or(16) - 1;
            if num < 1 || num > max_weapon {
                CgConsoleAction::NoOp
            } else {
                CgConsoleAction::WeaponSelect(num)
            }
        }
        "sizeup" => {
            CgConsoleAction::ViewSizeDelta(clamped_viewsize_delta(ctx.view_size, VIEWSIZE_STEP))
        }
        "sizedown" => {
            CgConsoleAction::ViewSizeDelta(clamped_viewsize_delta(ctx.view_size, -VIEWSIZE_STEP))
        }
        "tell_target" => match ctx.crosshair_client {
            Some(client_num) if client_num >= 0 => {
                let raw_args = cmd_sys.args();
                CgConsoleAction::TellTarget(format_tell_command(client_num, &raw_args))
            }
            _ => CgConsoleAction::NoOp,
        },
        "tell_attacker" => match ctx.attacker_client {
            Some(client_num) if client_num >= 0 => {
                let raw_args = cmd_sys.args();
                CgConsoleAction::TellAttacker(format_tell_command(client_num, &raw_args))
            }
            _ => CgConsoleAction::NoOp,
        },
        "tcmd" => match ctx.crosshair_client {
            Some(client_num) if client_num >= 0 => {
                let arg = String::from_utf8_lossy(cmd_sys.argv(1));
                let cmd_num = c_atoi_str(&arg);
                CgConsoleAction::TargetCommand(format!("gc {client_num} {cmd_num}"))
            }
            _ => CgConsoleAction::NoOp,
        },
        "testgun" => CgConsoleAction::TestGun,
        "testmodel" => {
            if cmd_sys.argc() < 2 {
                CgConsoleAction::TestModel(None)
            } else {
                let model = String::from_utf8_lossy(cmd_sys.argv(1)).into_owned();
                if model.is_empty() {
                    CgConsoleAction::TestModel(None)
                } else {
                    CgConsoleAction::TestModel(Some(model))
                }
            }
        }
        "nextframe" => CgConsoleAction::NextFrame,
        "prevframe" => CgConsoleAction::PrevFrame,
        "nextskin" => CgConsoleAction::NextSkin,
        "prevskin" => CgConsoleAction::PrevSkin,
        "startorbit" => CgConsoleAction::StartOrbit,
        "loaddeferred" => CgConsoleAction::LoadDeferredPlayers,
        _ => CgConsoleAction::Unhandled,
    }
}

// ============================================================================
// Part 3: Particle System (`code/cgame/cg_particles.c`)
// ============================================================================

/// Visual and geometric category of a particle (`particle_type_t` in `cg_particles.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ParticleType {
    /// Camera-aligned expanding and fading smoke puff (`P_SMOKE`).
    #[default]
    Smoke,
    /// Camera-aligned underwater bubble quad (`P_BUBBLE`).
    Bubble,
    /// Camera-aligned weather snow particle (`P_WEATHER`).
    Snow,
    /// Camera-aligned emissive spark/debris quad (`CG_ParticleSparks`).
    Spark,
    /// Camera-aligned blood droplet quad (`P_BLEED` / `CG_Particle_Bleed`).
    Blood,
    /// Horizontal ground-plane smoke/decal quad parallel to the world XY plane (`P_FLAT`).
    FlatSmoke,
}

/// Single particle entry managed by [`ParticlePool`] (`cparticle_t` in `cg_particles.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// Visual/geometric rendering class.
    pub p_type: ParticleType,
    /// Renderer shader handle passed to [`RefExport::add_poly_to_scene`].
    pub shader: QHandle,
    /// Spawn timestamp in milliseconds (`p->time`).
    pub time_ms: i32,
    /// Expiration timestamp in milliseconds (`p->endtime`).
    pub end_time_ms: i32,
    /// Initial world-space origin at `time_ms` (`p->org`).
    pub origin: [f32; 3],
    /// Initial world-space velocity in units per second (`p->vel`).
    pub velocity: [f32; 3],
    /// Constant world-space acceleration in units per second squared (`p->accel`).
    pub accel: [f32; 3],
    /// Linear RGBA color tint in `0.0..=1.0` (`color[3]` multiplies interpolated alpha).
    pub color: [f32; 4],
    /// Initial half-width in world units (`p->width`).
    pub width: f32,
    /// Initial half-height in world units (`p->height`).
    pub height: f32,
    /// Final half-width at `end_time_ms` in world units (`p->endwidth`).
    pub end_width: f32,
    /// Final half-height at `end_time_ms` in world units (`p->endheight`).
    pub end_height: f32,
    /// In-plane rotation angle in degrees (`p->roll`).
    pub roll: f32,
    /// Initial opacity in `0.0..=1.0` (`p->alpha`).
    pub alpha: f32,
    /// Final opacity at `end_time_ms` in `0.0..=1.0`.
    pub end_alpha: f32,
}

impl Default for Particle {
    fn default() -> Self {
        Self {
            p_type: ParticleType::Smoke,
            shader: QHandle::INVALID,
            time_ms: 0,
            end_time_ms: 0,
            origin: [0.0; 3],
            velocity: [0.0; 3],
            accel: [0.0; 3],
            color: [1.0, 1.0, 1.0, 1.0],
            width: 4.0,
            height: 4.0,
            end_width: 4.0,
            end_height: 4.0,
            roll: 0.0,
            alpha: 1.0,
            end_alpha: 0.0,
        }
    }
}

impl Particle {
    /// Returns whether this particle has expired at `now_ms`.
    pub const fn is_expired(&self, now_ms: i32) -> bool {
        self.end_time_ms <= self.time_ms || now_ms >= self.end_time_ms
    }

    /// Evaluates the kinematic position `p = o + v*t + 0.5*a*t^2` at `now_ms`.
    pub fn evaluate_position(&self, now_ms: i32) -> [f32; 3] {
        let dt_ms = i64::from(now_ms) - i64::from(self.time_ms);
        let dt_sec = i64_to_f32(dt_ms) * 0.001;
        let half_dt_sq = 0.5 * dt_sec * dt_sec;
        [
            self.origin[0] + self.velocity[0] * dt_sec + self.accel[0] * half_dt_sq,
            self.origin[1] + self.velocity[1] * dt_sec + self.accel[1] * half_dt_sq,
            self.origin[2] + self.velocity[2] * dt_sec + self.accel[2] * half_dt_sq,
        ]
    }

    /// Computes normalized lifetime progress in `0.0..=1.0` at `now_ms`.
    pub fn lifetime_fraction(&self, now_ms: i32) -> f32 {
        let duration = i64::from(self.end_time_ms) - i64::from(self.time_ms);
        if duration <= 0 {
            return 1.0;
        }
        let elapsed = i64::from(now_ms) - i64::from(self.time_ms);
        (i64_to_f32(elapsed) / i64_to_f32(duration)).clamp(0.0, 1.0)
    }

    /// Interpolates `(width, height)` at `now_ms`.
    pub fn evaluate_size(&self, now_ms: i32) -> (f32, f32) {
        let frac = self.lifetime_fraction(now_ms);
        let width = self.width + frac * (self.end_width - self.width);
        let height = self.height + frac * (self.end_height - self.height);
        (width, height)
    }

    /// Interpolates final effective opacity (`lerp(alpha, end_alpha, frac) * color[3]`) at `now_ms`.
    pub fn evaluate_alpha(&self, now_ms: i32) -> f32 {
        let frac = self.lifetime_fraction(now_ms);
        let interp = self.alpha + frac * (self.end_alpha - self.alpha);
        (interp * self.color[3]).clamp(0.0, 1.0)
    }
}

/// Builds a 4-vertex quad centered on `pos` spanning `[-width, +width]` along
/// `basis_right` and `[-height, +height]` along `basis_up`, rotated in-plane by
/// `roll_deg` degrees.
fn build_particle_quad(
    pos: [f32; 3],
    basis_right: [f32; 3],
    basis_up: [f32; 3],
    width: f32,
    height: f32,
    roll_deg: f32,
    modulate: [u8; 4],
) -> [PolyVert; 4] {
    let (right, up) = if roll_deg == 0.0 {
        (basis_right, basis_up)
    } else {
        let (sin_r, cos_r) = deg_to_rad_f32(roll_deg).sin_cos();
        let r = [
            basis_right[0] * cos_r + basis_up[0] * sin_r,
            basis_right[1] * cos_r + basis_up[1] * sin_r,
            basis_right[2] * cos_r + basis_up[2] * sin_r,
        ];
        let u = [
            -basis_right[0] * sin_r + basis_up[0] * cos_r,
            -basis_right[1] * sin_r + basis_up[1] * cos_r,
            -basis_right[2] * sin_r + basis_up[2] * cos_r,
        ];
        (r, u)
    };

    let bottom = vector_ma(&pos, -height, &up);
    let top = vector_ma(&pos, height, &up);

    [
        PolyVert {
            xyz: vector_ma(&bottom, -width, &right),
            st: [0.0, 0.0],
            modulate,
        },
        PolyVert {
            xyz: vector_ma(&bottom, width, &right),
            st: [0.0, 1.0],
            modulate,
        },
        PolyVert {
            xyz: vector_ma(&top, width, &right),
            st: [1.0, 1.0],
            modulate,
        },
        PolyVert {
            xyz: vector_ma(&top, -width, &right),
            st: [1.0, 0.0],
            modulate,
        },
    ]
}

/// Fixed-capacity client-side particle pool (`code/cgame/cg_particles.c`).
///
/// Stores up to [`MAX_PARTICLES`] (`1024`) active [`Particle`] instances.
/// Spawning past capacity recycles the oldest particle (lowest `time_ms`,
/// breaking ties by earliest insertion order).
#[derive(Clone, Debug)]
pub struct ParticlePool {
    particles: VecDeque<Particle>,
    rng_seed: i32,
}

impl Default for ParticlePool {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> IntoIterator for &'a ParticlePool {
    type Item = &'a Particle;
    type IntoIter = std::collections::vec_deque::Iter<'a, Particle>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl ParticlePool {
    /// Creates an empty particle pool (`CG_ClearParticles`).
    pub fn new() -> Self {
        Self {
            particles: VecDeque::with_capacity(MAX_PARTICLES),
            rng_seed: DEFAULT_PARTICLE_SEED,
        }
    }

    /// Creates an empty particle pool with an explicit deterministic PRNG seed.
    pub fn with_seed(seed: i32) -> Self {
        Self {
            particles: VecDeque::with_capacity(MAX_PARTICLES),
            rng_seed: seed,
        }
    }

    /// Removes all active particles and resets the emitter PRNG (`CG_ClearParticles`).
    pub fn clear(&mut self) {
        self.particles.clear();
        self.rng_seed = DEFAULT_PARTICLE_SEED;
    }

    /// Returns the number of currently active particles.
    pub fn len(&self) -> usize {
        self.particles.len()
    }

    /// Returns whether no particles are active.
    pub fn is_empty(&self) -> bool {
        self.particles.is_empty()
    }

    /// Iterates over all currently active particles in insertion order.
    pub fn iter(&self) -> std::collections::vec_deque::Iter<'_, Particle> {
        self.particles.iter()
    }

    /// Inserts a particle into the pool, recycling the oldest entry when at
    /// [`MAX_PARTICLES`].
    pub fn spawn(&mut self, particle: Particle) {
        if self.particles.len() >= MAX_PARTICLES {
            let mut oldest_idx = 0_usize;
            let mut oldest_time = i32::MAX;
            for (idx, existing) in self.particles.iter().enumerate() {
                if existing.time_ms < oldest_time {
                    oldest_time = existing.time_ms;
                    oldest_idx = idx;
                }
            }
            if oldest_idx == 0 {
                let _ = self.particles.pop_front();
            } else {
                let _ = self.particles.remove(oldest_idx);
            }
        }
        self.particles.push_back(particle);
    }

    /// Spawns a rising, expanding smoke cloud (`CG_ParticleSmoke` / `CG_ParticleImpactSmokePuff`).
    ///
    /// Returns the number of particles spawned (`count`).
    pub fn spawn_smoke_cloud(
        &mut self,
        shader: QHandle,
        origin: [f32; 3],
        now_ms: i32,
        duration_ms: i32,
        count: usize,
    ) -> usize {
        let clamped_dur = duration_ms.max(1);
        for _ in 0..count {
            let jitter_x = q_crandom(&mut self.rng_seed) * 6.0;
            let jitter_y = q_crandom(&mut self.rng_seed) * 6.0;
            let jitter_z = q_crandom(&mut self.rng_seed) * 4.0;
            let vel_x = q_crandom(&mut self.rng_seed) * 12.0;
            let vel_y = q_crandom(&mut self.rng_seed) * 12.0;
            let vel_z = 10.0 + q_random(&mut self.rng_seed) * 15.0;
            let start_size = 8.0 + q_random(&mut self.rng_seed) * 4.0;
            let roll = q_crandom(&mut self.rng_seed) * 179.0;

            self.spawn(Particle {
                p_type: ParticleType::Smoke,
                shader,
                time_ms: now_ms,
                end_time_ms: now_ms.saturating_add(clamped_dur),
                origin: [
                    origin[0] + jitter_x,
                    origin[1] + jitter_y,
                    origin[2] + jitter_z,
                ],
                velocity: [vel_x, vel_y, vel_z],
                accel: [0.0, 0.0, 5.0],
                color: [0.8, 0.8, 0.8, 1.0],
                width: start_size,
                height: start_size,
                end_width: start_size * 3.0,
                end_height: start_size * 3.0,
                roll,
                alpha: 0.5,
                end_alpha: 0.0,
            });
        }
        count
    }

    /// Spawns a burst of gravity-affected sparks radiating along `normal`
    /// (`CG_ParticleSparks` / `CG_ParticleBulletDebris`).
    ///
    /// Returns the number of particles spawned (`count`).
    pub fn spawn_spark_burst(
        &mut self,
        shader: QHandle,
        origin: [f32; 3],
        normal: [f32; 3],
        now_ms: i32,
        duration_ms: i32,
        count: usize,
    ) -> usize {
        let (len, unit_normal) = vector_normalize2(&normal);
        let dir = if len > 0.0 {
            unit_normal
        } else {
            [0.0, 0.0, 1.0]
        };
        let clamped_dur = duration_ms.max(1);

        for _ in 0..count {
            let speed = 60.0 + q_random(&mut self.rng_seed) * 80.0;
            let spread_x = q_crandom(&mut self.rng_seed) * 40.0;
            let spread_y = q_crandom(&mut self.rng_seed) * 40.0;
            let spread_z = q_crandom(&mut self.rng_seed) * 40.0;
            let roll = q_crandom(&mut self.rng_seed) * 179.0;

            self.spawn(Particle {
                p_type: ParticleType::Spark,
                shader,
                time_ms: now_ms,
                end_time_ms: now_ms.saturating_add(clamped_dur),
                origin,
                velocity: [
                    dir[0] * speed + spread_x,
                    dir[1] * speed + spread_y,
                    dir[2] * speed + spread_z,
                ],
                accel: [0.0, 0.0, -60.0],
                color: [1.0, 0.85, 0.3, 1.0],
                width: 1.0,
                height: 1.0,
                end_width: 0.25,
                end_height: 0.25,
                roll,
                alpha: 1.0,
                end_alpha: 0.0,
            });
        }
        count
    }

    /// Spawns a directional spray of blood droplets falling under
    /// [`PARTICLE_GRAVITY`] (`CG_Particle_Bleed` / `CG_ParticleBloodCloud`).
    ///
    /// Returns the number of particles spawned (`count`).
    pub fn spawn_blood_spray(
        &mut self,
        shader: QHandle,
        origin: [f32; 3],
        dir: [f32; 3],
        now_ms: i32,
        duration_ms: i32,
        count: usize,
    ) -> usize {
        let (len, unit_dir) = vector_normalize2(&dir);
        let spray_dir = if len > 0.0 { unit_dir } else { [0.0; 3] };
        let clamped_dur = duration_ms.max(1);

        for _ in 0..count {
            let jitter_x = q_crandom(&mut self.rng_seed) * 3.0;
            let jitter_y = q_crandom(&mut self.rng_seed) * 3.0;
            let jitter_z = q_crandom(&mut self.rng_seed) * 3.0;
            let speed = 40.0 + q_random(&mut self.rng_seed) * 60.0;
            let spread_x = q_crandom(&mut self.rng_seed) * 30.0;
            let spread_y = q_crandom(&mut self.rng_seed) * 30.0;
            let spread_z = q_crandom(&mut self.rng_seed) * 30.0;
            let end_size = 6.0 + q_random(&mut self.rng_seed) * 2.0;
            let roll = q_random(&mut self.rng_seed) * 179.0;

            self.spawn(Particle {
                p_type: ParticleType::Blood,
                shader,
                time_ms: now_ms,
                end_time_ms: now_ms.saturating_add(clamped_dur),
                origin: [
                    origin[0] + jitter_x,
                    origin[1] + jitter_y,
                    origin[2] + jitter_z,
                ],
                velocity: [
                    spray_dir[0] * speed + spread_x,
                    spray_dir[1] * speed + spread_y,
                    spray_dir[2] * speed + spread_z - 20.0,
                ],
                accel: [0.0, 0.0, -PARTICLE_GRAVITY],
                color: [111.0 / 255.0, 19.0 / 255.0, 9.0 / 255.0, 1.0],
                width: 4.0,
                height: 4.0,
                end_width: end_size,
                end_height: end_size,
                roll,
                alpha: 0.75,
                end_alpha: 0.0,
            });
        }
        count
    }

    /// Expires completed particles, simulates kinematics, builds camera-aligned
    /// billboard (or flat XY-plane) quads, and submits them via
    /// [`RefExport::add_poly_to_scene`] (`CG_AddParticles` /
    /// `CG_AddParticleToScene`).
    ///
    /// Returns the number of particle polygons submitted to `renderer`.
    pub fn add_particles(
        &mut self,
        now_ms: i32,
        view_origin: [f32; 3],
        view_axis: [[f32; 3]; 3],
        renderer: &mut impl RefExport,
    ) -> usize {
        self.particles.retain(|p| !p.is_expired(now_ms));

        let mut submitted = 0_usize;
        for p in &self.particles {
            if now_ms < p.time_ms || !p.shader.is_valid() {
                continue;
            }

            let pos = p.evaluate_position(now_ms);
            if matches!(p.p_type, ParticleType::Snow | ParticleType::Bubble)
                && vector_length(&vector_subtract(&pos, &view_origin)) > PARTICLE_MAX_WEATHER_DIST
            {
                continue;
            }

            let (width, height) = p.evaluate_size(now_ms);
            let alpha = p.evaluate_alpha(now_ms);
            if width <= 0.0 || height <= 0.0 || alpha <= 0.0 {
                continue;
            }

            let modulate = [
                f32_to_u8_clamped(p.color[0] * 255.0),
                f32_to_u8_clamped(p.color[1] * 255.0),
                f32_to_u8_clamped(p.color[2] * 255.0),
                f32_to_u8_clamped(alpha * 255.0),
            ];

            let (basis_right, basis_up) = match p.p_type {
                ParticleType::FlatSmoke => ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
                ParticleType::Smoke
                | ParticleType::Bubble
                | ParticleType::Snow
                | ParticleType::Spark
                | ParticleType::Blood => (view_axis[1], view_axis[2]),
            };

            let quad =
                build_particle_quad(pos, basis_right, basis_up, width, height, p.roll, modulate);
            renderer.add_poly_to_scene(p.shader, &quad);
            submitted += 1;
        }

        submitted
    }
}
