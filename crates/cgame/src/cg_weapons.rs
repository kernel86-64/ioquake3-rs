//! Native cgame player `animation.cfg` parser, torso/legs lerp controller,
//! weapon visual/firing metadata, view-weapon placement, and entity event
//! dispatcher (`code/cgame/cg_players.c`, `cg_weapons.c`, `cg_event.c`).

use std::fmt;

use ioq3_qcommon::q_math::{
    Vec3, angle_mod, angle_subtract, angles_subtract, angles_to_axis, byte_to_dir, dot_product,
    vector_ma, vector_normalize,
};
use ioq3_qcommon::q_shared::Parser;

/// Number of core Quake III Arena player animations (`BOTH_DEATH1..=LEGS_TURN`).
pub const MAX_ANIMATIONS: usize = 25;

/// Bit toggled each time an animation restarts so identical sequences can be detected
/// (`ANIM_TOGGLEBIT` in `code/game/bg_public.h`).
pub const ANIM_TOGGLEBIT: i32 = 128;

/// Default yaw swing speed in degrees per millisecond (`cg_swingSpeed` default `"0.3"`).
pub const DEFAULT_SWING_SPEED: f32 = 0.3;

/// Duration of the programmatic torso pain twitch in milliseconds (`PAIN_TWITCH_TIME`).
pub const PAIN_TWITCH_TIME_MS: i32 = 200;

/// Duration of the downward view-weapon landing deflection in milliseconds (`LAND_DEFLECT_TIME`).
pub const LAND_DEFLECT_TIME_MS: i32 = 150;

/// Duration of the upward view-weapon landing return in milliseconds (`LAND_RETURN_TIME`).
pub const LAND_RETURN_TIME_MS: i32 = 300;

/// First event sequence toggle bit (`EV_EVENT_BIT1`).
pub const EV_EVENT_BIT1: i32 = 0x0000_0100;

/// Second event sequence toggle bit (`EV_EVENT_BIT2`).
pub const EV_EVENT_BIT2: i32 = 0x0000_0200;

/// Mask of the sequence toggle bits carried in `entityState_t.event` (`EV_EVENT_BITS`).
pub const EV_EVENT_BITS: i32 = EV_EVENT_BIT1 | EV_EVENT_BIT2;

/// `WP_NONE` — no weapon selected.
pub const WP_NONE: i32 = 0;
/// `WP_GAUNTLET` — melee gauntlet.
pub const WP_GAUNTLET: i32 = 1;
/// `WP_MACHINEGUN` — rapid-fire hitscan machinegun.
pub const WP_MACHINEGUN: i32 = 2;
/// `WP_SHOTGUN` — 11-pellet hitscan shotgun.
pub const WP_SHOTGUN: i32 = 3;
/// `WP_GRENADE_LAUNCHER` — bouncing grenade launcher.
pub const WP_GRENADE_LAUNCHER: i32 = 4;
/// `WP_ROCKET_LAUNCHER` — high-splash rocket launcher.
pub const WP_ROCKET_LAUNCHER: i32 = 5;
/// `WP_LIGHTNING` — continuous-beam lightning gun.
pub const WP_LIGHTNING: i32 = 6;
/// `WP_RAILGUN` — instant slug railgun.
pub const WP_RAILGUN: i32 = 7;
/// `WP_PLASMAGUN` — rapid plasma bolt gun.
pub const WP_PLASMAGUN: i32 = 8;
/// `WP_BFG` — BFG10K plasma cannon.
pub const WP_BFG: i32 = 9;
/// Number of standard Quake III Arena weapons (`WP_GAUNTLET..=WP_BFG`).
pub const NUM_BASE_WEAPONS: usize = 9;

/// `EV_NONE` — no event.
pub const EV_NONE: i32 = 0;
/// `EV_FOOTSTEP` — normal footstep sound.
pub const EV_FOOTSTEP: i32 = 1;
/// `EV_FOOTSTEP_METAL` — metallic surface footstep.
pub const EV_FOOTSTEP_METAL: i32 = 2;
/// `EV_FOOTSPLASH` — shallow-water splash step.
pub const EV_FOOTSPLASH: i32 = 3;
/// `EV_FOOTWADE` — waist-deep water wade step.
pub const EV_FOOTWADE: i32 = 4;
/// `EV_SWIM` — swimming stroke splash.
pub const EV_SWIM: i32 = 5;
/// `EV_FALL_SHORT` — small landing impact.
pub const EV_FALL_SHORT: i32 = 10;
/// `EV_FALL_MEDIUM` — medium landing impact with minor damage.
pub const EV_FALL_MEDIUM: i32 = 11;
/// `EV_FALL_FAR` — heavy landing impact.
pub const EV_FALL_FAR: i32 = 12;
/// `EV_JUMP_PAD` — jump pad launch event.
pub const EV_JUMP_PAD: i32 = 13;
/// `EV_JUMP` — player jump voice event.
pub const EV_JUMP: i32 = 14;
/// `EV_WATER_TOUCH` — feet entered water.
pub const EV_WATER_TOUCH: i32 = 15;
/// `EV_WATER_LEAVE` — feet exited water.
pub const EV_WATER_LEAVE: i32 = 16;
/// `EV_WATER_UNDER` — head submerged under water.
pub const EV_WATER_UNDER: i32 = 17;
/// `EV_WATER_CLEAR` — head surfaced from water.
pub const EV_WATER_CLEAR: i32 = 18;
/// `EV_ITEM_PICKUP` — local/predicted item pickup.
pub const EV_ITEM_PICKUP: i32 = 19;
/// `EV_GLOBAL_ITEM_PICKUP` — broadcast powerup or team item pickup.
pub const EV_GLOBAL_ITEM_PICKUP: i32 = 20;
/// `EV_NOAMMO` — trigger pulled with empty weapon.
pub const EV_NOAMMO: i32 = 21;
/// `EV_CHANGE_WEAPON` — weapon switch started.
pub const EV_CHANGE_WEAPON: i32 = 22;
/// `EV_FIRE_WEAPON` — weapon fired.
pub const EV_FIRE_WEAPON: i32 = 23;
/// `EV_PLAYER_TELEPORT_IN` — player arrived from teleporter.
pub const EV_PLAYER_TELEPORT_IN: i32 = 42;
/// `EV_PLAYER_TELEPORT_OUT` — player departed into teleporter.
pub const EV_PLAYER_TELEPORT_OUT: i32 = 43;
/// `EV_BULLET_HIT_FLESH` — hitscan bullet struck a player.
pub const EV_BULLET_HIT_FLESH: i32 = 48;
/// `EV_BULLET_HIT_WALL` — hitscan bullet struck world geometry.
pub const EV_BULLET_HIT_WALL: i32 = 49;
/// `EV_MISSILE_HIT` — projectile directly struck a player.
pub const EV_MISSILE_HIT: i32 = 50;
/// `EV_MISSILE_MISS` — projectile struck a non-metal wall.
pub const EV_MISSILE_MISS: i32 = 51;
/// `EV_MISSILE_MISS_METAL` — projectile struck a metallic surface.
pub const EV_MISSILE_MISS_METAL: i32 = 52;
/// `EV_RAILTRAIL` — railgun beam and optional wall impact.
pub const EV_RAILTRAIL: i32 = 53;
/// `EV_SHOTGUN` — shotgun pellet blast event.
pub const EV_SHOTGUN: i32 = 54;
/// `EV_PAIN` — player took damage (`event_parm` carries health).
pub const EV_PAIN: i32 = 56;
/// `EV_DEATH1` — player death animation/voice variant 1.
pub const EV_DEATH1: i32 = 57;
/// `EV_DEATH2` — player death animation/voice variant 2.
pub const EV_DEATH2: i32 = 58;
/// `EV_DEATH3` — player death animation/voice variant 3.
pub const EV_DEATH3: i32 = 59;
/// `EV_GIB_PLAYER` — player gibbed into fragments.
pub const EV_GIB_PLAYER: i32 = 64;

const PITCH: usize = 0;
const YAW: usize = 1;
const ROLL: usize = 2;

const MOVEMENT_OFFSETS: [f32; 8] = [0.0, 22.0, 45.0, -22.0, 0.0, 22.0, -45.0, -22.0];

// ============================================================================
// Player animation.cfg parser & lerp controller (`code/cgame/cg_players.c`)
// ============================================================================

/// All 25 core Quake III Arena player animations (`animNumber_t` in `bg_public.h`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(usize)]
pub enum PlayerAnim {
    /// Full-body death sequence 1 (`BOTH_DEATH1`).
    BothDeath1 = 0,
    /// Full-body dead pose 1 (`BOTH_DEAD1`).
    BothDead1 = 1,
    /// Full-body death sequence 2 (`BOTH_DEATH2`).
    BothDeath2 = 2,
    /// Full-body dead pose 2 (`BOTH_DEAD2`).
    BothDead2 = 3,
    /// Full-body death sequence 3 (`BOTH_DEATH3`).
    BothDeath3 = 4,
    /// Full-body dead pose 3 (`BOTH_DEAD3`).
    BothDead3 = 5,
    /// Upper-body taunt gesture (`TORSO_GESTURE`).
    TorsoGesture = 6,
    /// Upper-body primary weapon attack (`TORSO_ATTACK`).
    TorsoAttack = 7,
    /// Upper-body gauntlet attack (`TORSO_ATTACK2`).
    TorsoAttack2 = 8,
    /// Upper-body weapon lower/drop (`TORSO_DROP`).
    TorsoDrop = 9,
    /// Upper-body weapon raise (`TORSO_RAISE`).
    TorsoRaise = 10,
    /// Upper-body idle stance with weapon (`TORSO_STAND`).
    TorsoStand = 11,
    /// Upper-body idle stance with gauntlet (`TORSO_STAND2`).
    TorsoStand2 = 12,
    /// Lower-body crouching walk (`LEGS_WALKCR`).
    LegsWalkCr = 13,
    /// Lower-body upright walk (`LEGS_WALK`).
    LegsWalk = 14,
    /// Lower-body forward run (`LEGS_RUN`).
    LegsRun = 15,
    /// Lower-body backward run (`LEGS_BACK`).
    LegsBack = 16,
    /// Lower-body swimming cycle (`LEGS_SWIM`).
    LegsSwim = 17,
    /// Lower-body forward jump (`LEGS_JUMP`).
    LegsJump = 18,
    /// Lower-body forward landing (`LEGS_LAND`).
    LegsLand = 19,
    /// Lower-body backward jump (`LEGS_JUMPB`).
    LegsJumpB = 20,
    /// Lower-body backward landing (`LEGS_LANDB`).
    LegsLandB = 21,
    /// Lower-body standing idle (`LEGS_IDLE`).
    LegsIdle = 22,
    /// Lower-body crouching idle (`LEGS_IDLECR`).
    LegsIdleCr = 23,
    /// Lower-body in-place turn shuffle (`LEGS_TURN`).
    LegsTurn = 24,
}

impl PlayerAnim {
    /// All 25 animations in `animation.cfg` file order.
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

    /// Zero-based index into [`PlayerAnimationConfig::animations`].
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

    /// Integer animation index matching `animNumber_t`.
    pub const fn as_i32(self) -> i32 {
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

    /// Decode a raw animation number, masking off [`ANIM_TOGGLEBIT`].
    pub const fn from_raw(raw: i32) -> Option<Self> {
        match raw & !ANIM_TOGGLEBIT {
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

impl TryFrom<i32> for PlayerAnim {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_raw(value).ok_or(value)
    }
}

/// Player footstep sound bank (`footstep_t` in `code/cgame/cg_local.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum FootstepKind {
    /// Standard soft footsteps (`"default"` / `"normal"`).
    #[default]
    Normal,
    /// Heavy combat boots (`"boot"`).
    Boot,
    /// Organic flesh steps (`"flesh"`).
    Flesh,
    /// Heavy mechanical steps (`"mech"`).
    Mech,
    /// Hover/energy steps (`"energy"`).
    Energy,
    /// Metallic grating surface steps (`FOOTSTEP_METAL`).
    Metal,
    /// Water splash steps (`FOOTSTEP_SPLASH`).
    Splash,
}

impl FootstepKind {
    /// Return one of the four baseq3 footstep sound paths for this bank (`variant % 4`).
    pub const fn sound_path(self, variant: usize) -> &'static str {
        const TABLE: [[&str; 4]; 7] = [
            [
                "sound/player/footsteps/step1.wav",
                "sound/player/footsteps/step2.wav",
                "sound/player/footsteps/step3.wav",
                "sound/player/footsteps/step4.wav",
            ],
            [
                "sound/player/footsteps/boot1.wav",
                "sound/player/footsteps/boot2.wav",
                "sound/player/footsteps/boot3.wav",
                "sound/player/footsteps/boot4.wav",
            ],
            [
                "sound/player/footsteps/flesh1.wav",
                "sound/player/footsteps/flesh2.wav",
                "sound/player/footsteps/flesh3.wav",
                "sound/player/footsteps/flesh4.wav",
            ],
            [
                "sound/player/footsteps/mech1.wav",
                "sound/player/footsteps/mech2.wav",
                "sound/player/footsteps/mech3.wav",
                "sound/player/footsteps/mech4.wav",
            ],
            [
                "sound/player/footsteps/energy1.wav",
                "sound/player/footsteps/energy2.wav",
                "sound/player/footsteps/energy3.wav",
                "sound/player/footsteps/energy4.wav",
            ],
            [
                "sound/player/footsteps/clank1.wav",
                "sound/player/footsteps/clank2.wav",
                "sound/player/footsteps/clank3.wav",
                "sound/player/footsteps/clank4.wav",
            ],
            [
                "sound/player/footsteps/splash1.wav",
                "sound/player/footsteps/splash2.wav",
                "sound/player/footsteps/splash3.wav",
                "sound/player/footsteps/splash4.wav",
            ],
        ];
        let bank = match self {
            Self::Normal => 0,
            Self::Boot => 1,
            Self::Flesh => 2,
            Self::Mech => 3,
            Self::Energy => 4,
            Self::Metal => 5,
            Self::Splash => 6,
        };
        TABLE[bank][variant & 3]
    }
}

/// Model pronoun gender parsed from `sex` in `animation.cfg` (`gender_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Gender {
    /// Male pronouns (`m`).
    #[default]
    Male,
    /// Female pronouns (`f`).
    Female,
    /// Neuter pronouns (`n`).
    Neuter,
}

/// Frame range and timing definition for a single player animation (`animation_t`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnimationDef {
    /// First MD3 frame index (for `LEGS_*`, already adjusted by the upper-body `skip` offset).
    pub first_frame: i32,
    /// Total number of frames in the sequence (always non-negative after parsing).
    pub num_frames: i32,
    /// Number of trailing frames that loop (`0` for non-looping sequences).
    pub loop_frames: i32,
    /// Milliseconds between consecutive frames (`1000 / fps`).
    pub frame_lerp_ms: i32,
    /// Milliseconds to interpolate into the first frame (`1000 / fps`).
    pub initial_lerp_ms: i32,
    /// Whether the sequence plays in reverse frame order.
    pub reversed: bool,
    /// Whether the sequence oscillates forward then backward.
    pub flipflop: bool,
}

/// Parsed contents of a player model's `animation.cfg` (`CG_ParseAnimationFile`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerAnimationConfig {
    /// Model gender (`sex` directive; defaults to [`Gender::Male`]).
    pub sex: Gender,
    /// Footstep sound category (`footsteps` directive; defaults to [`FootstepKind::Normal`]).
    pub footsteps: FootstepKind,
    /// Head icon view offset (`headoffset` directive; defaults to `[0.0; 3]`).
    pub head_offset: [f32; 3],
    /// Whether legs always lock to torso yaw with zero pitch/roll (`fixedlegs`).
    pub fixed_legs: bool,
    /// Whether torso pitch is locked to zero (`fixedtorso`).
    pub fixed_torso: bool,
    /// All 25 parsed animations indexed by [`PlayerAnim::index`].
    pub animations: [AnimationDef; MAX_ANIMATIONS],
}

impl PlayerAnimationConfig {
    /// Look up the [`AnimationDef`] for a typed [`PlayerAnim`].
    pub const fn animation(&self, anim: PlayerAnim) -> &AnimationDef {
        &self.animations[anim.index()]
    }
}

/// Errors produced when parsing a Quake III Arena `animation.cfg` file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AnimParseError {
    /// Input ended before all 25 animation rows were parsed.
    UnexpectedEof {
        /// Zero-based index of the animation row being read.
        animation_index: usize,
        /// Name of the missing field (`"first_frame"`, `"num_frames"`, `"loop_frames"`, or `"fps"`).
        field: &'static str,
    },
    /// A numeric directive argument or animation table field could not be parsed.
    InvalidNumber {
        /// Name of the field or directive that failed to parse.
        field: &'static str,
        /// Raw token text encountered.
        token: String,
    },
    /// A `headoffset` directive was missing one or more of its three coordinates.
    IncompleteHeadOffset,
    /// A header directive (`sex` or `footsteps`) had no following value token.
    MissingDirectiveValue {
        /// Directive keyword missing its argument.
        directive: &'static str,
    },
}

impl fmt::Display for AnimParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof {
                animation_index,
                field,
            } => write!(
                f,
                "unexpected EOF reading {field} for animation {animation_index}"
            ),
            Self::InvalidNumber { field, token } => {
                write!(f, "invalid numeric value {token:?} for {field}")
            }
            Self::IncompleteHeadOffset => {
                write!(f, "headoffset directive requires three numeric coordinates")
            }
            Self::MissingDirectiveValue { directive } => {
                write!(f, "directive {directive:?} is missing its value")
            }
        }
    }
}

impl std::error::Error for AnimParseError {}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C CG_ParseAnimationFile int truncation of 1000 / fps"
)]
fn fps_to_lerp_ms(fps: f32) -> i32 {
    let clamped = (1000.0_f32 / fps).clamp(0.0, f32::from(i16::MAX) * 1000.0);
    clamped as i32
}

fn token_to_str<'a>(token: &'a [u8], field: &'static str) -> Result<&'a str, AnimParseError> {
    let Ok(text) = std::str::from_utf8(token) else {
        return Err(AnimParseError::InvalidNumber {
            field,
            token: String::from_utf8_lossy(token).into_owned(),
        });
    };
    Ok(text)
}

fn parse_i32_token(token: &[u8], field: &'static str) -> Result<i32, AnimParseError> {
    let text = token_to_str(token, field)?;
    let Ok(value) = text.parse::<i32>() else {
        return Err(AnimParseError::InvalidNumber {
            field,
            token: text.to_string(),
        });
    };
    Ok(value)
}

fn parse_f32_token(token: &[u8], field: &'static str) -> Result<f32, AnimParseError> {
    let text = token_to_str(token, field)?;
    let Ok(value) = text.parse::<f32>() else {
        return Err(AnimParseError::InvalidNumber {
            field,
            token: text.to_string(),
        });
    };
    if !value.is_finite() {
        return Err(AnimParseError::InvalidNumber {
            field,
            token: text.to_string(),
        });
    }
    Ok(value)
}

fn parse_footstep_kind(name: &str) -> Option<FootstepKind> {
    if name.eq_ignore_ascii_case("default") || name.eq_ignore_ascii_case("normal") {
        Some(FootstepKind::Normal)
    } else if name.eq_ignore_ascii_case("boot") {
        Some(FootstepKind::Boot)
    } else if name.eq_ignore_ascii_case("flesh") {
        Some(FootstepKind::Flesh)
    } else if name.eq_ignore_ascii_case("mech") {
        Some(FootstepKind::Mech)
    } else if name.eq_ignore_ascii_case("energy") {
        Some(FootstepKind::Energy)
    } else if name.eq_ignore_ascii_case("metal") {
        Some(FootstepKind::Metal)
    } else if name.eq_ignore_ascii_case("splash") {
        Some(FootstepKind::Splash)
    } else {
        None
    }
}

fn parse_animation_header(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
    config: &mut PlayerAnimationConfig,
) -> Result<(), AnimParseError> {
    loop {
        let prev = *cursor;
        let token = parser.parse(cursor);
        if token.is_empty() {
            break;
        }
        let text_tok = String::from_utf8_lossy(&token);
        if text_tok.eq_ignore_ascii_case("footsteps") {
            let val = parser.parse(cursor);
            if val.is_empty() {
                return Err(AnimParseError::MissingDirectiveValue {
                    directive: "footsteps",
                });
            }
            if let Some(kind) = parse_footstep_kind(&String::from_utf8_lossy(&val)) {
                config.footsteps = kind;
            }
            continue;
        }
        if text_tok.eq_ignore_ascii_case("headoffset") {
            for axis in &mut config.head_offset {
                let coord = parser.parse(cursor);
                if coord.is_empty() {
                    return Err(AnimParseError::IncompleteHeadOffset);
                }
                *axis = parse_f32_token(&coord, "headoffset")?;
            }
            continue;
        }
        if text_tok.eq_ignore_ascii_case("sex") {
            let val = parser.parse(cursor);
            if val.is_empty() {
                return Err(AnimParseError::MissingDirectiveValue { directive: "sex" });
            }
            config.sex = match val[0] {
                b'f' | b'F' => Gender::Female,
                b'n' | b'N' => Gender::Neuter,
                _ => Gender::Male,
            };
            continue;
        }
        if text_tok.eq_ignore_ascii_case("fixedlegs") {
            config.fixed_legs = true;
            continue;
        }
        if text_tok.eq_ignore_ascii_case("fixedtorso") {
            config.fixed_torso = true;
            continue;
        }
        // First numeric token begins the animation table; unget it.
        if token[0].is_ascii_digit() {
            *cursor = prev;
            break;
        }
    }
    Ok(())
}

fn parse_animation_row(
    parser: &mut Parser,
    cursor: &mut Option<&[u8]>,
    animation_index: usize,
) -> Result<AnimationDef, AnimParseError> {
    let tok_first = parser.parse(cursor);
    if tok_first.is_empty() {
        return Err(AnimParseError::UnexpectedEof {
            animation_index,
            field: "first_frame",
        });
    }
    let first_frame = parse_i32_token(&tok_first, "first_frame")?;

    let tok_num = parser.parse(cursor);
    if tok_num.is_empty() {
        return Err(AnimParseError::UnexpectedEof {
            animation_index,
            field: "num_frames",
        });
    }
    let mut num_frames = parse_i32_token(&tok_num, "num_frames")?;
    let mut reversed = false;
    if num_frames < 0 {
        num_frames = num_frames.saturating_neg();
        reversed = true;
    }

    let tok_loop = parser.parse(cursor);
    if tok_loop.is_empty() {
        return Err(AnimParseError::UnexpectedEof {
            animation_index,
            field: "loop_frames",
        });
    }
    let loop_frames = parse_i32_token(&tok_loop, "loop_frames")?;

    let tok_fps = parser.parse(cursor);
    if tok_fps.is_empty() {
        return Err(AnimParseError::UnexpectedEof {
            animation_index,
            field: "fps",
        });
    }
    let mut fps = parse_f32_token(&tok_fps, "fps")?;
    if fps == 0.0 {
        fps = 1.0;
    } else if fps < 0.0 {
        return Err(AnimParseError::InvalidNumber {
            field: "fps",
            token: String::from_utf8_lossy(&tok_fps).into_owned(),
        });
    }
    let lerp_ms = fps_to_lerp_ms(fps);

    Ok(AnimationDef {
        first_frame,
        num_frames,
        loop_frames,
        frame_lerp_ms: lerp_ms,
        initial_lerp_ms: lerp_ms,
        reversed,
        flipflop: false,
    })
}

/// Parse a Quake III Arena player `animation.cfg` file (`CG_ParseAnimationFile`).
///
/// Parses optional header directives (`sex`, `footsteps`, `headoffset`, `fixedlegs`,
/// `fixedtorso`), skips `//` and `/* ... */` comments, reads all 25 animation rows
/// (`BOTH_DEATH1..=LEGS_TURN`), handles negative `num_frames` as reversed sequences,
/// and applies the Quake III lower-body frame skip adjustment
/// `skip = LEGS_WALKCR.first_frame - TORSO_GESTURE.first_frame` to every `LEGS_*`
/// animation so frame indices match `lower.md3`.
///
/// # Errors
///
/// Returns [`AnimParseError`] if a directive is truncated, a numeric token cannot
/// be parsed, or the file ends before all 25 animations are read.
pub fn parse_animation_cfg(text: &str) -> Result<PlayerAnimationConfig, AnimParseError> {
    let mut config = PlayerAnimationConfig::default();
    let mut parser = Parser::new();
    let mut cursor: Option<&[u8]> = Some(text.as_bytes());

    parse_animation_header(&mut parser, &mut cursor, &mut config)?;

    let legs_start = PlayerAnim::LegsWalkCr.index();
    let torso_gesture = PlayerAnim::TorsoGesture.index();
    let mut skip = 0_i32;

    for i in 0..MAX_ANIMATIONS {
        let mut def = parse_animation_row(&mut parser, &mut cursor, i)?;
        if i == legs_start {
            skip = def.first_frame - config.animations[torso_gesture].first_frame;
        }
        if i >= legs_start {
            def.first_frame -= skip;
        }
        config.animations[i] = def;
    }

    Ok(config)
}

/// Whether a yaw or pitch angle follower in [`LerpFrame`] is currently swinging
/// toward its destination (`qboolean yawing` / `pitching` in `cg_players.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum SwingState {
    /// Angle is within tolerance and stationary.
    #[default]
    Idle,
    /// Angle is actively interpolating toward its destination.
    Swinging,
}

impl SwingState {
    /// Return `true` when actively swinging toward the target angle.
    pub const fn is_swinging(self) -> bool {
        matches!(self, Self::Swinging)
    }
}

/// Per-body-part MD3 frame interpolation and angle swing state (`lerpFrame_t`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LerpFrame {
    /// Previous MD3 frame index being blended out.
    pub old_frame: i32,
    /// Timestamp (ms) when `old_frame` was exact.
    pub old_frame_time: i32,
    /// Current target MD3 frame index being blended in.
    pub frame: i32,
    /// Timestamp (ms) when `frame` will be exact.
    pub frame_time: i32,
    /// Blend weight in `0.0..=1.0` (`1.0` = all `old_frame`, `0.0` = all `frame`).
    pub backlerp: f32,
    /// Current yaw angle in degrees.
    pub yaw_angle: f32,
    /// Whether `yaw_angle` is currently swinging toward its destination.
    pub yawing: SwingState,
    /// Current pitch angle in degrees.
    pub pitch_angle: f32,
    /// Whether `pitch_angle` is currently swinging toward its destination.
    pub pitching: SwingState,
    /// Active animation number (including [`ANIM_TOGGLEBIT`]); `-1` before first run.
    pub animation_number: i32,
    /// Timestamp (ms) when the first frame of the current animation is exact.
    pub animation_time: i32,
}

impl Default for LerpFrame {
    fn default() -> Self {
        Self::new()
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C CG_RunLerpFrame integer truncation of f * speedScale"
)]
fn scale_frame_index(frame_offset: i32, speed_scale: f32) -> i32 {
    if !speed_scale.is_finite() || speed_scale <= 0.0 {
        return 0;
    }
    let scaled = f64::from(frame_offset) * f64::from(speed_scale);
    let clamped = scaled.clamp(0.0, f64::from(i32::MAX));
    clamped as i32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C float backlerp division in CG_RunLerpFrame"
)]
fn compute_backlerp(now_ms: i32, old_frame_time: i32, frame_time: i32) -> f32 {
    if frame_time <= old_frame_time {
        return 0.0;
    }
    let elapsed = f64::from(now_ms - old_frame_time);
    let span = f64::from(frame_time - old_frame_time);
    (1.0_f64 - elapsed / span).clamp(0.0, 1.0) as f32
}

impl LerpFrame {
    /// Construct an uninitialized [`LerpFrame`] (`animation_number = -1`).
    pub const fn new() -> Self {
        Self {
            old_frame: 0,
            old_frame_time: 0,
            frame: 0,
            frame_time: 0,
            backlerp: 0.0,
            yaw_angle: 0.0,
            yawing: SwingState::Idle,
            pitch_angle: 0.0,
            pitching: SwingState::Idle,
            animation_number: -1,
            animation_time: 0,
        }
    }

    /// Reset frame timing and snap both `old_frame` and `frame` to the start of
    /// `animation_number` (`CG_ClearLerpFrame`).
    pub fn clear(&mut self, config: &PlayerAnimationConfig, animation_number: i32, now_ms: i32) {
        let Some(anim_kind) = PlayerAnim::from_raw(animation_number) else {
            return;
        };
        let anim = config.animation(anim_kind);
        self.frame_time = now_ms;
        self.old_frame_time = now_ms;
        self.animation_number = animation_number;
        self.animation_time = self.frame_time + anim.initial_lerp_ms;
        self.old_frame = anim.first_frame;
        self.frame = anim.first_frame;
        self.backlerp = 0.0;
    }

    /// Advance animation frame interpolation to `now_ms` (`CG_RunLerpFrame`).
    ///
    /// Automatically restarts or switches sequences whenever `new_animation` differs
    /// from [`Self::animation_number`] (including [`ANIM_TOGGLEBIT`] flips), handles
    /// looping, non-looping hold-at-end, reversed, and flipflop animations, scales
    /// playback rate by `speed_scale` (e.g. `1.5` for Haste), and keeps `backlerp`
    /// within `0.0..=1.0`.
    pub fn run_lerp_frame(
        &mut self,
        config: &PlayerAnimationConfig,
        new_animation: i32,
        now_ms: i32,
        speed_scale: f32,
    ) {
        let Some(anim_kind) = PlayerAnim::from_raw(new_animation) else {
            return;
        };
        let anim = config.animation(anim_kind);

        // See if the animation sequence is switching (including toggle bit flips).
        if new_animation != self.animation_number {
            self.animation_number = new_animation;
            self.animation_time = self.frame_time + anim.initial_lerp_ms;
        }

        // If we have passed the current frame, move it to old_frame and calculate a new frame.
        if now_ms >= self.frame_time {
            self.old_frame = self.frame;
            self.old_frame_time = self.frame_time;

            if anim.frame_lerp_ms <= 0 || anim.num_frames <= 0 {
                return;
            }
            if now_ms < self.animation_time {
                self.frame_time = self.animation_time;
            } else {
                self.frame_time = self.old_frame_time + anim.frame_lerp_ms;
            }

            let raw_f = ((self.frame_time - self.animation_time) / anim.frame_lerp_ms).max(0);
            let mut f = scale_frame_index(raw_f, speed_scale);

            let num_frames = if anim.flipflop {
                anim.num_frames.saturating_mul(2)
            } else {
                anim.num_frames
            };

            if f >= num_frames {
                f -= num_frames;
                if anim.loop_frames > 0 {
                    f %= anim.loop_frames;
                    f += anim.num_frames - anim.loop_frames;
                } else {
                    f = num_frames - 1;
                    // Stuck at end so it can immediately transition to another sequence.
                    self.frame_time = now_ms;
                }
            }

            if anim.reversed {
                self.frame = anim.first_frame + anim.num_frames - 1 - f;
            } else if anim.flipflop && f >= anim.num_frames {
                self.frame = anim.first_frame + anim.num_frames - 1 - (f % anim.num_frames);
            } else {
                self.frame = anim.first_frame + f;
            }

            if now_ms > self.frame_time {
                self.frame_time = now_ms;
            }
        }

        if self.frame_time > now_ms + 200 {
            self.frame_time = now_ms;
        }

        if self.old_frame_time > now_ms {
            self.old_frame_time = now_ms;
        }

        self.backlerp = compute_backlerp(now_ms, self.old_frame_time, self.frame_time);
    }
}

/// Smoothly swing an angle toward `destination` with dead-zone tolerance and clamping
/// (`CG_SwingAngles` in `code/cgame/cg_players.c`).
///
/// `speed` is expressed in degrees per millisecond (matching Quake III's
/// `cg_swingSpeed` default [`DEFAULT_SWING_SPEED`] = `0.3` and torso pitch speed
/// `0.1`), and `frametime_s` is the frame duration in seconds (converted internally
/// to milliseconds via `frametime_s * 1000.0`).
pub fn swing_angles(
    destination: f32,
    swing_tolerance: f32,
    clamp_tolerance: f32,
    speed: f32,
    angle: &mut f32,
    swinging: &mut SwingState,
    frametime_s: f32,
) {
    if *swinging == SwingState::Idle {
        let swing = angle_subtract(*angle, destination);
        if swing > swing_tolerance || swing < -swing_tolerance {
            *swinging = SwingState::Swinging;
        }
    }

    if *swinging == SwingState::Idle {
        return;
    }

    // Modify the speed depending on the delta so motion feels non-linear.
    let swing = angle_subtract(destination, *angle);
    let abs_swing = swing.abs();
    let scale = if abs_swing < swing_tolerance * 0.5 {
        0.5_f32
    } else if abs_swing < swing_tolerance {
        1.0_f32
    } else {
        2.0_f32
    };

    let delta_ms = if frametime_s.is_finite() && frametime_s > 0.0 {
        frametime_s * 1000.0_f32
    } else {
        0.0_f32
    };

    if swing >= 0.0 {
        let mut move_deg = delta_ms * scale * speed;
        if move_deg >= swing {
            move_deg = swing;
            *swinging = SwingState::Idle;
        }
        *angle = angle_mod(*angle + move_deg);
    } else {
        let mut move_deg = delta_ms * scale * -speed;
        if move_deg <= swing {
            move_deg = swing;
            *swinging = SwingState::Idle;
        }
        *angle = angle_mod(*angle + move_deg);
    }

    // Clamp so the angle never trails more than `clamp_tolerance` behind destination.
    let swing = angle_subtract(destination, *angle);
    if swing > clamp_tolerance {
        *angle = angle_mod(destination - (clamp_tolerance - 1.0));
    } else if swing < -clamp_tolerance {
        *angle = angle_mod(destination + (clamp_tolerance - 1.0));
    }
}

/// Whether a player entity is alive or dead (`EF_DEAD` in `CG_PlayerAngles`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PlayerLifeState {
    /// Player is alive and may pivot legs according to `movement_dir`.
    #[default]
    Alive,
    /// Player is dead (`EF_DEAD`); legs do not twist with movement direction.
    Dead,
}

/// Alternating roll direction of the torso pain twitch (`cent->pe.painDirection`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PainTwitchDirection {
    /// Roll torso negatively (`-20 * f`).
    #[default]
    Left,
    /// Roll torso positively (`+20 * f`).
    Right,
}

/// Active torso pain twitch timing passed into [`compute_player_angles`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PainTwitch {
    /// Timestamp (ms) when the pain event occurred.
    pub pain_time_ms: i32,
    /// Current client render timestamp (ms).
    pub now_ms: i32,
    /// Roll direction for this twitch.
    pub direction: PainTwitchDirection,
}

/// Inputs to [`compute_player_angles`] (`CG_PlayerAngles` in `code/cgame/cg_players.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerAnglesInput {
    /// Interpolated player view angles `[pitch, yaw, roll]` (`cent->lerpAngles`).
    pub lerp_angles: Vec3,
    /// Current legs animation number (may include [`ANIM_TOGGLEBIT`]).
    pub legs_anim: i32,
    /// Current torso animation number (may include [`ANIM_TOGGLEBIT`]).
    pub torso_anim: i32,
    /// Encoded 8-way movement direction `0..=7` (`cent->currentState.angles2[YAW]`).
    pub movement_dir: i32,
    /// Entity velocity vector (`cent->currentState.pos.trDelta`) for banking/lean.
    pub velocity: Vec3,
    /// Whether the player is alive or dead (`EF_DEAD`).
    pub life_state: PlayerLifeState,
    /// Yaw swing speed in degrees per millisecond (`cg_swingSpeed`, default `0.3`).
    pub swing_speed: f32,
    /// Frame duration in seconds.
    pub frametime_s: f32,
    /// Optional active pain twitch state (`CG_AddPainTwitch`).
    pub pain: Option<PainTwitch>,
}

impl Default for PlayerAnglesInput {
    fn default() -> Self {
        Self {
            lerp_angles: [0.0; 3],
            legs_anim: PlayerAnim::LegsIdle.as_i32(),
            torso_anim: PlayerAnim::TorsoStand.as_i32(),
            movement_dir: 0,
            velocity: [0.0; 3],
            life_state: PlayerLifeState::Alive,
            swing_speed: DEFAULT_SWING_SPEED,
            frametime_s: 0.016,
            pain: None,
        }
    }
}

/// Hierarchical lower, upper, and head angles and rotation matrices computed by
/// [`compute_player_angles`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerAnglesOutput {
    /// World-space lower-body Euler angles `[pitch, yaw, roll]`.
    pub legs_angles: Vec3,
    /// Torso Euler angles relative to `legs_angles`.
    pub torso_angles: Vec3,
    /// Head Euler angles relative to `torso_angles`.
    pub head_angles: Vec3,
    /// 3x3 axis matrix for the lower-body MD3 model.
    pub legs_axis: [Vec3; 3],
    /// 3x3 axis matrix for the upper-body MD3 model (mounted on `tag_torso`).
    pub torso_axis: [Vec3; 3],
    /// 3x3 axis matrix for the head MD3 model (mounted on `tag_head`).
    pub head_axis: [Vec3; 3],
}

/// Split player view angles into hierarchical lower-body, upper-body, and head
/// orientations (`CG_PlayerAngles` + `CG_AddPainTwitch` in `code/cgame/cg_players.c`).
pub fn compute_player_angles(
    input: &PlayerAnglesInput,
    config: &PlayerAnimationConfig,
    legs_lerp: &mut LerpFrame,
    torso_lerp: &mut LerpFrame,
) -> PlayerAnglesOutput {
    let mut head_angles = input.lerp_angles;
    head_angles[YAW] = angle_mod(head_angles[YAW]);
    let mut legs_angles = [0.0_f32; 3];
    let mut torso_angles = [0.0_f32; 3];

    // If not standing still, always center yaw and pitch.
    let legs_base = input.legs_anim & !ANIM_TOGGLEBIT;
    let torso_base = input.torso_anim & !ANIM_TOGGLEBIT;
    if legs_base != PlayerAnim::LegsIdle.as_i32()
        || (torso_base != PlayerAnim::TorsoStand.as_i32()
            && torso_base != PlayerAnim::TorsoStand2.as_i32())
    {
        torso_lerp.yawing = SwingState::Swinging;
        torso_lerp.pitching = SwingState::Swinging;
        legs_lerp.yawing = SwingState::Swinging;
    }

    // Adjust legs for 8-way movement direction (unless dead).
    let dir_idx = match input.life_state {
        PlayerLifeState::Dead => 0,
        PlayerLifeState::Alive => usize::try_from(input.movement_dir)
            .ok()
            .filter(|&d| d < MOVEMENT_OFFSETS.len())
            .unwrap_or(0),
    };
    let offset = MOVEMENT_OFFSETS[dir_idx];
    legs_angles[YAW] = head_angles[YAW] + offset;
    torso_angles[YAW] = head_angles[YAW] + 0.25 * offset;

    // Swing torso and legs yaw.
    swing_angles(
        torso_angles[YAW],
        25.0,
        90.0,
        input.swing_speed,
        &mut torso_lerp.yaw_angle,
        &mut torso_lerp.yawing,
        input.frametime_s,
    );
    swing_angles(
        legs_angles[YAW],
        40.0,
        90.0,
        input.swing_speed,
        &mut legs_lerp.yaw_angle,
        &mut legs_lerp.yawing,
        input.frametime_s,
    );
    torso_angles[YAW] = torso_lerp.yaw_angle;
    legs_angles[YAW] = legs_lerp.yaw_angle;

    // Pitch: only show 75% of view pitch in the torso.
    let pitch_dest = if head_angles[PITCH] > 180.0 {
        (-360.0 + head_angles[PITCH]) * 0.75
    } else {
        head_angles[PITCH] * 0.75
    };
    swing_angles(
        pitch_dest,
        15.0,
        30.0,
        0.1,
        &mut torso_lerp.pitch_angle,
        &mut torso_lerp.pitching,
        input.frametime_s,
    );
    torso_angles[PITCH] = if config.fixed_torso {
        0.0
    } else {
        torso_lerp.pitch_angle
    };

    // Velocity-based lean on legs.
    let mut velocity = input.velocity;
    let speed = vector_normalize(&mut velocity);
    if speed != 0.0 {
        let lean = speed * 0.05;
        let axis = angles_to_axis(&legs_angles);
        legs_angles[ROLL] -= lean * dot_product(&velocity, &axis[1]);
        legs_angles[PITCH] += lean * dot_product(&velocity, &axis[0]);
    }

    if config.fixed_legs {
        legs_angles[YAW] = torso_angles[YAW];
        legs_angles[PITCH] = 0.0;
        legs_angles[ROLL] = 0.0;
    }

    // Pain twitch roll on torso (`CG_AddPainTwitch`).
    if let Some(pain) = input.pain {
        let elapsed = pain.now_ms - pain.pain_time_ms;
        if (0..PAIN_TWITCH_TIME_MS).contains(&elapsed) {
            let frac = 1.0
                - f32::from(u16::try_from(elapsed).unwrap_or(0))
                    / f32::from(u16::try_from(PAIN_TWITCH_TIME_MS).unwrap_or(200));
            match pain.direction {
                PainTwitchDirection::Right => torso_angles[ROLL] += 20.0 * frac,
                PainTwitchDirection::Left => torso_angles[ROLL] -= 20.0 * frac,
            }
        }
    }

    // Pull angles back out of the hierarchical tag chain.
    let rel_head = angles_subtract(&head_angles, &torso_angles);
    let rel_torso = angles_subtract(&torso_angles, &legs_angles);

    PlayerAnglesOutput {
        legs_angles,
        torso_angles: rel_torso,
        head_angles: rel_head,
        legs_axis: angles_to_axis(&legs_angles),
        torso_axis: angles_to_axis(&rel_torso),
        head_axis: angles_to_axis(&rel_head),
    }
}

// ============================================================================
// Weapon visual table & view weapon placement (`code/cgame/cg_weapons.c`)
// ============================================================================

/// Visual, audio, and HUD metadata for one Quake III Arena weapon (`CG_RegisterWeapon`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponVisualInfo {
    /// Weapon identifier (`WP_GAUNTLET..=WP_BFG`).
    pub weapon_id: i32,
    /// Human-readable weapon name shown on the HUD (`gitem_t.pickup_name`).
    pub hud_name: &'static str,
    /// HUD icon shader path (`gitem_t.icon`).
    pub icon_path: &'static str,
    /// Primary world/view MD3 model path (`gitem_t.world_model[0]`).
    pub weapon_model: &'static str,
    /// Optional spinning barrel MD3 model path (`<base>_barrel.md3`).
    pub barrel_model: Option<&'static str>,
    /// Muzzle flash MD3 model path (`<base>_flash.md3`).
    pub flash_model: &'static str,
    /// First-person positioning hand MD3 model path (`<base>_hand.md3`).
    pub hand_model: &'static str,
    /// RGB dynamic light color emitted by the muzzle flash (`flashDlightColor`).
    pub flash_dlight_color: [f32; 3],
    /// Optional projectile MD3 model path (`missileModel`).
    pub missile_model: Option<&'static str>,
    /// Optional looping flight sound for projectiles (`missileSound`).
    pub missile_sound: Option<&'static str>,
    /// Optional idle/hum sound while the weapon is selected (`readySound`).
    pub ready_sound: Option<&'static str>,
    /// Optional continuous firing loop sound (`firingSound`, e.g. Gauntlet/Lightning).
    pub looping_firing_sound: Option<&'static str>,
    /// One-shot firing sound paths (`flashSound[0..4]`).
    pub firing_sounds: &'static [&'static str],
}

const GAUNTLET_FLASH_SOUNDS: &[&str] = &["sound/weapons/melee/fstatck.wav"];
const MACHINEGUN_FLASH_SOUNDS: &[&str] = &[
    "sound/weapons/machinegun/machgf1b.wav",
    "sound/weapons/machinegun/machgf2b.wav",
    "sound/weapons/machinegun/machgf3b.wav",
    "sound/weapons/machinegun/machgf4b.wav",
];
const SHOTGUN_FLASH_SOUNDS: &[&str] = &["sound/weapons/shotgun/sshotf1b.wav"];
const GRENADE_FLASH_SOUNDS: &[&str] = &["sound/weapons/grenade/grenlf1a.wav"];
const ROCKET_FLASH_SOUNDS: &[&str] = &["sound/weapons/rocket/rocklf1a.wav"];
const LIGHTNING_FLASH_SOUNDS: &[&str] = &["sound/weapons/lightning/lg_fire.wav"];
const RAILGUN_FLASH_SOUNDS: &[&str] = &["sound/weapons/railgun/railgf1a.wav"];
const PLASMA_FLASH_SOUNDS: &[&str] = &["sound/weapons/plasma/hyprbf1a.wav"];
const BFG_FLASH_SOUNDS: &[&str] = &["sound/weapons/bfg/bfg_fire.wav"];

/// Static visual table for all 9 base Quake III Arena weapons (`WP_GAUNTLET..=WP_BFG`).
pub const WEAPON_VISUAL_TABLE: [WeaponVisualInfo; NUM_BASE_WEAPONS] = [
    WeaponVisualInfo {
        weapon_id: WP_GAUNTLET,
        hud_name: "Gauntlet",
        icon_path: "icons/iconw_gauntlet",
        weapon_model: "models/weapons2/gauntlet/gauntlet.md3",
        barrel_model: Some("models/weapons2/gauntlet/gauntlet_barrel.md3"),
        flash_model: "models/weapons2/gauntlet/gauntlet_flash.md3",
        hand_model: "models/weapons2/gauntlet/gauntlet_hand.md3",
        flash_dlight_color: [0.6, 0.6, 1.0],
        missile_model: None,
        missile_sound: None,
        ready_sound: None,
        looping_firing_sound: Some("sound/weapons/melee/fstrun.wav"),
        firing_sounds: GAUNTLET_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_MACHINEGUN,
        hud_name: "Machinegun",
        icon_path: "icons/iconw_machinegun",
        weapon_model: "models/weapons2/machinegun/machinegun.md3",
        barrel_model: Some("models/weapons2/machinegun/machinegun_barrel.md3"),
        flash_model: "models/weapons2/machinegun/machinegun_flash.md3",
        hand_model: "models/weapons2/machinegun/machinegun_hand.md3",
        flash_dlight_color: [1.0, 1.0, 0.0],
        missile_model: None,
        missile_sound: None,
        ready_sound: None,
        looping_firing_sound: None,
        firing_sounds: MACHINEGUN_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_SHOTGUN,
        hud_name: "Shotgun",
        icon_path: "icons/iconw_shotgun",
        weapon_model: "models/weapons2/shotgun/shotgun.md3",
        barrel_model: None,
        flash_model: "models/weapons2/shotgun/shotgun_flash.md3",
        hand_model: "models/weapons2/shotgun/shotgun_hand.md3",
        flash_dlight_color: [1.0, 1.0, 0.0],
        missile_model: None,
        missile_sound: None,
        ready_sound: None,
        looping_firing_sound: None,
        firing_sounds: SHOTGUN_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_GRENADE_LAUNCHER,
        hud_name: "Grenade Launcher",
        icon_path: "icons/iconw_grenade",
        weapon_model: "models/weapons2/grenadel/grenadel.md3",
        barrel_model: None,
        flash_model: "models/weapons2/grenadel/grenadel_flash.md3",
        hand_model: "models/weapons2/grenadel/grenadel_hand.md3",
        flash_dlight_color: [1.0, 0.70, 0.0],
        missile_model: Some("models/ammo/grenade1.md3"),
        missile_sound: None,
        ready_sound: None,
        looping_firing_sound: None,
        firing_sounds: GRENADE_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_ROCKET_LAUNCHER,
        hud_name: "Rocket Launcher",
        icon_path: "icons/iconw_rocket",
        weapon_model: "models/weapons2/rocketl/rocketl.md3",
        barrel_model: None,
        flash_model: "models/weapons2/rocketl/rocketl_flash.md3",
        hand_model: "models/weapons2/rocketl/rocketl_hand.md3",
        flash_dlight_color: [1.0, 0.75, 0.0],
        missile_model: Some("models/ammo/rocket/rocket.md3"),
        missile_sound: Some("sound/weapons/rocket/rockfly.wav"),
        ready_sound: None,
        looping_firing_sound: None,
        firing_sounds: ROCKET_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_LIGHTNING,
        hud_name: "Lightning Gun",
        icon_path: "icons/iconw_lightning",
        weapon_model: "models/weapons2/lightning/lightning.md3",
        barrel_model: None,
        flash_model: "models/weapons2/lightning/lightning_flash.md3",
        hand_model: "models/weapons2/lightning/lightning_hand.md3",
        flash_dlight_color: [0.6, 0.6, 1.0],
        missile_model: None,
        missile_sound: None,
        ready_sound: Some("sound/weapons/melee/fsthum.wav"),
        looping_firing_sound: Some("sound/weapons/lightning/lg_hum.wav"),
        firing_sounds: LIGHTNING_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_RAILGUN,
        hud_name: "Railgun",
        icon_path: "icons/iconw_railgun",
        weapon_model: "models/weapons2/railgun/railgun.md3",
        barrel_model: None,
        flash_model: "models/weapons2/railgun/railgun_flash.md3",
        hand_model: "models/weapons2/railgun/railgun_hand.md3",
        flash_dlight_color: [1.0, 0.5, 0.0],
        missile_model: None,
        missile_sound: None,
        ready_sound: Some("sound/weapons/railgun/rg_hum.wav"),
        looping_firing_sound: None,
        firing_sounds: RAILGUN_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_PLASMAGUN,
        hud_name: "Plasma Gun",
        icon_path: "icons/iconw_plasma",
        weapon_model: "models/weapons2/plasma/plasma.md3",
        barrel_model: None,
        flash_model: "models/weapons2/plasma/plasma_flash.md3",
        hand_model: "models/weapons2/plasma/plasma_hand.md3",
        flash_dlight_color: [0.6, 0.6, 1.0],
        missile_model: None,
        missile_sound: Some("sound/weapons/plasma/lasfly.wav"),
        ready_sound: None,
        looping_firing_sound: None,
        firing_sounds: PLASMA_FLASH_SOUNDS,
    },
    WeaponVisualInfo {
        weapon_id: WP_BFG,
        hud_name: "BFG10K",
        icon_path: "icons/iconw_bfg",
        weapon_model: "models/weapons2/bfg/bfg.md3",
        barrel_model: Some("models/weapons2/bfg/bfg_barrel.md3"),
        flash_model: "models/weapons2/bfg/bfg_flash.md3",
        hand_model: "models/weapons2/bfg/bfg_hand.md3",
        flash_dlight_color: [1.0, 0.7, 1.0],
        missile_model: Some("models/weaphits/bfg.md3"),
        missile_sound: Some("sound/weapons/rocket/rockfly.wav"),
        ready_sound: Some("sound/weapons/bfg/bfg_hum.wav"),
        looping_firing_sound: None,
        firing_sounds: BFG_FLASH_SOUNDS,
    },
];

/// Look up visual and audio registration metadata for a base Quake III weapon ID
/// (`WP_GAUNTLET = 1` through `WP_BFG = 9`).
///
/// Returns `None` for `WP_NONE` (`0`) or out-of-range weapon IDs.
pub fn weapon_visual_info(weapon_id: i32) -> Option<WeaponVisualInfo> {
    let idx = usize::try_from(weapon_id.checked_sub(WP_GAUNTLET)?).ok()?;
    WEAPON_VISUAL_TABLE.get(idx).copied()
}

/// Map a player's torso MD3 frame to the corresponding first-person hand animation
/// frame (`CG_MapTorsoToWeaponFrame` in `code/cgame/cg_weapons.c`).
pub fn map_torso_to_weapon_frame(config: &PlayerAnimationConfig, torso_frame: i32) -> i32 {
    let drop_first = config.animation(PlayerAnim::TorsoDrop).first_frame;
    if torso_frame >= drop_first && torso_frame < drop_first + 9 {
        return torso_frame - drop_first + 6;
    }

    let primary_attack_start = config.animation(PlayerAnim::TorsoAttack).first_frame;
    if torso_frame >= primary_attack_start && torso_frame < primary_attack_start + 6 {
        return 1 + torso_frame - primary_attack_start;
    }

    let gauntlet_attack_start = config.animation(PlayerAnim::TorsoAttack2).first_frame;
    if torso_frame >= gauntlet_attack_start && torso_frame < gauntlet_attack_start + 6 {
        return 1 + torso_frame - gauntlet_attack_start;
    }

    0
}

/// Computed first-person view-weapon origin and bobbed/drifted Euler angles
/// (`CG_CalculateWeaponPosition`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewWeaponTransform {
    /// World-space view-weapon origin after vertical landing deflection.
    pub origin: Vec3,
    /// View-weapon Euler angles `[pitch, yaw, roll]` after walk bob and idle drift.
    pub angles: Vec3,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C CG_CalculateWeaponPosition double-to-float sin and landing ratio math"
)]
fn landing_weapon_drop(land_time: i32, land_change: f32, now_ms: i32) -> f32 {
    let delta = now_ms - land_time;
    if delta < 0 {
        return 0.0;
    }
    if delta < LAND_DEFLECT_TIME_MS {
        (f64::from(land_change) * 0.25 * f64::from(delta) / f64::from(LAND_DEFLECT_TIME_MS)) as f32
    } else if delta < LAND_DEFLECT_TIME_MS + LAND_RETURN_TIME_MS {
        let remaining = LAND_DEFLECT_TIME_MS + LAND_RETURN_TIME_MS - delta;
        (f64::from(land_change) * 0.25 * f64::from(remaining) / f64::from(LAND_RETURN_TIME_MS))
            as f32
    } else {
        0.0
    }
}

/// Compute the view-weapon world origin matching `CG_CalculateWeaponPosition`.
///
/// In Quake III Arena's `CG_CalculateWeaponPosition`, walking bob (`bob_cycle`,
/// `bob_frac_sin`, `xyspeed`) and idle drift perturb the view-weapon angles (see
/// [`calculate_weapon_position`]), while the weapon origin starts at `refdef_origin`
/// and drops vertically along world Z during landing recovery (`LAND_DEFLECT_TIME` =
/// 150 ms, `LAND_RETURN_TIME` = 300 ms).
#[expect(
    clippy::too_many_arguments,
    reason = "matches the explicit CG_CalculateWeaponPosition parameter contract"
)]
pub fn calculate_weapon_bob_origin(
    refdef_origin: [f32; 3],
    refdef_axis: [[f32; 3]; 3],
    bob_cycle: i32,
    bob_frac_sin: f32,
    xyspeed: f32,
    land_time: i32,
    land_change: f32,
    now_ms: i32,
) -> [f32; 3] {
    let _ = (refdef_axis, bob_cycle, bob_frac_sin, xyspeed);
    let mut origin = refdef_origin;
    origin[2] += landing_weapon_drop(land_time, land_change, now_ms);
    origin
}

/// Compute both the view-weapon origin and bobbed/drifted Euler angles matching
/// `CG_CalculateWeaponPosition` in `code/cgame/cg_weapons.c`.
#[expect(
    clippy::too_many_arguments,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches CG_CalculateWeaponPosition inputs and C double sin(time * 0.001) math"
)]
pub fn calculate_weapon_position(
    refdef_origin: [f32; 3],
    refdef_view_angles: [f32; 3],
    bob_cycle: i32,
    bob_frac_sin: f32,
    xyspeed: f32,
    land_time: i32,
    land_change: f32,
    now_ms: i32,
) -> ViewWeaponTransform {
    let mut origin = refdef_origin;
    let mut angles = refdef_view_angles;

    // On odd legs, invert roll and yaw bobbing.
    let bob_scale = if (bob_cycle & 1) != 0 {
        -xyspeed
    } else {
        xyspeed
    };

    angles[ROLL] += bob_scale * bob_frac_sin * 0.005;
    angles[YAW] += bob_scale * bob_frac_sin * 0.01;
    angles[PITCH] += xyspeed * bob_frac_sin * 0.005;

    // Drop the weapon when landing.
    origin[2] += landing_weapon_drop(land_time, land_change, now_ms);

    // Idle drift.
    let drift_scale = f64::from(xyspeed) + 40.0;
    let fracsin = (f64::from(now_ms) * 0.001).sin();
    let drift = (drift_scale * fracsin * 0.01) as f32;
    angles[ROLL] += drift;
    angles[YAW] += drift;
    angles[PITCH] += drift;

    ViewWeaponTransform { origin, angles }
}

/// Apply `cg_gun_x`/`y`/`z` and high-FOV vertical drop to a view-weapon origin
/// (`CG_AddViewWeapon` in `code/cgame/cg_weapons.c`).
pub fn apply_view_weapon_offset(
    origin: [f32; 3],
    refdef_axis: [[f32; 3]; 3],
    gun_offset: [f32; 3],
    fov_deg: f32,
) -> [f32; 3] {
    let fov_offset = if fov_deg > 90.0 {
        -0.2 * (fov_deg - 90.0)
    } else {
        0.0
    };
    let origin = vector_ma(&origin, gun_offset[0], &refdef_axis[0]);
    let origin = vector_ma(&origin, gun_offset[1], &refdef_axis[1]);
    vector_ma(&origin, gun_offset[2] + fov_offset, &refdef_axis[2])
}

// ============================================================================
// Entity event dispatcher (`code/cgame/cg_event.c`)
// ============================================================================

/// Core Quake III Arena entity event categories (`entity_event_t` in `bg_public.h`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EntityEventKind {
    /// `EV_FOOTSTEP` (1).
    Footstep,
    /// `EV_FOOTSTEP_METAL` (2).
    FootstepMetal,
    /// `EV_FOOTSPLASH` (3).
    Footsplash,
    /// `EV_FOOTWADE` (4).
    Footwade,
    /// `EV_SWIM` (5).
    Swim,
    /// `EV_FALL_SHORT` (10).
    FallShort,
    /// `EV_FALL_MEDIUM` (11).
    FallMedium,
    /// `EV_FALL_FAR` (12).
    FallFar,
    /// `EV_JUMP_PAD` (13).
    JumpPad,
    /// `EV_JUMP` (14).
    Jump,
    /// `EV_WATER_TOUCH` (15).
    WaterTouch,
    /// `EV_WATER_LEAVE` (16).
    WaterLeave,
    /// `EV_WATER_UNDER` (17).
    WaterUnder,
    /// `EV_WATER_CLEAR` (18).
    WaterClear,
    /// `EV_ITEM_PICKUP` (19).
    ItemPickup,
    /// `EV_GLOBAL_ITEM_PICKUP` (20).
    GlobalItemPickup,
    /// `EV_NOAMMO` (21).
    NoAmmo,
    /// `EV_CHANGE_WEAPON` (22).
    ChangeWeapon,
    /// `EV_FIRE_WEAPON` (23).
    FireWeapon,
    /// `EV_BULLET_HIT_FLESH` (48).
    BulletHitFlesh,
    /// `EV_BULLET_HIT_WALL` (49).
    BulletHitWall,
    /// `EV_MISSILE_HIT` (50).
    MissileHit,
    /// `EV_MISSILE_MISS` (51).
    MissileMiss,
    /// `EV_MISSILE_MISS_METAL` (52).
    MissileMissMetal,
    /// `EV_RAILTRAIL` (53).
    RailTrail,
    /// `EV_SHOTGUN` (54).
    Shotgun,
    /// `EV_PAIN` (56).
    Pain,
    /// `EV_DEATH1` (57).
    Death1,
    /// `EV_DEATH2` (58).
    Death2,
    /// `EV_DEATH3` (59).
    Death3,
    /// `EV_GIB_PLAYER` (64).
    GibPlayer,
    /// `EV_PLAYER_TELEPORT_IN` (42).
    PlayerTeleportIn,
    /// `EV_PLAYER_TELEPORT_OUT` (43).
    PlayerTeleportOut,
    /// Any other or unmapped event code (after stripping [`EV_EVENT_BITS`]).
    Unknown(i32),
}

impl EntityEventKind {
    /// Decode a raw `entityState_t.event` integer, stripping [`EV_EVENT_BITS`].
    pub const fn from_raw(raw_event: i32) -> Self {
        match raw_event & !EV_EVENT_BITS {
            EV_FOOTSTEP => Self::Footstep,
            EV_FOOTSTEP_METAL => Self::FootstepMetal,
            EV_FOOTSPLASH => Self::Footsplash,
            EV_FOOTWADE => Self::Footwade,
            EV_SWIM => Self::Swim,
            EV_FALL_SHORT => Self::FallShort,
            EV_FALL_MEDIUM => Self::FallMedium,
            EV_FALL_FAR => Self::FallFar,
            EV_JUMP_PAD => Self::JumpPad,
            EV_JUMP => Self::Jump,
            EV_WATER_TOUCH => Self::WaterTouch,
            EV_WATER_LEAVE => Self::WaterLeave,
            EV_WATER_UNDER => Self::WaterUnder,
            EV_WATER_CLEAR => Self::WaterClear,
            EV_ITEM_PICKUP => Self::ItemPickup,
            EV_GLOBAL_ITEM_PICKUP => Self::GlobalItemPickup,
            EV_NOAMMO => Self::NoAmmo,
            EV_CHANGE_WEAPON => Self::ChangeWeapon,
            EV_FIRE_WEAPON => Self::FireWeapon,
            EV_PLAYER_TELEPORT_IN => Self::PlayerTeleportIn,
            EV_PLAYER_TELEPORT_OUT => Self::PlayerTeleportOut,
            EV_BULLET_HIT_FLESH => Self::BulletHitFlesh,
            EV_BULLET_HIT_WALL => Self::BulletHitWall,
            EV_MISSILE_HIT => Self::MissileHit,
            EV_MISSILE_MISS => Self::MissileMiss,
            EV_MISSILE_MISS_METAL => Self::MissileMissMetal,
            EV_RAILTRAIL => Self::RailTrail,
            EV_SHOTGUN => Self::Shotgun,
            EV_PAIN => Self::Pain,
            EV_DEATH1 => Self::Death1,
            EV_DEATH2 => Self::Death2,
            EV_DEATH3 => Self::Death3,
            EV_GIB_PLAYER => Self::GibPlayer,
            other => Self::Unknown(other),
        }
    }

    /// Convert back to the unmasked `EV_*` integer constant.
    pub const fn to_raw(self) -> i32 {
        match self {
            Self::Footstep => EV_FOOTSTEP,
            Self::FootstepMetal => EV_FOOTSTEP_METAL,
            Self::Footsplash => EV_FOOTSPLASH,
            Self::Footwade => EV_FOOTWADE,
            Self::Swim => EV_SWIM,
            Self::FallShort => EV_FALL_SHORT,
            Self::FallMedium => EV_FALL_MEDIUM,
            Self::FallFar => EV_FALL_FAR,
            Self::JumpPad => EV_JUMP_PAD,
            Self::Jump => EV_JUMP,
            Self::WaterTouch => EV_WATER_TOUCH,
            Self::WaterLeave => EV_WATER_LEAVE,
            Self::WaterUnder => EV_WATER_UNDER,
            Self::WaterClear => EV_WATER_CLEAR,
            Self::ItemPickup => EV_ITEM_PICKUP,
            Self::GlobalItemPickup => EV_GLOBAL_ITEM_PICKUP,
            Self::NoAmmo => EV_NOAMMO,
            Self::ChangeWeapon => EV_CHANGE_WEAPON,
            Self::FireWeapon => EV_FIRE_WEAPON,
            Self::PlayerTeleportIn => EV_PLAYER_TELEPORT_IN,
            Self::PlayerTeleportOut => EV_PLAYER_TELEPORT_OUT,
            Self::BulletHitFlesh => EV_BULLET_HIT_FLESH,
            Self::BulletHitWall => EV_BULLET_HIT_WALL,
            Self::MissileHit => EV_MISSILE_HIT,
            Self::MissileMiss => EV_MISSILE_MISS,
            Self::MissileMissMetal => EV_MISSILE_MISS_METAL,
            Self::RailTrail => EV_RAILTRAIL,
            Self::Shotgun => EV_SHOTGUN,
            Self::Pain => EV_PAIN,
            Self::Death1 => EV_DEATH1,
            Self::Death2 => EV_DEATH2,
            Self::Death3 => EV_DEATH3,
            Self::GibPlayer => EV_GIB_PLAYER,
            Self::Unknown(code) => code,
        }
    }
}

impl From<i32> for EntityEventKind {
    fn from(value: i32) -> Self {
        Self::from_raw(value)
    }
}

/// Client-side audio/visual effects produced by [`dispatch_entity_event`].
#[derive(Clone, Debug, PartialEq)]
pub enum CgameEffect {
    /// Start a spatialized or entity-attached sound effect.
    PlaySound {
        /// Sound asset path or player-custom sound token (`"*jump1.wav"`, etc.).
        path: &'static str,
        /// World-space origin of the sound.
        origin: [f32; 3],
        /// Owning entity number (or `-1` for world-positioned sounds such as jump pads).
        entity_num: i32,
    },
    /// Spawn a railgun core and spiral rings beam from `start` to `end`.
    SpawnRailTrail {
        /// Muzzle start position (`es->origin2`).
        start: [f32; 3],
        /// Impact endpoint (`es->pos.trBase`).
        end: [f32; 3],
    },
    /// Spawn a weapon explosion or impact flash oriented along surface `normal`.
    SpawnExplosion {
        /// Impact position.
        origin: [f32; 3],
        /// Decoded unit surface normal (`ByteToDir`).
        normal: [f32; 3],
        /// Weapon ID (`WP_*`) determining explosion style.
        weapon: i32,
    },
    /// Spawn a bullet hit impact on world geometry or player flesh.
    SpawnBulletImpact {
        /// Impact position.
        origin: [f32; 3],
        /// Decoded unit surface normal (`ByteToDir`).
        normal: [f32; 3],
        /// `true` for a flesh hit (`EV_BULLET_HIT_FLESH`), `false` for a wall hit.
        flesh: bool,
    },
    /// Spawn the teleporter arrival/departure visual effect (`CG_SpawnEffect`).
    SpawnTeleportEffect {
        /// World-space teleport origin.
        origin: [f32; 3],
    },
    /// Explode a gibbed player/bot into 10 bouncing MD3 body parts (`CG_GibPlayer`).
    SpawnGibs {
        /// World-space explosion origin.
        origin: [f32; 3],
    },
    /// Notify the HUD and auto-switch logic of an item pickup (`CG_ItemPickup`).
    TriggerPickup {
        /// 1-based index into `bg_itemlist`.
        item_index: i32,
    },
    /// Trigger the player pain twitch and damage feedback (`CG_PainEvent`).
    TriggerPain {
        /// Remaining player health carried in `event_parm`.
        health: i32,
    },
    /// Trigger a player death voice/animation variant (`1`, `2`, or `3`).
    TriggerDeath {
        /// Death variant index (`1` for `EV_DEATH1`, `2` for `EV_DEATH2`, `3` for `EV_DEATH3`).
        variant: u8,
    },
}

const fn item_pickup_sound(item_index: i32, scope: PickupScope) -> Option<&'static str> {
    match item_index {
        1 => Some("sound/misc/ar1_pkup.wav"),
        2 | 3 => Some("sound/misc/ar2_pkup.wav"),
        4 => Some("sound/items/s_health.wav"),
        5 => Some("sound/items/n_health.wav"),
        6 => Some("sound/items/l_health.wav"),
        7 => Some("sound/items/m_health.wav"),
        8..=17 => Some("sound/misc/w_pkup.wav"),
        18..=25 => Some("sound/misc/am_pkup.wav"),
        26 | 27 => Some("sound/items/holdable.wav"),
        // Powerups use `n_health.wav` on predicted `EV_ITEM_PICKUP` and their
        // dedicated announcement sound on `EV_GLOBAL_ITEM_PICKUP` (`cg_event.c:742-787`).
        28 => Some(match scope {
            PickupScope::Local => "sound/items/n_health.wav",
            PickupScope::Global => "sound/items/quaddamage.wav",
        }),
        29 => Some(match scope {
            PickupScope::Local => "sound/items/n_health.wav",
            PickupScope::Global => "sound/items/protect.wav",
        }),
        30 => Some(match scope {
            PickupScope::Local => "sound/items/n_health.wav",
            PickupScope::Global => "sound/items/haste.wav",
        }),
        31 => Some(match scope {
            PickupScope::Local => "sound/items/n_health.wav",
            PickupScope::Global => "sound/items/invisibility.wav",
        }),
        32 => Some(match scope {
            PickupScope::Local => "sound/items/n_health.wav",
            PickupScope::Global => "sound/items/regeneration.wav",
        }),
        33 => Some(match scope {
            PickupScope::Local => "sound/items/n_health.wav",
            PickupScope::Global => "sound/items/flight.wav",
        }),
        34 | 35 => match scope {
            PickupScope::Local => Some("sound/items/n_health.wav"),
            PickupScope::Global => None,
        },
        idx if idx > 35 => Some("sound/items/n_health.wav"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PickupScope {
    Local,
    Global,
}

const fn missile_impact_sound(weapon: i32, variant_seed: i32) -> Option<&'static str> {
    match weapon {
        WP_GRENADE_LAUNCHER | WP_ROCKET_LAUNCHER | WP_BFG => {
            Some("sound/weapons/rocket/rocklx1a.wav")
        }
        WP_RAILGUN | WP_PLASMAGUN => Some("sound/weapons/plasma/plasmx1a.wav"),
        WP_LIGHTNING => Some("sound/weapons/lightning/lg_hit.wav"),
        WP_MACHINEGUN => Some(match variant_seed.unsigned_abs() % 3 {
            0 => "sound/weapons/machinegun/ric1.wav",
            1 => "sound/weapons/machinegun/ric2.wav",
            _ => "sound/weapons/machinegun/ric3.wav",
        }),
        _ => None,
    }
}

fn seed_index(seed: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    usize::try_from(seed.unsigned_abs()).unwrap_or(0) % len
}

const fn pain_sound_for_health(health: i32) -> &'static str {
    if health < 25 {
        "*pain25_1.wav"
    } else if health < 50 {
        "*pain50_1.wav"
    } else if health < 75 {
        "*pain75_1.wav"
    } else {
        "*pain100_1.wav"
    }
}

/// Dispatch a Quake III Arena entity event into pure client-side audio/visual effects
/// (`CG_EntityEvent` in `code/cgame/cg_event.c`).
///
/// Strips [`EV_EVENT_BITS`] before matching `event` and decodes `dir_byte` into a
/// unit surface normal via Quake III's 162-entry `ByteToDir` table (`255` indicates
/// a `SURF_NOIMPACT` sky/nomark surface on `EV_RAILTRAIL`).
#[expect(
    clippy::too_many_lines,
    reason = "1:1 event dispatch table mirroring CG_EntityEvent switch statement"
)]
pub fn dispatch_entity_event(
    event: i32,
    event_parm: i32,
    origin: [f32; 3],
    old_origin: [f32; 3],
    dir_byte: u8,
    weapon: i32,
    entity_num: i32,
) -> Vec<CgameEffect> {
    let mut effects = Vec::new();
    let kind = EntityEventKind::from_raw(event);

    match kind {
        EntityEventKind::Footstep => {
            let variant = seed_index(event_parm, 4);
            effects.push(CgameEffect::PlaySound {
                path: FootstepKind::Normal.sound_path(variant),
                origin,
                entity_num,
            });
        }
        EntityEventKind::FootstepMetal => {
            let variant = seed_index(event_parm, 4);
            effects.push(CgameEffect::PlaySound {
                path: FootstepKind::Metal.sound_path(variant),
                origin,
                entity_num,
            });
        }
        EntityEventKind::Footsplash | EntityEventKind::Footwade | EntityEventKind::Swim => {
            let variant = seed_index(event_parm, 4);
            effects.push(CgameEffect::PlaySound {
                path: FootstepKind::Splash.sound_path(variant),
                origin,
                entity_num,
            });
        }
        EntityEventKind::FallShort => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/player/land1.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::FallMedium => {
            effects.push(CgameEffect::PlaySound {
                path: "*pain100_1.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::FallFar => {
            effects.push(CgameEffect::PlaySound {
                path: "*fall1.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::JumpPad => {
            // Boing sound at origin (`entity_num = -1`), jump voice on player.
            effects.push(CgameEffect::PlaySound {
                path: "sound/world/jumppad.wav",
                origin,
                entity_num: -1,
            });
            effects.push(CgameEffect::PlaySound {
                path: "*jump1.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::Jump => {
            effects.push(CgameEffect::PlaySound {
                path: "*jump1.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::WaterTouch => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/player/watr_in.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::WaterLeave => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/player/watr_out.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::WaterUnder => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/player/watr_un.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::WaterClear => {
            effects.push(CgameEffect::PlaySound {
                path: "*gasp.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::ItemPickup => {
            if event_parm >= 1 {
                if let Some(path) = item_pickup_sound(event_parm, PickupScope::Local) {
                    effects.push(CgameEffect::PlaySound {
                        path,
                        origin,
                        entity_num,
                    });
                }
                effects.push(CgameEffect::TriggerPickup {
                    item_index: event_parm,
                });
            }
        }
        EntityEventKind::GlobalItemPickup => {
            if event_parm >= 1 {
                if let Some(path) = item_pickup_sound(event_parm, PickupScope::Global) {
                    effects.push(CgameEffect::PlaySound {
                        path,
                        origin,
                        entity_num,
                    });
                }
                effects.push(CgameEffect::TriggerPickup {
                    item_index: event_parm,
                });
            }
        }
        EntityEventKind::NoAmmo => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/weapons/noammo.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::ChangeWeapon => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/weapons/change.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::FireWeapon => {
            if let Some(info) = weapon_visual_info(weapon)
                && !info.firing_sounds.is_empty()
            {
                let idx = seed_index(event_parm, info.firing_sounds.len());
                effects.push(CgameEffect::PlaySound {
                    path: info.firing_sounds[idx],
                    origin,
                    entity_num,
                });
            }
        }
        EntityEventKind::BulletHitFlesh => {
            let normal = byte_to_dir(i32::from(dir_byte));
            effects.push(CgameEffect::SpawnBulletImpact {
                origin,
                normal,
                flesh: true,
            });
        }
        EntityEventKind::BulletHitWall => {
            let normal = byte_to_dir(i32::from(dir_byte));
            effects.push(CgameEffect::SpawnBulletImpact {
                origin,
                normal,
                flesh: false,
            });
            if let Some(path) = missile_impact_sound(WP_MACHINEGUN, event_parm) {
                effects.push(CgameEffect::PlaySound {
                    path,
                    origin,
                    entity_num,
                });
            }
        }
        EntityEventKind::MissileHit
        | EntityEventKind::MissileMiss
        | EntityEventKind::MissileMissMetal => {
            let normal = byte_to_dir(i32::from(dir_byte));
            effects.push(CgameEffect::SpawnExplosion {
                origin,
                normal,
                weapon,
            });
            if let Some(path) = missile_impact_sound(weapon, event_parm) {
                effects.push(CgameEffect::PlaySound {
                    path,
                    origin,
                    entity_num,
                });
            }
        }
        EntityEventKind::RailTrail => {
            effects.push(CgameEffect::SpawnRailTrail {
                start: old_origin,
                end: origin,
            });
            // `255` marks a `SURF_NOIMPACT` sky/nomark surface (`cg_event.c:998`).
            if dir_byte != 255 {
                let normal = byte_to_dir(i32::from(dir_byte));
                effects.push(CgameEffect::SpawnExplosion {
                    origin,
                    normal,
                    weapon: WP_RAILGUN,
                });
                if let Some(path) = missile_impact_sound(WP_RAILGUN, event_parm) {
                    effects.push(CgameEffect::PlaySound {
                        path,
                        origin,
                        entity_num,
                    });
                }
            }
        }
        EntityEventKind::Shotgun => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/weapons/shotgun/sshotf1b.wav",
                origin,
                entity_num,
            });
        }
        EntityEventKind::Pain => {
            effects.push(CgameEffect::PlaySound {
                path: pain_sound_for_health(event_parm),
                origin,
                entity_num,
            });
            effects.push(CgameEffect::TriggerPain { health: event_parm });
        }
        EntityEventKind::Death1 => {
            effects.push(CgameEffect::PlaySound {
                path: "*death1.wav",
                origin,
                entity_num,
            });
            effects.push(CgameEffect::TriggerDeath { variant: 1 });
        }
        EntityEventKind::Death2 => {
            effects.push(CgameEffect::PlaySound {
                path: "*death2.wav",
                origin,
                entity_num,
            });
            effects.push(CgameEffect::TriggerDeath { variant: 2 });
        }
        EntityEventKind::Death3 => {
            effects.push(CgameEffect::PlaySound {
                path: "*death3.wav",
                origin,
                entity_num,
            });
            effects.push(CgameEffect::TriggerDeath { variant: 3 });
        }
        EntityEventKind::GibPlayer => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/player/gibsplt1.wav",
                origin,
                entity_num,
            });
            effects.push(CgameEffect::SpawnGibs { origin });
        }
        EntityEventKind::PlayerTeleportIn => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/world/telein.wav",
                origin,
                entity_num,
            });
            effects.push(CgameEffect::SpawnTeleportEffect { origin });
        }
        EntityEventKind::PlayerTeleportOut => {
            effects.push(CgameEffect::PlaySound {
                path: "sound/world/teleout.wav",
                origin,
                entity_num,
            });
            effects.push(CgameEffect::SpawnTeleportEffect { origin });
        }
        EntityEventKind::Unknown(_) => {}
    }

    effects
}
