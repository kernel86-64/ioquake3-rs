//! Q3UI 3D player model preview animation controller (`code/q3_ui/ui_players.c`).
//!
//! Ports Quake III Arena's menu player preview subsystem (`UI_PlayerInfo_SetModel`,
//! `UI_PlayerInfo_SetInfo`, `UI_DrawPlayer`, `UI_PlayerAngles`, `UI_RunLerpFrame`,
//! `UI_ParseAnimationFile`, and `UI_SwingAngles`) into a pure, deterministic Rust
//! state machine with no global mutable state (`dp_realtime`, `jumpHeight`, `uis`).
//!
//! Each call to [`UiPlayerPreviewState::compute_frame`] advances the weapon switch,
//! attack, gesture, and jump state machines, splits view and movement angles across
//! the hierarchical `legs -> torso -> head` tag chain, interpolates MD3 frames via
//! [`UiLerpFrame`], and returns a [`UiPlayerRenderPose`] ready for `RefExport`.

use std::fmt;

use ioq3_qcommon::q_math::{
    angle_mod, angle_subtract, angle_vectors, angles_subtract, angles_to_axis, q_fabs,
    vector_subtract,
};
use ioq3_qcommon::q_shared::Parser;

// =============================================================================
// Constants (`code/q3_ui/ui_players.c` & `code/game/bg_public.h`)
// =============================================================================

/// Number of classic Quake III Arena player animations (`BOTH_DEATH1..=LEGS_TURN`).
pub const MAX_ANIMATIONS: usize = 25;

/// Toggle bit flipped on animation transitions so restarting the same sequence is detected
/// (`ANIM_TOGGLEBIT` in `bg_public.h`).
pub const ANIM_TOGGLEBIT: i32 = 128;

/// Base angular swing speed in degrees per millisecond (`SWINGSPEED` in `ui_players.c`).
pub const SWING_SPEED: f32 = 0.3;

/// Duration of the torso taunt/gesture sequence in milliseconds (`UI_TIMER_GESTURE`).
pub const UI_TIMER_GESTURE: i32 = 2300;

/// Duration of the airborne jump arc in milliseconds (`UI_TIMER_JUMP`).
pub const UI_TIMER_JUMP: i32 = 1000;

/// Duration of the post-jump landing crouch in milliseconds (`UI_TIMER_LAND`).
pub const UI_TIMER_LAND: i32 = 130;

/// Duration of each weapon drop or weapon raise phase in milliseconds (`UI_TIMER_WEAPON_SWITCH`).
pub const UI_TIMER_WEAPON_SWITCH: i32 = 300;

/// Duration of the torso weapon attack sequence in milliseconds (`UI_TIMER_ATTACK`).
pub const UI_TIMER_ATTACK: i32 = 500;

/// Duration of the weapon muzzle flash visibility window in milliseconds (`UI_TIMER_MUZZLE_FLASH`).
pub const UI_TIMER_MUZZLE_FLASH: i32 = 20;

/// Debounce delay in milliseconds before a `set_info` weapon change begins dropping (`UI_TIMER_WEAPON_DELAY`).
pub const UI_TIMER_WEAPON_DELAY: i32 = 250;

/// Peak vertical jump offset in virtual 640x480 screen units (`JUMP_HEIGHT` in `ui_players.c`).
pub const JUMP_HEIGHT: f32 = 56.0;

/// Spinning weapon barrel speed in degrees per millisecond (`SPIN_SPEED` in `ui_players.c`).
pub const SPIN_SPEED: f32 = 0.9;

/// Spinning weapon barrel coast-down duration in milliseconds (`COAST_TIME` in `ui_players.c`).
pub const COAST_TIME: i32 = 1000;

/// Fallback Quake III Arena player model name when an empty string is supplied.
pub const DEFAULT_MODEL_NAME: &str = "sarge";

/// Fallback Quake III Arena player skin name when no `/skin` suffix is supplied.
pub const DEFAULT_SKIN_NAME: &str = "default";

/// Pitch index in `[pitch, yaw, roll]` Euler angle triples (`PITCH` in `q_shared.h`).
pub const PITCH: usize = 0;

/// Yaw index in `[pitch, yaw, roll]` Euler angle triples (`YAW` in `q_shared.h`).
pub const YAW: usize = 1;

/// Roll index in `[pitch, yaw, roll]` Euler angle triples (`ROLL` in `q_shared.h`).
pub const ROLL: usize = 2;

/// Maximum forward clamping delta in `UI_RunLerpFrame` (`dp_realtime + 200`).
const MAX_FRAME_TIME_LEAD_MS: i32 = 200;

/// Torso yaw swing trigger threshold in degrees (`UI_PlayerAngles`).
const TORSO_YAW_SWING_TOLERANCE: f32 = 25.0;

/// Torso yaw maximum lag clamp in degrees (`UI_PlayerAngles`).
const TORSO_YAW_CLAMP_TOLERANCE: f32 = 90.0;

/// Legs yaw swing trigger threshold in degrees (`UI_PlayerAngles`).
const LEGS_YAW_SWING_TOLERANCE: f32 = 40.0;

/// Legs yaw maximum lag clamp in degrees (`UI_PlayerAngles`).
const LEGS_YAW_CLAMP_TOLERANCE: f32 = 90.0;

/// Torso pitch swing trigger threshold in degrees (`UI_PlayerAngles`).
const TORSO_PITCH_SWING_TOLERANCE: f32 = 15.0;

/// Torso pitch maximum lag clamp in degrees (`UI_PlayerAngles`).
const TORSO_PITCH_CLAMP_TOLERANCE: f32 = 30.0;

/// Torso pitch swing speed in degrees per millisecond (`UI_PlayerAngles`).
const TORSO_PITCH_SWING_SPEED: f32 = 0.1;

/// Player bounding-box minimum coordinates used to frame the preview camera (`UI_DrawPlayer`).
const PLAYER_PREVIEW_MINS: [f32; 3] = [-16.0, -16.0, -24.0];

/// Player bounding-box maximum coordinates used to frame the preview camera (`UI_DrawPlayer`).
const PLAYER_PREVIEW_MAXS: [f32; 3] = [16.0, 16.0, 32.0];

// =============================================================================
// Numeric Conversion Helpers (matching C float/int truncation rules)
// =============================================================================

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "C converts millisecond integer deltas to float for swing and backlerp math"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C truncates 1000.0f / fps toward zero into integer frameLerp milliseconds"
)]
const fn f32_to_i32(value: f32) -> i32 {
    value as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C evaluates trig expressions in double and narrows to float"
)]
const fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

// =============================================================================
// Enums (`animNumber_t`, `weapon_t`, and Type-Driven State Enums)
// =============================================================================

/// All 25 classic Quake III Arena player animations (`animNumber_t` in `bg_public.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiPlayerAnim {
    /// First death sequence (`BOTH_DEATH1`, index `0`).
    BothDeath1,
    /// Resting pose after first death (`BOTH_DEAD1`, index `1`).
    BothDead1,
    /// Second death sequence (`BOTH_DEATH2`, index `2`).
    BothDeath2,
    /// Resting pose after second death (`BOTH_DEAD2`, index `3`).
    BothDead2,
    /// Third death sequence (`BOTH_DEATH3`, index `4`).
    BothDeath3,
    /// Resting pose after third death (`BOTH_DEAD3`, index `5`).
    BothDead3,
    /// Upper-body taunt/gesture (`TORSO_GESTURE`, index `6`).
    TorsoGesture,
    /// Primary ranged weapon firing pose (`TORSO_ATTACK`, index `7`).
    TorsoAttack,
    /// Melee/gauntlet attack pose (`TORSO_ATTACK2`, index `8`).
    TorsoAttack2,
    /// Lowering current weapon during switch (`TORSO_DROP`, index `9`).
    TorsoDrop,
    /// Raising newly selected weapon during switch (`TORSO_RAISE`, index `10`).
    TorsoRaise,
    /// Default standing stance holding a firearm (`TORSO_STAND`, index `11`).
    TorsoStand,
    /// Standing stance holding the gauntlet or unarmed (`TORSO_STAND2`, index `12`).
    TorsoStand2,
    /// Crouched walking legs cycle (`LEGS_WALKCR`, index `13`).
    LegsWalkCr,
    /// Upright walking legs cycle (`LEGS_WALK`, index `14`).
    LegsWalk,
    /// Running legs cycle (`LEGS_RUN`, index `15`).
    LegsRun,
    /// Backward running legs cycle (`LEGS_BACK`, index `16`).
    LegsBack,
    /// Swimming legs cycle (`LEGS_SWIM`, index `17`).
    LegsSwim,
    /// Forward jump legs pose (`LEGS_JUMP`, index `18`).
    LegsJump,
    /// Forward landing legs pose (`LEGS_LAND`, index `19`).
    LegsLand,
    /// Backward jump legs pose (`LEGS_JUMPB`, index `20`).
    LegsJumpB,
    /// Backward landing legs pose (`LEGS_LANDB`, index `21`).
    LegsLandB,
    /// Standing idle legs cycle (`LEGS_IDLE`, index `22`).
    LegsIdle,
    /// Crouched idle legs cycle (`LEGS_IDLECR`, index `23`).
    LegsIdleCr,
    /// Turning-in-place feet shuffle cycle (`LEGS_TURN`, index `24`).
    LegsTurn,
}

impl UiPlayerAnim {
    /// All 25 player animations in exact `animation.cfg` row order.
    pub const ALL: [Self; MAX_ANIMATIONS] = [
        Self::BothDeath1,
        Self::BothDead1,
        Self::BothDeath2,
        Self::BothDead2,
        Self::BothDeath3,
        Self::BothDead3,
        Self::TorsoGesture,
        Self::TorsoAttack,
        Self::TorsoAttack2,
        Self::TorsoDrop,
        Self::TorsoRaise,
        Self::TorsoStand,
        Self::TorsoStand2,
        Self::LegsWalkCr,
        Self::LegsWalk,
        Self::LegsRun,
        Self::LegsBack,
        Self::LegsSwim,
        Self::LegsJump,
        Self::LegsLand,
        Self::LegsJumpB,
        Self::LegsLandB,
        Self::LegsIdle,
        Self::LegsIdleCr,
        Self::LegsTurn,
    ];

    /// Returns the zero-based table index (`0..MAX_ANIMATIONS`) into an animation array.
    pub const fn index(self) -> usize {
        match self {
            Self::BothDeath1 => 0,
            Self::BothDead1 => 1,
            Self::BothDeath2 => 2,
            Self::BothDead2 => 3,
            Self::BothDeath3 => 4,
            Self::BothDead3 => 5,
            Self::TorsoGesture => 6,
            Self::TorsoAttack => 7,
            Self::TorsoAttack2 => 8,
            Self::TorsoDrop => 9,
            Self::TorsoRaise => 10,
            Self::TorsoStand => 11,
            Self::TorsoStand2 => 12,
            Self::LegsWalkCr => 13,
            Self::LegsWalk => 14,
            Self::LegsRun => 15,
            Self::LegsBack => 16,
            Self::LegsSwim => 17,
            Self::LegsJump => 18,
            Self::LegsLand => 19,
            Self::LegsJumpB => 20,
            Self::LegsLandB => 21,
            Self::LegsIdle => 22,
            Self::LegsIdleCr => 23,
            Self::LegsTurn => 24,
        }
    }

    /// Returns the raw integer animation number (`0..25`) without [`ANIM_TOGGLEBIT`].
    pub const fn raw_number(self) -> i32 {
        match self {
            Self::BothDeath1 => 0,
            Self::BothDead1 => 1,
            Self::BothDeath2 => 2,
            Self::BothDead2 => 3,
            Self::BothDeath3 => 4,
            Self::BothDead3 => 5,
            Self::TorsoGesture => 6,
            Self::TorsoAttack => 7,
            Self::TorsoAttack2 => 8,
            Self::TorsoDrop => 9,
            Self::TorsoRaise => 10,
            Self::TorsoStand => 11,
            Self::TorsoStand2 => 12,
            Self::LegsWalkCr => 13,
            Self::LegsWalk => 14,
            Self::LegsRun => 15,
            Self::LegsBack => 16,
            Self::LegsSwim => 17,
            Self::LegsJump => 18,
            Self::LegsLand => 19,
            Self::LegsJumpB => 20,
            Self::LegsLandB => 21,
            Self::LegsIdle => 22,
            Self::LegsIdleCr => 23,
            Self::LegsTurn => 24,
        }
    }

    /// Resolves a zero-based index (`0..MAX_ANIMATIONS`) into a [`UiPlayerAnim`].
    pub const fn from_index(index: usize) -> Option<Self> {
        if index < MAX_ANIMATIONS {
            Some(Self::ALL[index])
        } else {
            None
        }
    }

    /// Resolves a raw animation number (masking off [`ANIM_TOGGLEBIT`]) into a [`UiPlayerAnim`].
    pub const fn from_raw(anim_number: i32) -> Option<Self> {
        let base = anim_number & !ANIM_TOGGLEBIT;
        match base {
            0 => Some(Self::BothDeath1),
            1 => Some(Self::BothDead1),
            2 => Some(Self::BothDeath2),
            3 => Some(Self::BothDead2),
            4 => Some(Self::BothDeath3),
            5 => Some(Self::BothDead3),
            6 => Some(Self::TorsoGesture),
            7 => Some(Self::TorsoAttack),
            8 => Some(Self::TorsoAttack2),
            9 => Some(Self::TorsoDrop),
            10 => Some(Self::TorsoRaise),
            11 => Some(Self::TorsoStand),
            12 => Some(Self::TorsoStand2),
            13 => Some(Self::LegsWalkCr),
            14 => Some(Self::LegsWalk),
            15 => Some(Self::LegsRun),
            16 => Some(Self::LegsBack),
            17 => Some(Self::LegsSwim),
            18 => Some(Self::LegsJump),
            19 => Some(Self::LegsLand),
            20 => Some(Self::LegsJumpB),
            21 => Some(Self::LegsLandB),
            22 => Some(Self::LegsIdle),
            23 => Some(Self::LegsIdleCr),
            24 => Some(Self::LegsTurn),
            _ => None,
        }
    }
}

/// Selectable Quake III Arena weapons (`WP_GAUNTLET..=WP_BFG` in `bg_public.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiWeaponId {
    /// Gauntlet (`WP_GAUNTLET = 1`).
    Gauntlet,
    /// Machinegun (`WP_MACHINEGUN = 2`, default UI preview weapon).
    #[default]
    Machinegun,
    /// Shotgun (`WP_SHOTGUN = 3`).
    Shotgun,
    /// Grenade Launcher (`WP_GRENADE_LAUNCHER = 4`).
    GrenadeLauncher,
    /// Rocket Launcher (`WP_ROCKET_LAUNCHER = 5`).
    RocketLauncher,
    /// Lightning Gun (`WP_LIGHTNING = 6`).
    Lightning,
    /// Railgun (`WP_RAILGUN = 7`).
    Railgun,
    /// Plasma Gun (`WP_PLASMAGUN = 8`).
    Plasmagun,
    /// BFG10K (`WP_BFG = 9`).
    Bfg,
}

impl UiWeaponId {
    /// All nine classic Quake III Arena weapons in slot order.
    pub const ALL: [Self; 9] = [
        Self::Gauntlet,
        Self::Machinegun,
        Self::Shotgun,
        Self::GrenadeLauncher,
        Self::RocketLauncher,
        Self::Lightning,
        Self::Railgun,
        Self::Plasmagun,
        Self::Bfg,
    ];

    /// Returns the Q3A `weapon_t` numeric ID (`1..=9`).
    pub const fn raw_id(self) -> i32 {
        match self {
            Self::Gauntlet => 1,
            Self::Machinegun => 2,
            Self::Shotgun => 3,
            Self::GrenadeLauncher => 4,
            Self::RocketLauncher => 5,
            Self::Lightning => 6,
            Self::Railgun => 7,
            Self::Plasmagun => 8,
            Self::Bfg => 9,
        }
    }

    /// Converts a Q3A `weapon_t` integer (`1..=9`) into a [`UiWeaponId`].
    pub const fn from_raw(id: i32) -> Option<Self> {
        match id {
            1 => Some(Self::Gauntlet),
            2 => Some(Self::Machinegun),
            3 => Some(Self::Shotgun),
            4 => Some(Self::GrenadeLauncher),
            5 => Some(Self::RocketLauncher),
            6 => Some(Self::Lightning),
            7 => Some(Self::Railgun),
            8 => Some(Self::Plasmagun),
            9 => Some(Self::Bfg),
            _ => None,
        }
    }

    /// Reports whether this weapon uses the melee upper-body stance (`TORSO_STAND2` / `TORSO_ATTACK2`).
    pub const fn uses_melee_stance(self) -> bool {
        matches!(self, Self::Gauntlet)
    }

    /// Reports whether this weapon attaches a rotating `_barrel.md3` sub-model (`ui_players.c`).
    pub const fn has_spinning_barrel(self) -> bool {
        matches!(self, Self::Gauntlet | Self::Machinegun | Self::Bfg)
    }

    /// Returns the world MD3 path for this weapon (`bg_misc.c`).
    pub const fn world_model_path(self) -> &'static str {
        match self {
            Self::Gauntlet => "models/weapons2/gauntlet/gauntlet.md3",
            Self::Machinegun => "models/weapons2/machinegun/machinegun.md3",
            Self::Shotgun => "models/weapons2/shotgun/shotgun.md3",
            Self::GrenadeLauncher => "models/weapons2/grenadel/grenadel.md3",
            Self::RocketLauncher => "models/weapons2/rocketl/rocketl.md3",
            Self::Lightning => "models/weapons2/lightning/lightning.md3",
            Self::Railgun => "models/weapons2/railgun/railgun.md3",
            Self::Plasmagun => "models/weapons2/plasma/plasma.md3",
            Self::Bfg => "models/weapons2/bfg/bfg.md3",
        }
    }

    /// Returns the spinning barrel MD3 path if this weapon has one (`UI_PlayerInfo_SetWeapon`).
    pub const fn barrel_model_path(self) -> Option<&'static str> {
        match self {
            Self::Gauntlet => Some("models/weapons2/gauntlet/gauntlet_barrel.md3"),
            Self::Machinegun => Some("models/weapons2/machinegun/machinegun_barrel.md3"),
            Self::Bfg => Some("models/weapons2/bfg/bfg_barrel.md3"),
            Self::Shotgun
            | Self::GrenadeLauncher
            | Self::RocketLauncher
            | Self::Lightning
            | Self::Railgun
            | Self::Plasmagun => None,
        }
    }

    /// Returns the muzzle flash MD3 path for this weapon (`UI_PlayerInfo_SetWeapon`).
    pub const fn flash_model_path(self) -> &'static str {
        match self {
            Self::Gauntlet => "models/weapons2/gauntlet/gauntlet_flash.md3",
            Self::Machinegun => "models/weapons2/machinegun/machinegun_flash.md3",
            Self::Shotgun => "models/weapons2/shotgun/shotgun_flash.md3",
            Self::GrenadeLauncher => "models/weapons2/grenadel/grenadel_flash.md3",
            Self::RocketLauncher => "models/weapons2/rocketl/rocketl_flash.md3",
            Self::Lightning => "models/weapons2/lightning/lightning_flash.md3",
            Self::Railgun => "models/weapons2/railgun/railgun_flash.md3",
            Self::Plasmagun => "models/weapons2/plasma/plasma_flash.md3",
            Self::Bfg => "models/weapons2/bfg/bfg_flash.md3",
        }
    }

    /// Returns the RGB dynamic light color emitted during a muzzle flash (`UI_PlayerInfo_SetWeapon`).
    pub const fn flash_dlight_color(self) -> [f32; 3] {
        match self {
            Self::Gauntlet | Self::Lightning | Self::Plasmagun => [0.6, 0.6, 1.0],
            Self::Machinegun | Self::Shotgun => [1.0, 1.0, 0.0],
            Self::GrenadeLauncher => [1.0, 0.7, 0.5],
            Self::RocketLauncher => [1.0, 0.75, 0.0],
            Self::Railgun => [1.0, 0.5, 0.0],
            Self::Bfg => [1.0, 0.7, 1.0],
        }
    }
}

/// High-level upper-body action state for the UI player preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiTorsoAction {
    /// Standing ready with the equipped weapon (`TORSO_STAND` or `TORSO_STAND2`).
    #[default]
    Stand,
    /// Attacking with the equipped weapon (`TORSO_ATTACK` or `TORSO_ATTACK2`).
    Attack,
    /// Performing the taunt/gesture animation (`TORSO_GESTURE`).
    Gesture,
    /// Lowering the current weapon during a weapon switch (`TORSO_DROP`).
    Drop,
    /// Raising the newly equipped weapon during a weapon switch (`TORSO_RAISE`).
    Raise,
}

impl UiTorsoAction {
    /// Maps this high-level torso action to the concrete [`UiPlayerAnim`] for `weapon`.
    pub const fn to_anim(self, weapon: Option<UiWeaponId>) -> UiPlayerAnim {
        let melee = match weapon {
            None | Some(UiWeaponId::Gauntlet) => true,
            Some(_) => false,
        };
        match self {
            Self::Stand if melee => UiPlayerAnim::TorsoStand2,
            Self::Stand => UiPlayerAnim::TorsoStand,
            Self::Attack if melee => UiPlayerAnim::TorsoAttack2,
            Self::Attack => UiPlayerAnim::TorsoAttack,
            Self::Gesture => UiPlayerAnim::TorsoGesture,
            Self::Drop => UiPlayerAnim::TorsoDrop,
            Self::Raise => UiPlayerAnim::TorsoRaise,
        }
    }

    /// Classifies a concrete [`UiPlayerAnim`] into a high-level [`UiTorsoAction`], if applicable.
    pub const fn from_anim(anim: UiPlayerAnim) -> Option<Self> {
        match anim {
            UiPlayerAnim::TorsoStand | UiPlayerAnim::TorsoStand2 => Some(Self::Stand),
            UiPlayerAnim::TorsoAttack | UiPlayerAnim::TorsoAttack2 => Some(Self::Attack),
            UiPlayerAnim::TorsoGesture => Some(Self::Gesture),
            UiPlayerAnim::TorsoDrop => Some(Self::Drop),
            UiPlayerAnim::TorsoRaise => Some(Self::Raise),
            _ => None,
        }
    }
}

/// High-level lower-body action state for the UI player preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiLegsAction {
    /// Standing idle (`LEGS_IDLE`).
    #[default]
    Idle,
    /// Running forward (`LEGS_RUN`).
    Run,
    /// Jumping upward (`LEGS_JUMP`).
    Jump,
    /// Landing after a jump (`LEGS_LAND`).
    Land,
    /// Shuffling feet while turning in place (`LEGS_TURN`).
    Turn,
}

impl UiLegsAction {
    /// Maps this high-level legs action to its concrete [`UiPlayerAnim`].
    pub const fn to_anim(self) -> UiPlayerAnim {
        match self {
            Self::Idle => UiPlayerAnim::LegsIdle,
            Self::Run => UiPlayerAnim::LegsRun,
            Self::Jump => UiPlayerAnim::LegsJump,
            Self::Land => UiPlayerAnim::LegsLand,
            Self::Turn => UiPlayerAnim::LegsTurn,
        }
    }

    /// Classifies a concrete [`UiPlayerAnim`] into a high-level [`UiLegsAction`], if applicable.
    pub const fn from_anim(anim: UiPlayerAnim) -> Option<Self> {
        match anim {
            UiPlayerAnim::LegsIdle => Some(Self::Idle),
            UiPlayerAnim::LegsRun => Some(Self::Run),
            UiPlayerAnim::LegsJump => Some(Self::Jump),
            UiPlayerAnim::LegsLand => Some(Self::Land),
            UiPlayerAnim::LegsTurn => Some(Self::Turn),
            _ => None,
        }
    }
}

/// Whether an angular swing channel (yaw or pitch) is settled or actively interpolating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SwingState {
    /// Angle is settled within the configured swing tolerance.
    #[default]
    Idle,
    /// Angle is actively interpolating toward its destination.
    Swinging,
}

impl SwingState {
    /// Reports whether this channel is currently swinging.
    pub const fn is_swinging(self) -> bool {
        matches!(self, Self::Swinging)
    }
}

/// Visibility state of the floating chat balloon sprite (`sprites/balloon3`) in the preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiChatState {
    /// Chat balloon sprite is hidden.
    #[default]
    Inactive,
    /// Chat balloon sprite is rendered above the player model.
    Active,
}

impl UiChatState {
    /// Reports whether the chat balloon is visible.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Initialization state after [`UiPlayerPreviewState::set_model`] (`pi->newModel`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiModelInitState {
    /// Model was just loaded; the next [`UiPlayerPreviewState::set_info`] snaps angles and weapon immediately.
    #[default]
    Pending,
    /// Model has completed its initial pose snap; subsequent updates animate transitions smoothly.
    Initialized,
}

impl UiModelInitState {
    /// Reports whether the model is awaiting its initial pose snap.
    pub const fn is_pending(self) -> bool {
        matches!(self, Self::Pending)
    }
}

/// Whether a body axis is free to rotate or locked by an `animation.cfg` directive (`fixedlegs`/`fixedtorso`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AxisLock {
    /// Axis rotates normally via [`swing_angles`].
    #[default]
    Free,
    /// Axis is locked (`fixedlegs` locks legs yaw to torso yaw; `fixedtorso` locks torso pitch to `0.0`).
    Fixed,
}

/// Rotational state of a spinning weapon barrel (`pi->barrelSpinning`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BarrelSpinState {
    /// Barrel is decelerating to rest over [`COAST_TIME`].
    #[default]
    Coasting,
    /// Barrel is actively spinning at [`SPIN_SPEED`] during an attack animation.
    Spinning,
}

// =============================================================================
// Animation Definition & `animation.cfg` Parser (`UI_ParseAnimationFile`)
// =============================================================================

/// Single player animation sequence definition (`animation_t` in `bg_public.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiAnimDef {
    /// First MD3 frame index for this sequence (leg animations already adjusted by `skip`).
    pub first_frame: i32,
    /// Total number of frames in this sequence (non-negative; negative input sets `reversed`).
    pub num_frames: i32,
    /// Number of trailing frames that repeat (`0` holds on the final frame).
    pub loop_frames: i32,
    /// Milliseconds between consecutive frames (`1000 / fps`).
    pub frame_lerp: i32,
    /// Milliseconds to interpolate into the first frame when entering this sequence (`1000 / fps`).
    pub initial_lerp: i32,
    /// Whether frames play in reverse order (`num_frames < 0` in `animation.cfg`).
    pub reversed: bool,
    /// Whether frames ping-pong back to the start frame (`flipflop` in `animation_t`).
    pub flipflop: bool,
}

/// Optional header directives parsed from `models/players/<model>/animation.cfg`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiAnimMetadata {
    /// Optional `sex` value (`"m"`, `"f"`, or `"n"`).
    pub sex: Option<String>,
    /// Optional `footsteps` class (`"normal"`, `"boot"`, `"flesh"`, `"mech"`, `"energy"`).
    pub footsteps: Option<String>,
    /// Optional `headoffset` `[x, y, z]` vector.
    pub head_offset: [f32; 3],
    /// Whether `fixedlegs` was declared in the file header.
    pub fixed_legs: AxisLock,
    /// Whether `fixedtorso` was declared in the file header.
    pub fixed_torso: AxisLock,
}

/// Complete parsed contents of `models/players/<model>/animation.cfg`.
#[derive(Clone, Debug, PartialEq)]
pub struct UiParsedAnimationCfg {
    /// All 25 classic Q3A player animation definitions (`BothDeath1..=LegsTurn`).
    pub animations: [UiAnimDef; MAX_ANIMATIONS],
    /// Header directives parsed before the animation table.
    pub metadata: UiAnimMetadata,
}

/// Failure modes returned by [`parse_ui_animation_cfg`] and [`parse_ui_animation_cfg_with_metadata`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAnimParseError {
    /// Input reached end-of-file before all 25 animation rows were parsed.
    UnexpectedEof {
        /// Zero-based animation row (`0..MAX_ANIMATIONS`) where EOF occurred.
        animation_index: usize,
        /// Field name expected at EOF (`"first_frame"`, `"num_frames"`, `"loop_frames"`, or `"fps"`).
        field: &'static str,
    },
    /// A numeric field in an animation row failed to parse or was out of range.
    InvalidNumber {
        /// Zero-based animation row (`0..MAX_ANIMATIONS`) containing the invalid token.
        animation_index: usize,
        /// Field name that failed to parse.
        field: &'static str,
        /// Raw offending token text.
        token: String,
    },
    /// A header directive (`sex`, `footsteps`, or `headoffset`) was truncated or invalid.
    InvalidDirective {
        /// Header directive name.
        directive: &'static str,
        /// Diagnostic description of the malformed argument.
        detail: String,
    },
}

impl fmt::Display for UiAnimParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof {
                animation_index,
                field,
            } => write!(
                f,
                "unexpected EOF parsing animation {animation_index} field '{field}'"
            ),
            Self::InvalidNumber {
                animation_index,
                field,
                token,
            } => write!(
                f,
                "invalid number '{token}' for animation {animation_index} field '{field}'"
            ),
            Self::InvalidDirective { directive, detail } => {
                write!(f, "invalid animation.cfg directive '{directive}': {detail}")
            }
        }
    }
}

impl std::error::Error for UiAnimParseError {}

fn parse_next_token(parser: &mut Parser, cursor: &mut Option<&[u8]>) -> Option<String> {
    let raw = parser.parse(cursor);
    if raw.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&raw).into_owned())
    }
}

fn parse_i32_field(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
    animation_index: usize,
    field: &'static str,
) -> Result<i32, UiAnimParseError> {
    let Some(token) = parse_next_token(parser, cursor) else {
        return Err(UiAnimParseError::UnexpectedEof {
            animation_index,
            field,
        });
    };
    if let Ok(value) = token.parse::<i32>() {
        Ok(value)
    } else {
        Err(UiAnimParseError::InvalidNumber {
            animation_index,
            field,
            token,
        })
    }
}

fn parse_fps_field(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
    animation_index: usize,
) -> Result<i32, UiAnimParseError> {
    let Some(token) = parse_next_token(parser, cursor) else {
        return Err(UiAnimParseError::UnexpectedEof {
            animation_index,
            field: "fps",
        });
    };
    let Ok(parsed) = token.parse::<f32>() else {
        return Err(UiAnimParseError::InvalidNumber {
            animation_index,
            field: "fps",
            token,
        });
    };
    if !parsed.is_finite() || parsed < 0.0 {
        return Err(UiAnimParseError::InvalidNumber {
            animation_index,
            field: "fps",
            token,
        });
    }
    let effective_fps = if parsed == 0.0 { 1.0 } else { parsed };
    let lerp = f32_to_i32(1000.0 / effective_fps);
    Ok(lerp.max(1))
}

fn parse_animation_cfg_header(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
) -> Result<UiAnimMetadata, UiAnimParseError> {
    let mut metadata = UiAnimMetadata::default();

    // Parse optional header parameters until the first numeric animation token.
    loop {
        let prev = *cursor;
        let Some(token) = parse_next_token(parser, cursor) else {
            break;
        };

        if token.eq_ignore_ascii_case("footsteps") {
            let Some(val) = parse_next_token(parser, cursor) else {
                return Err(UiAnimParseError::InvalidDirective {
                    directive: "footsteps",
                    detail: "missing footsteps value".to_owned(),
                });
            };
            metadata.footsteps = Some(val);
            continue;
        }
        if token.eq_ignore_ascii_case("headoffset") {
            for axis in &mut metadata.head_offset {
                let Some(val_tok) = parse_next_token(parser, cursor) else {
                    return Err(UiAnimParseError::InvalidDirective {
                        directive: "headoffset",
                        detail: "expected 3 float components".to_owned(),
                    });
                };
                let parsed =
                    val_tok
                        .parse::<f32>()
                        .map_err(|err| UiAnimParseError::InvalidDirective {
                            directive: "headoffset",
                            detail: format!("invalid component '{val_tok}': {err}"),
                        })?;
                if !parsed.is_finite() {
                    return Err(UiAnimParseError::InvalidDirective {
                        directive: "headoffset",
                        detail: format!("non-finite component '{val_tok}'"),
                    });
                }
                *axis = parsed;
            }
            continue;
        }
        if token.eq_ignore_ascii_case("sex") {
            let Some(val) = parse_next_token(parser, cursor) else {
                return Err(UiAnimParseError::InvalidDirective {
                    directive: "sex",
                    detail: "missing sex value".to_owned(),
                });
            };
            metadata.sex = Some(val);
            continue;
        }
        if token.eq_ignore_ascii_case("fixedlegs") {
            metadata.fixed_legs = AxisLock::Fixed;
            continue;
        }
        if token.eq_ignore_ascii_case("fixedtorso") {
            metadata.fixed_torso = AxisLock::Fixed;
            continue;
        }

        if token.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            *cursor = prev;
            break;
        }
        // Unknown header directives are ignored, matching UI_ParseAnimationFile.
    }

    Ok(metadata)
}

/// Parses `models/players/<model>/animation.cfg` together with its header directives.
///
/// Reproduces `UI_ParseAnimationFile` (`code/q3_ui/ui_players.c`), including the
/// Quake III Arena leg-frame offset adjustment
/// `skip = LEGS_WALKCR.first_frame - TORSO_GESTURE.first_frame` subtracted from
/// every leg animation (`LEGS_WALKCR..=LEGS_TURN`).
///
/// # Errors
///
/// Returns [`UiAnimParseError`] if a header directive is malformed, a numeric field
/// cannot be parsed, or the input contains fewer than [`MAX_ANIMATIONS`] rows.
pub fn parse_ui_animation_cfg_with_metadata(
    text: &str,
) -> Result<UiParsedAnimationCfg, UiAnimParseError> {
    let mut parser = Parser::new();
    parser.begin_parse_session(b"animation.cfg");
    let mut cursor: Option<&[u8]> = Some(text.as_bytes());
    let metadata = parse_animation_cfg_header(&mut parser, &mut cursor)?;

    let mut animations = [UiAnimDef::default(); MAX_ANIMATIONS];
    let mut skip = 0_i32;
    let legs_walkcr_idx = UiPlayerAnim::LegsWalkCr.index();
    let torso_gesture_idx = UiPlayerAnim::TorsoGesture.index();

    for idx in 0..MAX_ANIMATIONS {
        let mut first_frame = parse_i32_field(&mut parser, &mut cursor, idx, "first_frame")?;
        if idx == legs_walkcr_idx {
            skip = first_frame.saturating_sub(animations[torso_gesture_idx].first_frame);
        }
        if idx >= legs_walkcr_idx {
            first_frame = first_frame.saturating_sub(skip);
        }

        let raw_num_frames = parse_i32_field(&mut parser, &mut cursor, idx, "num_frames")?;
        let (num_frames, reversed) = if raw_num_frames < 0 {
            let Some(abs_frames) = raw_num_frames.checked_neg() else {
                return Err(UiAnimParseError::InvalidNumber {
                    animation_index: idx,
                    field: "num_frames",
                    token: raw_num_frames.to_string(),
                });
            };
            (abs_frames, true)
        } else {
            (raw_num_frames, false)
        };

        let loop_frames = parse_i32_field(&mut parser, &mut cursor, idx, "loop_frames")?;
        if loop_frames < 0 {
            return Err(UiAnimParseError::InvalidNumber {
                animation_index: idx,
                field: "loop_frames",
                token: loop_frames.to_string(),
            });
        }

        let frame_lerp = parse_fps_field(&mut parser, &mut cursor, idx)?;

        animations[idx] = UiAnimDef {
            first_frame,
            num_frames,
            loop_frames,
            frame_lerp,
            initial_lerp: frame_lerp,
            reversed,
            flipflop: false,
        };
    }

    Ok(UiParsedAnimationCfg {
        animations,
        metadata,
    })
}

/// Parses `models/players/<model>/animation.cfg` into all 25 [`UiAnimDef`] entries.
///
/// Applies the exact Quake III Arena leg-frame adjustment
/// `skip = LEGS_WALKCR.first_frame - TORSO_GESTURE.first_frame` so leg indices align
/// with `lower.md3` (which omits torso-only frames).
///
/// # Errors
///
/// Returns [`UiAnimParseError`] when the configuration is truncated or contains invalid
/// header directives or numeric fields.
///
/// # Examples
///
/// ```
/// use ioq3_q3ui::ui_players::{
///     MAX_ANIMATIONS, UiPlayerAnim, default_ui_animations, parse_ui_animation_cfg,
/// };
///
/// let mut cfg = String::from("sex m\n");
/// for row in 0..MAX_ANIMATIONS {
///     let first = row * 10;
///     cfg.push_str(&format!("{first} 10 0 20\n"));
/// }
/// let anims = parse_ui_animation_cfg(&cfg)?;
/// // TORSO_GESTURE (row 6) starts at 60; LEGS_WALKCR (row 13) starts at 130 -> skip = 70.
/// assert_eq!(anims[UiPlayerAnim::LegsWalkCr.index()].first_frame, 60);
/// assert_eq!(anims[UiPlayerAnim::LegsTurn.index()].first_frame, 170);
/// assert_eq!(default_ui_animations().len(), MAX_ANIMATIONS);
/// # Ok::<(), ioq3_q3ui::ui_players::UiAnimParseError>(())
/// ```
pub fn parse_ui_animation_cfg(text: &str) -> Result<[UiAnimDef; MAX_ANIMATIONS], UiAnimParseError> {
    parse_ui_animation_cfg_with_metadata(text).map(|parsed| parsed.animations)
}

/// Builds a fallback table of 25 valid [`UiAnimDef`] entries modeled on Q3A `sarge`.
///
/// Used by [`UiPlayerPreviewState::set_model`] when no `animation.cfg` text is provided.
pub const fn default_ui_animations() -> [UiAnimDef; MAX_ANIMATIONS] {
    const fn anim(first_frame: i32, num_frames: i32, loop_frames: i32, lerp_ms: i32) -> UiAnimDef {
        UiAnimDef {
            first_frame,
            num_frames,
            loop_frames,
            frame_lerp: lerp_ms,
            initial_lerp: lerp_ms,
            reversed: false,
            flipflop: false,
        }
    }

    // Matches baseq3 models/players/sarge/animation.cfg after the skip = 63 adjustment.
    [
        anim(0, 30, 0, 50),    // BOTH_DEATH1 (20 fps)
        anim(29, 1, 0, 50),    // BOTH_DEAD1 (20 fps)
        anim(30, 30, 0, 50),   // BOTH_DEATH2 (20 fps)
        anim(59, 1, 0, 50),    // BOTH_DEAD2 (20 fps)
        anim(60, 30, 0, 50),   // BOTH_DEATH3 (20 fps)
        anim(89, 1, 0, 50),    // BOTH_DEAD3 (20 fps)
        anim(90, 40, 0, 55),   // TORSO_GESTURE (18 fps)
        anim(130, 6, 0, 66),   // TORSO_ATTACK (15 fps)
        anim(136, 6, 0, 66),   // TORSO_ATTACK2 (15 fps)
        anim(142, 5, 0, 50),   // TORSO_DROP (20 fps)
        anim(147, 4, 0, 50),   // TORSO_RAISE (20 fps)
        anim(151, 1, 0, 66),   // TORSO_STAND (15 fps)
        anim(152, 1, 0, 66),   // TORSO_STAND2 (15 fps)
        anim(90, 8, 8, 50),    // LEGS_WALKCR (153 - 63 = 90, 20 fps)
        anim(98, 12, 12, 50),  // LEGS_WALK (161 - 63 = 98, 20 fps)
        anim(110, 11, 11, 47), // LEGS_RUN (173 - 63 = 110, 21 fps)
        anim(121, 10, 10, 50), // LEGS_BACK (184 - 63 = 121, 20 fps)
        anim(131, 10, 10, 66), // LEGS_SWIM (194 - 63 = 131, 15 fps)
        anim(141, 10, 0, 55),  // LEGS_JUMP (204 - 63 = 141, 18 fps)
        anim(151, 6, 0, 50),   // LEGS_LAND (214 - 63 = 151, 20 fps)
        anim(157, 8, 0, 66),   // LEGS_JUMPB (220 - 63 = 157, 15 fps)
        anim(165, 1, 0, 66),   // LEGS_LANDB (228 - 63 = 165, 15 fps)
        anim(166, 10, 10, 66), // LEGS_IDLE (229 - 63 = 166, 15 fps)
        anim(176, 8, 8, 66),   // LEGS_IDLECR (239 - 63 = 176, 15 fps)
        anim(184, 7, 7, 66),   // LEGS_TURN (247 - 63 = 184, 15 fps)
    ]
}

// =============================================================================
// Model & Skin Path Resolution (`UI_RegisterClientModelname` / `UI_RegisterClientSkin`)
// =============================================================================

/// Resolved Quake III asset paths for a player model and skin selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiPlayerModelPaths {
    /// Player model directory name (for example `"sarge"` or `"visor"`).
    pub model_name: String,
    /// Skin suffix name (for example `"default"`, `"krusade"`, or `"red"`).
    pub skin_name: String,
    /// Lower-body MD3 path (`models/players/<model>/lower.md3`).
    pub legs_model: String,
    /// Upper-body MD3 path (`models/players/<model>/upper.md3`).
    pub torso_model: String,
    /// Head MD3 path (`models/players/<model>/head.md3`).
    pub head_model: String,
    /// Lower-body skin path (`models/players/<model>/lower_<skin>.skin`).
    pub legs_skin: String,
    /// Upper-body skin path (`models/players/<model>/upper_<skin>.skin`).
    pub torso_skin: String,
    /// Head skin path (`models/players/<model>/head_<skin>.skin`).
    pub head_skin: String,
    /// Animation config path (`models/players/<model>/animation.cfg`).
    pub animation_cfg: String,
}

impl Default for UiPlayerModelPaths {
    fn default() -> Self {
        resolve_player_model_paths(DEFAULT_MODEL_NAME)
    }
}

impl UiPlayerModelPaths {
    /// Returns the `"default"` skin fallback paths for the same model (`UI_RegisterClientModelname`).
    #[must_use]
    pub fn default_skin_fallback(&self) -> Self {
        build_player_model_paths(&self.model_name, DEFAULT_SKIN_NAME)
    }
}

fn build_player_model_paths(model_name: &str, skin_name: &str) -> UiPlayerModelPaths {
    UiPlayerModelPaths {
        model_name: model_name.to_owned(),
        skin_name: skin_name.to_owned(),
        legs_model: format!("models/players/{model_name}/lower.md3"),
        torso_model: format!("models/players/{model_name}/upper.md3"),
        head_model: format!("models/players/{model_name}/head.md3"),
        legs_skin: format!("models/players/{model_name}/lower_{skin_name}.skin"),
        torso_skin: format!("models/players/{model_name}/upper_{skin_name}.skin"),
        head_skin: format!("models/players/{model_name}/head_{skin_name}.skin"),
        animation_cfg: format!("models/players/{model_name}/animation.cfg"),
    }
}

/// Resolves a Quake III `model[/skin]` string into all player MD3, skin, and animation paths.
///
/// Mirrors `UI_RegisterClientModelname` and `UI_RegisterClientSkin` in `ui_players.c`:
/// - `"visor"` resolves to model `"visor"`, skin `"default"`.
/// - `"sarge/krusade"` resolves to model `"sarge"`, skin `"krusade"`.
/// - Empty or whitespace-only inputs fall back to `"sarge"` / `"default"`.
///
/// # Examples
///
/// ```
/// use ioq3_q3ui::ui_players::resolve_player_model_paths;
///
/// let paths = resolve_player_model_paths("visor/red");
/// assert_eq!(paths.model_name, "visor");
/// assert_eq!(paths.skin_name, "red");
/// assert_eq!(paths.legs_model, "models/players/visor/lower.md3");
/// assert_eq!(paths.head_skin, "models/players/visor/head_red.skin");
/// ```
pub fn resolve_player_model_paths(model_skin: &str) -> UiPlayerModelPaths {
    let trimmed = model_skin.trim();
    let (raw_model, raw_skin) = match trimmed.split_once(['/', '\\']) {
        Some((model, skin)) => (model.trim(), skin.trim()),
        None => (trimmed, ""),
    };

    let model_name = if raw_model.is_empty() {
        DEFAULT_MODEL_NAME
    } else {
        raw_model
    };
    let skin_name = if raw_skin.is_empty() {
        DEFAULT_SKIN_NAME
    } else {
        raw_skin
    };

    build_player_model_paths(model_name, skin_name)
}

// =============================================================================
// Frame & Angular Swing Interpolator (`lerpFrame_t`, `UI_RunLerpFrame`, `UI_SwingAngles`)
// =============================================================================

/// Interpolates an angle toward `destination` with Q3A's dead-zone tolerance and clamping.
///
/// Direct port of `UI_SwingAngles` (`code/q3_ui/ui_players.c`) with an explicit
/// `frame_time_ms` delta instead of the C `uis.frametime` global and [`SwingState`]
/// instead of `qboolean *swinging`.
pub fn swing_angles(
    destination: f32,
    swing_tolerance: f32,
    clamp_tolerance: f32,
    speed: f32,
    frame_time_ms: i32,
    angle: &mut f32,
    swinging: &mut SwingState,
) {
    if !swinging.is_swinging() {
        let swing = angle_subtract(*angle, destination);
        if swing > swing_tolerance || swing < -swing_tolerance {
            *swinging = SwingState::Swinging;
        }
    }

    if !swinging.is_swinging() {
        return;
    }

    // Non-linear speed scaling based on distance remaining.
    let swing = angle_subtract(destination, *angle);
    let abs_swing = swing.abs();
    let scale = if abs_swing < swing_tolerance * 0.5 {
        0.5
    } else if abs_swing < swing_tolerance {
        1.0
    } else {
        2.0
    };

    let dt = i32_to_f32(frame_time_ms.max(0));
    if swing >= 0.0 {
        let mut step = dt * scale * speed;
        if step >= swing {
            step = swing;
            *swinging = SwingState::Idle;
        }
        *angle = angle_mod(*angle + step);
    } else {
        let mut step = dt * scale * -speed;
        if step <= swing {
            step = swing;
            *swinging = SwingState::Idle;
        }
        *angle = angle_mod(*angle + step);
    }

    // Clamp angle lag to at most `clamp_tolerance` degrees behind `destination`.
    let remaining = angle_subtract(destination, *angle);
    if remaining > clamp_tolerance {
        *angle = angle_mod(destination - (clamp_tolerance - 1.0));
    } else if remaining < -clamp_tolerance {
        *angle = angle_mod(destination + (clamp_tolerance - 1.0));
    }
}

/// Per-body-part MD3 frame and yaw/pitch swing state (`lerpFrame_t` in `ui_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiLerpFrame {
    /// Previous MD3 frame index blended from (`oldFrame`).
    pub old_frame: i32,
    /// Timestamp in milliseconds when `old_frame` was exact (`oldFrameTime`).
    pub old_frame_time: i32,
    /// Target MD3 frame index blended toward (`frame`).
    pub frame: i32,
    /// Timestamp in milliseconds when `frame` will be exact (`frameTime`).
    pub frame_time: i32,
    /// Frame blend weight in `0.0..=1.0` (`1.0` = `old_frame`, `0.0` = `frame`).
    pub backlerp: f32,
    /// Current yaw angle in degrees (`[0, 360)`).
    pub yaw_angle: f32,
    /// Whether yaw is currently swinging toward its destination (`yawing`).
    pub yawing: SwingState,
    /// Current pitch angle in degrees.
    pub pitch_angle: f32,
    /// Whether pitch is currently swinging toward its destination (`pitching`).
    pub pitching: SwingState,
    /// Active animation number, possibly OR-ed with [`ANIM_TOGGLEBIT`] (`animationNumber`).
    pub animation_number: i32,
    /// Active animation definition copied from the model's animation table (`animation`).
    pub animation: Option<UiAnimDef>,
    /// Timestamp in milliseconds when the first frame of `animation` becomes exact (`animationTime`).
    pub animation_time: i32,
}

impl UiLerpFrame {
    /// Advances `angle` and `swinging` via [`swing_angles`] (`UI_SwingAngles`).
    pub fn swing_angles(
        destination: f32,
        swing_tolerance: f32,
        clamp_tolerance: f32,
        speed: f32,
        frame_time_ms: i32,
        angle: &mut f32,
        swinging: &mut SwingState,
    ) {
        swing_angles(
            destination,
            swing_tolerance,
            clamp_tolerance,
            speed,
            frame_time_ms,
            angle,
            swinging,
        );
    }

    /// Swings this frame's `yaw_angle` / `yawing` channel toward `destination`.
    pub fn swing_yaw(
        &mut self,
        destination: f32,
        swing_tolerance: f32,
        clamp_tolerance: f32,
        speed: f32,
        frame_time_ms: i32,
    ) {
        swing_angles(
            destination,
            swing_tolerance,
            clamp_tolerance,
            speed,
            frame_time_ms,
            &mut self.yaw_angle,
            &mut self.yawing,
        );
    }

    /// Swings this frame's `pitch_angle` / `pitching` channel toward `destination`.
    pub fn swing_pitch(
        &mut self,
        destination: f32,
        swing_tolerance: f32,
        clamp_tolerance: f32,
        speed: f32,
        frame_time_ms: i32,
    ) {
        swing_angles(
            destination,
            swing_tolerance,
            clamp_tolerance,
            speed,
            frame_time_ms,
            &mut self.pitch_angle,
            &mut self.pitching,
        );
    }

    /// Initializes or switches the active animation (`UI_SetLerpFrameAnimation`).
    fn set_animation(
        &mut self,
        animations: &[UiAnimDef; MAX_ANIMATIONS],
        new_animation: i32,
        now_ms: i32,
    ) {
        let Some(anim_id) = UiPlayerAnim::from_raw(new_animation) else {
            return;
        };
        let anim = animations[anim_id.index()];
        let first_init = self.animation.is_none();

        self.animation_number = new_animation;
        self.animation = Some(anim);

        if first_init {
            // Seed frame timestamps from `now_ms` so the first frame of a brand-new
            // preview model does not interpolate from corpse frame 0 or skip ahead.
            let initial_frame = if anim.reversed && anim.num_frames > 0 {
                anim.first_frame.saturating_add(anim.num_frames - 1)
            } else {
                anim.first_frame
            };
            self.frame = initial_frame;
            self.old_frame = initial_frame;
            self.frame_time = now_ms;
            self.old_frame_time = now_ms;
        }

        self.animation_time = self.frame_time.saturating_add(anim.initial_lerp);
    }

    /// Steps frame indices and `backlerp` to `now_ms` (`UI_RunLerpFrame`).
    ///
    /// Handles looping, non-looping hold at final frame, reversed sequences, flip-flop
    /// ping-pong sequences, and [`ANIM_TOGGLEBIT`] restarts. Always leaves `self.backlerp`
    /// clamped within `0.0..=1.0`.
    pub fn run_lerp_frame(
        &mut self,
        animations: &[UiAnimDef; MAX_ANIMATIONS],
        new_animation: i32,
        now_ms: i32,
    ) {
        if new_animation != self.animation_number || self.animation.is_none() {
            self.set_animation(animations, new_animation, now_ms);
        }

        let Some(anim) = self.animation else {
            self.backlerp = 0.0;
            return;
        };

        if now_ms >= self.frame_time {
            self.old_frame = self.frame;
            self.old_frame_time = self.frame_time;

            if anim.frame_lerp <= 0 || anim.num_frames <= 0 {
                self.backlerp = 0.0;
                return;
            }

            if now_ms < self.animation_time {
                self.frame_time = self.animation_time;
            } else {
                self.frame_time = self.old_frame_time.saturating_add(anim.frame_lerp);
            }

            let mut f = self
                .frame_time
                .saturating_sub(self.animation_time)
                .checked_div(anim.frame_lerp)
                .unwrap_or(0)
                .max(0);

            let num_frames = if anim.flipflop {
                anim.num_frames.saturating_mul(2)
            } else {
                anim.num_frames
            };

            if f >= num_frames {
                f -= num_frames;
                if anim.loop_frames > 0 {
                    f %= anim.loop_frames;
                    f = f.saturating_add(anim.num_frames.saturating_sub(anim.loop_frames));
                } else {
                    f = num_frames - 1;
                    // Stuck on the final frame so another sequence can transition immediately.
                    self.frame_time = now_ms;
                }
            }

            if anim.reversed {
                self.frame = anim
                    .first_frame
                    .saturating_add(anim.num_frames - 1)
                    .saturating_sub(f);
            } else if anim.flipflop && f >= anim.num_frames {
                self.frame = anim
                    .first_frame
                    .saturating_add(anim.num_frames - 1)
                    .saturating_sub(f % anim.num_frames);
            } else {
                self.frame = anim.first_frame.saturating_add(f);
            }

            if now_ms > self.frame_time {
                self.frame_time = now_ms;
            }
        }

        if self.frame_time > now_ms.saturating_add(MAX_FRAME_TIME_LEAD_MS) {
            self.frame_time = now_ms;
        }
        if self.old_frame_time > now_ms {
            self.old_frame_time = now_ms;
        }

        if self.frame_time <= self.old_frame_time {
            self.backlerp = 0.0;
        } else {
            let elapsed = i32_to_f32(now_ms.saturating_sub(self.old_frame_time));
            let span = i32_to_f32(self.frame_time.saturating_sub(self.old_frame_time));
            self.backlerp = (1.0 - elapsed / span).clamp(0.0, 1.0);
        }
    }
}

// =============================================================================
// Render Pose & Viewport Framing (`UI_DrawPlayer`)
// =============================================================================

/// Camera FOV and model placement computed by `UI_DrawPlayer` for a 3D preview box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiPlayerViewport {
    /// Horizontal field of view in degrees (`refdef.fov_x`).
    pub fov_x: f32,
    /// Vertical field of view in degrees (`refdef.fov_y`).
    pub fov_y: f32,
    /// Player root origin `[x, y, z]` positioned so the bounding box nearly fills the viewport.
    pub model_origin: [f32; 3],
}

/// Computes `UI_DrawPlayer`'s perspective FOV and player origin for a preview rectangle.
///
/// Mirrors lines 763-773 of `code/q3_ui/ui_players.c`. Non-positive dimensions or scales
/// are clamped to safe positive minima so the returned values are always finite.
pub fn compute_player_viewport(
    width: f32,
    height: f32,
    xscale: f32,
    yscale: f32,
) -> UiPlayerViewport {
    let horiz_scale = if xscale.is_finite() && xscale > 0.0 {
        xscale
    } else {
        1.0
    };
    let vert_scale = if yscale.is_finite() && yscale > 0.0 {
        yscale
    } else {
        1.0
    };
    let safe_w = if width.is_finite() && width > 1.0 {
        width
    } else {
        1.0
    };
    let safe_h = if height.is_finite() && height > 1.0 {
        height
    } else {
        1.0
    };

    let raw_fov_x = f32_to_i32(safe_w / horiz_scale / 640.0 * 90.0).clamp(1, 179);
    let fov_x = i32_to_f32(raw_fov_x);
    let fov_x_rad = f64::from(fov_x) * std::f64::consts::PI / 360.0;
    let half_tan = fov_x_rad.tan();

    let xx = f64::from(safe_w / horiz_scale) / half_tan;
    let fov_y =
        f64_to_f32(f64::from(safe_h / vert_scale).atan2(xx) * (360.0 / std::f64::consts::PI));

    let len = 0.7_f64 * f64::from(PLAYER_PREVIEW_MAXS[2] - PLAYER_PREVIEW_MINS[2]);
    let origin_x = f64_to_f32(len / half_tan);
    let origin_y = f32::midpoint(PLAYER_PREVIEW_MINS[1], PLAYER_PREVIEW_MAXS[1]);
    let origin_z = -f32::midpoint(PLAYER_PREVIEW_MINS[2], PLAYER_PREVIEW_MAXS[2]);

    UiPlayerViewport {
        fov_x,
        fov_y,
        model_origin: [origin_x, origin_y, origin_z],
    }
}

/// Evaluated per-frame 3D pose ready to feed into `RefExport` (`UI_DrawPlayer`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiPlayerRenderPose {
    /// Root lower-body Euler angles `[pitch, yaw, roll]` in degrees.
    pub legs_angles: [f32; 3],
    /// Upper-body Euler angles `[pitch, yaw, roll]` in degrees relative to `tag_torso`.
    pub torso_angles: [f32; 3],
    /// Head Euler angles `[pitch, yaw, roll]` in degrees relative to `tag_head`.
    pub head_angles: [f32; 3],
    /// Current target MD3 frame for `lower.md3`.
    pub legs_frame: i32,
    /// Previous MD3 frame for `lower.md3`.
    pub legs_old_frame: i32,
    /// Blend weight in `0.0..=1.0` for `lower.md3` (`1.0` = `legs_old_frame`, `0.0` = `legs_frame`).
    pub legs_backlerp: f32,
    /// Current target MD3 frame for `upper.md3`.
    pub torso_frame: i32,
    /// Previous MD3 frame for `upper.md3`.
    pub torso_old_frame: i32,
    /// Blend weight in `0.0..=1.0` for `upper.md3` (`1.0` = `torso_old_frame`, `0.0` = `torso_frame`).
    pub torso_backlerp: f32,
    /// Vertical jump elevation offset in 640x480 virtual screen units (`jumpHeight`).
    pub jump_height: f32,
    /// Roll angle in degrees for spinning weapon barrels (Gauntlet, Machinegun, BFG).
    pub barrel_roll_angle: f32,
    /// Whether the muzzle flash sub-model and dynamic light are active on this frame.
    pub muzzle_flash_active: bool,
    /// Weapon currently held in hand (`None` when unarmed during a death sequence).
    pub active_weapon: Option<UiWeaponId>,
    /// Chat balloon visibility state (`sprites/balloon3`).
    pub chat: UiChatState,
    /// High-level lower-body action active on this frame, if applicable.
    pub legs_action: Option<UiLegsAction>,
    /// High-level upper-body action active on this frame, if applicable.
    pub torso_action: Option<UiTorsoAction>,
}

impl UiPlayerRenderPose {
    /// Converts `legs_angles` into a 3x3 rotation matrix (`AnglesToAxis`) for `RefEntity::axis`.
    pub fn legs_axis(&self) -> [[f32; 3]; 3] {
        angles_to_axis(&self.legs_angles)
    }

    /// Converts `torso_angles` into a 3x3 rotation matrix (`AnglesToAxis`) for `RefEntity::axis`.
    pub fn torso_axis(&self) -> [[f32; 3]; 3] {
        angles_to_axis(&self.torso_angles)
    }

    /// Converts `head_angles` into a 3x3 rotation matrix (`AnglesToAxis`) for `RefEntity::axis`.
    pub fn head_axis(&self) -> [[f32; 3]; 3] {
        angles_to_axis(&self.head_angles)
    }

    /// Returns the dynamic light RGB color when [`Self::muzzle_flash_active`] is true.
    pub const fn flash_dlight_color(&self) -> Option<[f32; 3]> {
        if !self.muzzle_flash_active {
            return None;
        }
        match self.active_weapon {
            Some(weapon) => Some(weapon.flash_dlight_color()),
            None => None,
        }
    }
}

// =============================================================================
// Player Preview Controller (`playerInfo_t` & `UI_PlayerInfo_*`)
// =============================================================================

/// Complete Q3UI 3D player model preview animation controller (`playerInfo_t` in `ui_local.h`).
///
/// Replaces the C file-static `dp_realtime` and `jumpHeight` globals with explicit
/// instance state and per-call `now_ms` timestamps.
#[derive(Clone, Debug, PartialEq)]
pub struct UiPlayerPreviewState {
    /// Resolved MD3, skin, and `animation.cfg` asset paths for the loaded model.
    pub paths: UiPlayerModelPaths,
    /// Parsed 25-entry player animation table for the loaded model.
    pub animations: [UiAnimDef; MAX_ANIMATIONS],
    /// Lower-body MD3 frame and yaw-swing interpolator.
    pub legs: UiLerpFrame,
    /// Upper-body MD3 frame and yaw/pitch-swing interpolator.
    pub torso: UiLerpFrame,
    /// Target look Euler angles `[pitch, yaw, roll]` in degrees.
    pub view_angles: [f32; 3],
    /// Movement direction Euler angles `[pitch, yaw, roll]` in degrees.
    pub move_angles: [f32; 3],
    /// Weapon currently held in the player's hands (`currentWeapon`).
    pub current_weapon: UiWeaponId,
    /// Weapon queued to replace `current_weapon` (`pendingWeapon`).
    pub pending_weapon: Option<UiWeaponId>,
    /// Timestamp in milliseconds when a debounced `set_info` weapon switch activates (`weaponTimer`).
    pub weapon_timer_ms: i32,
    /// Chat balloon indicator state (`chat`).
    pub chat: UiChatState,
    /// Whether the model is awaiting its first `set_info` snap (`newModel`).
    pub new_model: UiModelInitState,
    /// Remaining milliseconds for timed upper-body animations (`torsoAnimationTimer`).
    pub torso_animation_timer_ms: i32,
    /// Remaining milliseconds for timed lower-body animations (`legsAnimationTimer`).
    pub legs_animation_timer_ms: i32,
    /// Expiration timestamp in milliseconds for the weapon muzzle flash (`muzzleFlashTime`).
    pub muzzle_flash_time_ms: Option<i32>,
    /// Target legs animation number (including [`ANIM_TOGGLEBIT`]).
    legs_anim: i32,
    /// Target torso animation number (including [`ANIM_TOGGLEBIT`]).
    torso_anim: i32,
    /// Desired weapon once any in-flight drop finishes (`None` during `BOTH_DEATH1`).
    target_weapon: Option<UiWeaponId>,
    /// Most recent equipped weapon remembered across `set_info` calls (`lastWeapon`).
    last_weapon: UiWeaponId,
    /// Deferred legs animation queued until an active jump/land completes (`pendingLegsAnim`).
    pending_legs_anim: Option<UiPlayerAnim>,
    /// Deferred torso animation queued until an active drop/raise/attack/gesture completes (`pendingTorsoAnim`).
    pending_torso_anim: Option<UiPlayerAnim>,
    /// Optional `fixedlegs` header flag from `animation.cfg`.
    fixed_legs: AxisLock,
    /// Optional `fixedtorso` header flag from `animation.cfg`.
    fixed_torso: AxisLock,
    /// Current jump elevation in 640x480 screen units (replaces C static `jumpHeight`).
    jump_height: f32,
    /// Barrel rotation state (`barrelSpinning`).
    barrel_spinning: BarrelSpinState,
    /// Saved barrel roll angle at last spin state change (`barrelAngle`).
    barrel_angle: f32,
    /// Timestamp of last barrel spin state change (`barrelTime`).
    barrel_time_ms: i32,
    /// Timestamp of the last clock observation for computing frame delta milliseconds.
    last_frame_time_ms: Option<i32>,
}

impl Default for UiPlayerPreviewState {
    fn default() -> Self {
        Self::new()
    }
}

impl UiPlayerPreviewState {
    /// Creates a new preview controller initialized with the default `"sarge/default"` model.
    pub fn new() -> Self {
        let defaults = default_ui_animations();
        let metadata = UiAnimMetadata::default();
        Self::from_parts(
            resolve_player_model_paths(DEFAULT_MODEL_NAME),
            &defaults,
            &metadata,
        )
    }

    fn from_parts(
        paths: UiPlayerModelPaths,
        animations: &[UiAnimDef; MAX_ANIMATIONS],
        metadata: &UiAnimMetadata,
    ) -> Self {
        Self {
            paths,
            animations: *animations,
            legs: UiLerpFrame::default(),
            torso: UiLerpFrame::default(),
            view_angles: [0.0; 3],
            move_angles: [0.0; 3],
            current_weapon: UiWeaponId::Machinegun,
            pending_weapon: None,
            weapon_timer_ms: 0,
            chat: UiChatState::Inactive,
            new_model: UiModelInitState::Pending,
            torso_animation_timer_ms: 0,
            legs_animation_timer_ms: 0,
            muzzle_flash_time_ms: None,
            legs_anim: UiPlayerAnim::LegsIdle.raw_number(),
            torso_anim: UiPlayerAnim::TorsoStand.raw_number(),
            target_weapon: Some(UiWeaponId::Machinegun),
            last_weapon: UiWeaponId::Machinegun,
            pending_legs_anim: None,
            pending_torso_anim: None,
            fixed_legs: metadata.fixed_legs,
            fixed_torso: metadata.fixed_torso,
            jump_height: 0.0,
            barrel_spinning: BarrelSpinState::Coasting,
            barrel_angle: 0.0,
            barrel_time_ms: 0,
            last_frame_time_ms: None,
        }
    }

    /// Loads a new `"model"` or `"model/skin"` and resets animation state (`UI_PlayerInfo_SetModel`).
    ///
    /// When `anim_cfg_text` is `Some(text)`, it is parsed via
    /// [`parse_ui_animation_cfg_with_metadata`]; when `None`, [`default_ui_animations`]
    /// is installed instead. On parse failure, `self` is left unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`UiAnimParseError`] if `anim_cfg_text` is `Some` and fails to parse.
    pub fn set_model(
        &mut self,
        model_skin: &str,
        anim_cfg_text: Option<&str>,
    ) -> Result<(), UiAnimParseError> {
        let (animations, metadata) = match anim_cfg_text {
            Some(text) => {
                let parsed = parse_ui_animation_cfg_with_metadata(text)?;
                (parsed.animations, parsed.metadata)
            }
            None => (default_ui_animations(), UiAnimMetadata::default()),
        };

        let paths = resolve_player_model_paths(model_skin);
        *self = Self::from_parts(paths, &animations, &metadata);
        Ok(())
    }

    fn apply_initial_model_info(
        &mut self,
        legs_anim: UiPlayerAnim,
        torso_anim: UiPlayerAnim,
        view_angles: [f32; 3],
        weapon: Option<UiWeaponId>,
    ) {
        self.new_model = UiModelInitState::Initialized;

        self.jump_height = 0.0;
        self.pending_legs_anim = None;
        self.force_legs_anim(legs_anim);
        self.legs.yaw_angle = view_angles[YAW];
        self.legs.yawing = SwingState::Idle;

        self.pending_torso_anim = None;
        let initial_weapon = weapon.unwrap_or(self.current_weapon);
        let resolved_initial_torso = match torso_anim {
            UiPlayerAnim::TorsoStand | UiPlayerAnim::TorsoStand2
                if initial_weapon.uses_melee_stance() =>
            {
                UiPlayerAnim::TorsoStand2
            }
            other => other,
        };
        self.force_torso_anim(resolved_initial_torso);
        self.torso.yaw_angle = view_angles[YAW];
        self.torso.yawing = SwingState::Idle;

        if let Some(selected) = weapon {
            self.target_weapon = Some(selected);
            self.current_weapon = selected;
            self.last_weapon = selected;
            self.pending_weapon = None;
            self.weapon_timer_ms = 0;
        }
    }

    /// Updates target animations, view/movement angles, weapon selection, and chat state
    /// (`UI_PlayerInfo_SetInfo`).
    ///
    /// Pass `weapon = None` to keep the current weapon and cancel any pending switch
    /// (mirroring `WP_NUM_WEAPONS` in `ui_players.c`), or `Some(weapon)` to select a weapon
    /// immediately on a newly loaded model or after [`UI_TIMER_WEAPON_DELAY`] otherwise.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the 7-parameter UI_PlayerInfo_SetInfo API with explicit clock instead of C global dp_realtime"
    )]
    pub fn set_info(
        &mut self,
        legs_anim: UiPlayerAnim,
        torso_anim: UiPlayerAnim,
        view_angles: [f32; 3],
        move_angles: [f32; 3],
        weapon: Option<UiWeaponId>,
        chat: UiChatState,
        now_ms: i32,
    ) {
        self.sync_clock(now_ms);
        self.chat = chat;
        self.view_angles = view_angles;
        self.move_angles = move_angles;

        if self.new_model.is_pending() {
            self.apply_initial_model_info(legs_anim, torso_anim, view_angles, weapon);
            return;
        }

        // Schedule or clear debounced weapon switch.
        match weapon {
            None => {
                self.pending_weapon = None;
                self.weapon_timer_ms = 0;
            }
            Some(selected) => {
                self.pending_weapon = Some(selected);
                self.weapon_timer_ms = now_ms.saturating_add(UI_TIMER_WEAPON_DELAY);
            }
        }
        let weapon_num = self.last_weapon;
        self.target_weapon = Some(weapon_num);

        // Death animation overrides weapon and both body halves.
        if torso_anim == UiPlayerAnim::BothDeath1 || legs_anim == UiPlayerAnim::BothDeath1 {
            self.target_weapon = None;
            self.pending_weapon = None;
            self.weapon_timer_ms = 0;

            self.jump_height = 0.0;
            self.pending_legs_anim = None;
            self.force_legs_anim(UiPlayerAnim::BothDeath1);

            self.pending_torso_anim = None;
            self.force_torso_anim(UiPlayerAnim::BothDeath1);
            return;
        }

        // Legs animation sequencing.
        let current_legs = self.current_legs_anim();
        if legs_anim != UiPlayerAnim::LegsJump
            && matches!(
                current_legs,
                UiPlayerAnim::LegsJump | UiPlayerAnim::LegsLand
            )
        {
            self.pending_legs_anim = Some(legs_anim);
        } else if legs_anim != current_legs {
            self.jump_height = 0.0;
            self.pending_legs_anim = None;
            self.force_legs_anim(legs_anim);
        }

        // Torso stance adaptation for gauntlet vs firearms.
        let resolved_torso = match torso_anim {
            UiPlayerAnim::TorsoStand | UiPlayerAnim::TorsoStand2 => {
                if weapon_num.uses_melee_stance() {
                    UiPlayerAnim::TorsoStand2
                } else {
                    UiPlayerAnim::TorsoStand
                }
            }
            UiPlayerAnim::TorsoAttack | UiPlayerAnim::TorsoAttack2 => {
                self.muzzle_flash_time_ms = Some(now_ms.saturating_add(UI_TIMER_MUZZLE_FLASH));
                if weapon_num.uses_melee_stance() {
                    UiPlayerAnim::TorsoAttack2
                } else {
                    UiPlayerAnim::TorsoAttack
                }
            }
            other => other,
        };

        let current_torso = self.current_torso_anim();
        let defer_torso = weapon_num != self.current_weapon
            || matches!(
                current_torso,
                UiPlayerAnim::TorsoRaise | UiPlayerAnim::TorsoDrop
            )
            || (matches!(
                current_torso,
                UiPlayerAnim::TorsoGesture | UiPlayerAnim::TorsoAttack | UiPlayerAnim::TorsoAttack2
            ) && resolved_torso != current_torso);

        if defer_torso {
            self.pending_torso_anim = Some(resolved_torso);
        } else if resolved_torso != current_torso {
            self.pending_torso_anim = None;
            self.force_torso_anim(resolved_torso);
        }
    }

    /// Initiates a weapon switch sequence (`TORSO_DROP` -> swap weapon -> `TORSO_RAISE`).
    ///
    /// Immediately enters [`UiPlayerAnim::TorsoDrop`] for [`UI_TIMER_WEAPON_SWITCH`] ms
    /// while keeping `current_weapon` visible; once the drop timer expires during
    /// [`Self::compute_frame`], `current_weapon` swaps to `new_weapon` and
    /// [`UiPlayerAnim::TorsoRaise`] plays for another [`UI_TIMER_WEAPON_SWITCH`] ms before
    /// returning to standing stance.
    pub fn trigger_weapon_switch(&mut self, new_weapon: UiWeaponId, now_ms: i32) {
        self.sync_clock(now_ms);
        self.new_model = UiModelInitState::Initialized;

        if new_weapon == self.current_weapon
            && self.target_weapon == Some(new_weapon)
            && self.current_torso_anim() != UiPlayerAnim::TorsoDrop
        {
            self.pending_weapon = None;
            self.weapon_timer_ms = 0;
            return;
        }

        self.pending_weapon = Some(new_weapon);
        self.target_weapon = Some(new_weapon);
        self.last_weapon = new_weapon;
        self.weapon_timer_ms = now_ms;

        if self.current_torso_anim() != UiPlayerAnim::TorsoDrop {
            self.torso_animation_timer_ms = UI_TIMER_WEAPON_SWITCH;
            self.force_torso_anim(UiPlayerAnim::TorsoDrop);
        }
    }

    /// Triggers an attack animation (`TORSO_ATTACK` or `TORSO_ATTACK2`) and activates
    /// the weapon muzzle flash for [`UI_TIMER_MUZZLE_FLASH`] milliseconds.
    pub fn trigger_attack(&mut self, now_ms: i32) {
        self.sync_clock(now_ms);
        self.new_model = UiModelInitState::Initialized;
        if self.target_weapon.is_none() {
            self.target_weapon = Some(self.current_weapon);
        }
        self.pending_torso_anim = None;
        self.muzzle_flash_time_ms = Some(now_ms.saturating_add(UI_TIMER_MUZZLE_FLASH));
        let attack_anim = UiTorsoAction::Attack.to_anim(Some(self.current_weapon));
        self.force_torso_anim(attack_anim);
    }

    /// Triggers the upper-body taunt/gesture animation (`TORSO_GESTURE`) for
    /// [`UI_TIMER_GESTURE`] milliseconds.
    pub fn trigger_gesture(&mut self, now_ms: i32) {
        self.sync_clock(now_ms);
        self.new_model = UiModelInitState::Initialized;
        self.pending_torso_anim = None;
        self.force_torso_anim(UiPlayerAnim::TorsoGesture);
    }

    /// Triggers the lower-body jump sequence (`LEGS_JUMP` -> `LEGS_LAND` -> `LEGS_IDLE`).
    pub fn trigger_jump(&mut self, now_ms: i32) {
        self.sync_clock(now_ms);
        self.new_model = UiModelInitState::Initialized;
        self.pending_legs_anim = None;
        self.jump_height = 0.0;
        self.force_legs_anim(UiPlayerAnim::LegsJump);
    }

    /// Returns the active legs animation stripped of [`ANIM_TOGGLEBIT`].
    pub fn current_legs_anim(&self) -> UiPlayerAnim {
        UiPlayerAnim::from_raw(self.legs_anim).unwrap_or(UiPlayerAnim::LegsIdle)
    }

    /// Returns the active torso animation stripped of [`ANIM_TOGGLEBIT`].
    pub fn current_torso_anim(&self) -> UiPlayerAnim {
        UiPlayerAnim::from_raw(self.torso_anim).unwrap_or(UiPlayerAnim::TorsoStand)
    }

    /// Returns the high-level [`UiTorsoAction`] corresponding to the current torso animation.
    pub fn torso_action(&self) -> Option<UiTorsoAction> {
        UiTorsoAction::from_anim(self.current_torso_anim())
    }

    /// Returns the high-level [`UiLegsAction`] corresponding to the current legs animation.
    pub fn legs_action(&self) -> Option<UiLegsAction> {
        let active = if self.legs.yawing.is_swinging()
            && self.current_legs_anim() == UiPlayerAnim::LegsIdle
        {
            UiPlayerAnim::LegsTurn
        } else {
            self.current_legs_anim()
        };
        UiLegsAction::from_anim(active)
    }

    /// Returns the `fixedlegs` header setting parsed from `animation.cfg`.
    pub const fn fixed_legs(&self) -> AxisLock {
        self.fixed_legs
    }

    /// Returns the `fixedtorso` header setting parsed from `animation.cfg`.
    pub const fn fixed_torso(&self) -> AxisLock {
        self.fixed_torso
    }

    /// Advances all timers, angle swings, and lerp frames to `now_ms` and produces a
    /// [`UiPlayerRenderPose`] ready for `RefExport` (`UI_DrawPlayer`).
    pub fn compute_frame(&mut self, now_ms: i32) -> UiPlayerRenderPose {
        let frame_time_ms = match self.last_frame_time_ms {
            Some(prev) => now_ms.saturating_sub(prev).max(0),
            None => 0,
        };
        self.last_frame_time_ms = Some(now_ms);

        // Promote debounced `set_info` pending weapon once `weapon_timer_ms` elapses.
        if let Some(pending) = self.pending_weapon
            && now_ms > self.weapon_timer_ms
        {
            self.target_weapon = Some(pending);
            self.last_weapon = pending;
            self.weapon_timer_ms = 0;
            if self.current_weapon == pending
                && self.current_torso_anim() != UiPlayerAnim::TorsoDrop
            {
                self.pending_weapon = None;
            }
        }

        // 1. Compute hierarchical legs/torso/head Euler angles before animation so
        //    `self.legs.yawing` can drive the `LEGS_TURN` feet-shuffle override.
        let (legs_angles, torso_angles, head_angles) = self.player_angles(frame_time_ms);

        // 2. Step legs animation timers, sequencing, and lerp frame.
        self.legs_animation_timer_ms = self
            .legs_animation_timer_ms
            .saturating_sub(frame_time_ms)
            .max(0);
        self.legs_sequencing();

        let legs_run_anim = if self.legs.yawing.is_swinging()
            && self.current_legs_anim() == UiPlayerAnim::LegsIdle
        {
            UiPlayerAnim::LegsTurn.raw_number()
        } else {
            self.legs_anim
        };
        self.legs
            .run_lerp_frame(&self.animations, legs_run_anim, now_ms);

        // 3. Step torso animation timers, weapon-switch sequencing, and lerp frame.
        self.torso_animation_timer_ms = self
            .torso_animation_timer_ms
            .saturating_sub(frame_time_ms)
            .max(0);
        self.torso_sequencing();
        self.torso
            .run_lerp_frame(&self.animations, self.torso_anim, now_ms);

        // 4. Compute weapon visibility, barrel spin angle, and muzzle flash state.
        let active_weapon = if self.target_weapon.is_some() {
            Some(self.current_weapon)
        } else {
            None
        };
        let barrel_roll_angle = if active_weapon.is_some_and(UiWeaponId::has_spinning_barrel) {
            self.machinegun_spin_angle(now_ms)
        } else {
            0.0
        };
        let muzzle_flash_active = self
            .muzzle_flash_time_ms
            .is_some_and(|until_ms| now_ms <= until_ms);

        let effective_legs_anim =
            UiPlayerAnim::from_raw(legs_run_anim).unwrap_or(UiPlayerAnim::LegsIdle);

        UiPlayerRenderPose {
            legs_angles,
            torso_angles,
            head_angles,
            legs_frame: self.legs.frame,
            legs_old_frame: self.legs.old_frame,
            legs_backlerp: self.legs.backlerp,
            torso_frame: self.torso.frame,
            torso_old_frame: self.torso.old_frame,
            torso_backlerp: self.torso.backlerp,
            jump_height: self.jump_height,
            barrel_roll_angle,
            muzzle_flash_active,
            active_weapon,
            chat: self.chat,
            legs_action: UiLegsAction::from_anim(effective_legs_anim),
            torso_action: UiTorsoAction::from_anim(self.current_torso_anim()),
        }
    }

    // -------------------------------------------------------------------------
    // Internal sequencing & angle helpers (private ports of ui_players.c statics)
    // -------------------------------------------------------------------------

    /// Advances active animation countdown timers when a state mutation occurs at `now_ms`.
    fn sync_clock(&mut self, now_ms: i32) {
        if let Some(prev) = self.last_frame_time_ms {
            let dt = now_ms.saturating_sub(prev).max(0);
            if dt > 0 {
                self.legs_animation_timer_ms =
                    self.legs_animation_timer_ms.saturating_sub(dt).max(0);
                self.torso_animation_timer_ms =
                    self.torso_animation_timer_ms.saturating_sub(dt).max(0);
            }
        }
        self.last_frame_time_ms = Some(now_ms);
    }

    /// `UI_ForceLegsAnim`.
    fn force_legs_anim(&mut self, anim: UiPlayerAnim) {
        let next_toggle = (self.legs_anim & ANIM_TOGGLEBIT) ^ ANIM_TOGGLEBIT;
        self.legs_anim = next_toggle | anim.raw_number();

        if anim == UiPlayerAnim::LegsJump {
            self.legs_animation_timer_ms = UI_TIMER_JUMP;
        }
    }

    /// `UI_SetLegsAnim`.
    fn set_legs_anim(&mut self, fallback: UiPlayerAnim) {
        let chosen = self.pending_legs_anim.take().unwrap_or(fallback);
        self.force_legs_anim(chosen);
    }

    /// `UI_ForceTorsoAnim`.
    fn force_torso_anim(&mut self, anim: UiPlayerAnim) {
        let next_toggle = (self.torso_anim & ANIM_TOGGLEBIT) ^ ANIM_TOGGLEBIT;
        self.torso_anim = next_toggle | anim.raw_number();

        if anim == UiPlayerAnim::TorsoGesture {
            self.torso_animation_timer_ms = UI_TIMER_GESTURE;
        }
        if matches!(anim, UiPlayerAnim::TorsoAttack | UiPlayerAnim::TorsoAttack2) {
            self.torso_animation_timer_ms = UI_TIMER_ATTACK;
        }
    }

    /// `UI_SetTorsoAnim`.
    fn set_torso_anim(&mut self, fallback: UiPlayerAnim) {
        let chosen = self.pending_torso_anim.take().unwrap_or(fallback);
        self.force_torso_anim(chosen);
    }

    fn stand_anim_for_active_weapon(&self) -> UiPlayerAnim {
        let weapon = if self.target_weapon.is_some() {
            Some(self.current_weapon)
        } else {
            None
        };
        UiTorsoAction::Stand.to_anim(weapon)
    }

    /// `UI_TorsoSequencing`.
    fn torso_sequencing(&mut self) {
        let current_anim = self.current_torso_anim();

        if let Some(target) = self.target_weapon
            && target != self.current_weapon
            && current_anim != UiPlayerAnim::TorsoDrop
        {
            self.torso_animation_timer_ms = UI_TIMER_WEAPON_SWITCH;
            self.force_torso_anim(UiPlayerAnim::TorsoDrop);
        }

        if self.torso_animation_timer_ms > 0 {
            return;
        }

        match current_anim {
            UiPlayerAnim::TorsoGesture
            | UiPlayerAnim::TorsoAttack
            | UiPlayerAnim::TorsoAttack2
            | UiPlayerAnim::TorsoRaise => {
                let stand = self.stand_anim_for_active_weapon();
                self.set_torso_anim(stand);
            }
            UiPlayerAnim::TorsoDrop => {
                if let Some(target) = self.target_weapon {
                    self.current_weapon = target;
                    self.last_weapon = target;
                }
                self.pending_weapon = None;
                self.weapon_timer_ms = 0;
                self.torso_animation_timer_ms = UI_TIMER_WEAPON_SWITCH;
                self.force_torso_anim(UiPlayerAnim::TorsoRaise);
            }
            _ => {}
        }
    }

    /// `UI_LegsSequencing`.
    fn legs_sequencing(&mut self) {
        let current_anim = self.current_legs_anim();

        if self.legs_animation_timer_ms > 0 {
            if current_anim == UiPlayerAnim::LegsJump {
                let elapsed = f64::from(UI_TIMER_JUMP.saturating_sub(self.legs_animation_timer_ms));
                let phase = std::f64::consts::PI * elapsed / f64::from(UI_TIMER_JUMP);
                self.jump_height = f64_to_f32(f64::from(JUMP_HEIGHT) * phase.sin());
            }
            return;
        }

        if current_anim == UiPlayerAnim::LegsJump {
            self.force_legs_anim(UiPlayerAnim::LegsLand);
            self.legs_animation_timer_ms = UI_TIMER_LAND;
            self.jump_height = 0.0;
            return;
        }

        if current_anim == UiPlayerAnim::LegsLand {
            self.set_legs_anim(UiPlayerAnim::LegsIdle);
        }
    }

    /// `UI_MovedirAdjustment`.
    fn movedir_adjustment(&self) -> f32 {
        let relative = vector_subtract(&self.view_angles, &self.move_angles);
        let (mut move_vec, _, _) = angle_vectors(&relative);

        if q_fabs(move_vec[0]) < 0.01 {
            move_vec[0] = 0.0;
        }
        if q_fabs(move_vec[1]) < 0.01 {
            move_vec[1] = 0.0;
        }

        if move_vec[1] == 0.0 && move_vec[0] > 0.0 {
            return 0.0;
        }
        if move_vec[1] < 0.0 && move_vec[0] > 0.0 {
            return 22.0;
        }
        if move_vec[1] < 0.0 && move_vec[0] == 0.0 {
            return 45.0;
        }
        if move_vec[1] < 0.0 && move_vec[0] < 0.0 {
            return -22.0;
        }
        if move_vec[1] == 0.0 && move_vec[0] < 0.0 {
            return 0.0;
        }
        if move_vec[1] > 0.0 && move_vec[0] < 0.0 {
            return 22.0;
        }
        if move_vec[1] > 0.0 && move_vec[0] == 0.0 {
            return -45.0;
        }

        -22.0
    }

    /// `UI_PlayerAngles` returning `(legs_angles, torso_angles, head_angles)`.
    fn player_angles(&mut self, frame_time_ms: i32) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let mut head_angles = self.view_angles;
        head_angles[YAW] = angle_mod(head_angles[YAW]);
        let mut legs_angles = [0.0_f32; 3];
        let mut torso_angles = [0.0_f32; 3];

        // Allow slight yaw drift while standing idle; snap all axes toward alignment otherwise.
        let current_legs = self.current_legs_anim();
        let current_torso = self.current_torso_anim();
        if current_legs != UiPlayerAnim::LegsIdle
            || !matches!(
                current_torso,
                UiPlayerAnim::TorsoStand | UiPlayerAnim::TorsoStand2
            )
        {
            self.torso.yawing = SwingState::Swinging;
            self.torso.pitching = SwingState::Swinging;
            self.legs.yawing = SwingState::Swinging;
        }

        let adjust = self.movedir_adjustment();
        legs_angles[YAW] = head_angles[YAW] + adjust;
        torso_angles[YAW] = head_angles[YAW] + 0.25 * adjust;

        self.torso.swing_yaw(
            torso_angles[YAW],
            TORSO_YAW_SWING_TOLERANCE,
            TORSO_YAW_CLAMP_TOLERANCE,
            SWING_SPEED,
            frame_time_ms,
        );
        self.legs.swing_yaw(
            legs_angles[YAW],
            LEGS_YAW_SWING_TOLERANCE,
            LEGS_YAW_CLAMP_TOLERANCE,
            SWING_SPEED,
            frame_time_ms,
        );

        torso_angles[YAW] = self.torso.yaw_angle;
        legs_angles[YAW] = self.legs.yaw_angle;

        // Torso absorbs 75% of view pitch; head absorbs the remaining 25%.
        let dest_pitch = if head_angles[PITCH] > 180.0 {
            (-360.0 + head_angles[PITCH]) * 0.75
        } else {
            head_angles[PITCH] * 0.75
        };
        self.torso.swing_pitch(
            dest_pitch,
            TORSO_PITCH_SWING_TOLERANCE,
            TORSO_PITCH_CLAMP_TOLERANCE,
            TORSO_PITCH_SWING_SPEED,
            frame_time_ms,
        );
        torso_angles[PITCH] = self.torso.pitch_angle;

        if self.fixed_torso == AxisLock::Fixed {
            torso_angles[PITCH] = 0.0;
        }

        if self.fixed_legs == AxisLock::Fixed {
            legs_angles[YAW] = torso_angles[YAW];
            legs_angles[PITCH] = 0.0;
            legs_angles[ROLL] = 0.0;
        }

        // Convert world angles into hierarchical relative angles (`head -> torso -> legs`).
        head_angles = angles_subtract(&head_angles, &torso_angles);
        torso_angles = angles_subtract(&torso_angles, &legs_angles);

        (legs_angles, torso_angles, head_angles)
    }

    /// `UI_MachinegunSpinAngle`.
    fn machinegun_spin_angle(&mut self, now_ms: i32) -> f32 {
        let delta = now_ms.saturating_sub(self.barrel_time_ms).max(0);
        let angle = match self.barrel_spinning {
            BarrelSpinState::Spinning => self.barrel_angle + i32_to_f32(delta) * SPIN_SPEED,
            BarrelSpinState::Coasting => {
                let clamped = delta.min(COAST_TIME);
                let coast_frac = i32_to_f32(COAST_TIME - clamped) / i32_to_f32(COAST_TIME);
                let speed = f32::midpoint(SPIN_SPEED, coast_frac);
                self.barrel_angle + i32_to_f32(clamped) * speed
            }
        };

        let is_attacking = matches!(
            self.current_torso_anim(),
            UiPlayerAnim::TorsoAttack | UiPlayerAnim::TorsoAttack2
        );
        let desired_state = if is_attacking {
            BarrelSpinState::Spinning
        } else {
            BarrelSpinState::Coasting
        };
        if self.barrel_spinning != desired_state {
            self.barrel_time_ms = now_ms;
            self.barrel_angle = angle_mod(angle);
            self.barrel_spinning = desired_state;
        }

        angle
    }
}
