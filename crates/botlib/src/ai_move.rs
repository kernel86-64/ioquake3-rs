//! Bot movement AI (`be_ai_move.c`, `be_ai_move.h`).
//!
//! Ported from `code/botlib/be_ai_move.c` and `code/botlib/be_ai_move.h`:
//!
//! * [`BotInitMove`], [`MoveGoal`], [`BotAvoidSpot`], [`BotMoveResult`],
//!   [`BotMoveState`], [`MoveStateHandle`], and [`BotMoveAi`] provide safe,
//!   context-owned equivalents of the C global `botmovestates[MAX_CLIENTS + 1]`
//!   pool and `Bot*` movement API with zero `unsafe` and no global mutable
//!   state.
//! * [`MoveActions`] and [`ElementaryAction`] capture the elementary actions
//!   (`EA_Move`, `EA_Jump`, `EA_DelayedJump`, `EA_Crouch`, `EA_Walk`,
//!   `EA_MoveForward`, `EA_MoveUp`, `EA_Attack`, `EA_View`, `EA_SelectWeapon`,
//!   `EA_Command`) emitted by movement execution.
//! * [`MoveEnvironment`] decouples optional BSP collision, mover origins, and
//!   dynamic entity queries from core AAS movement; [`NoMoveEnv`] handles
//!   pure-AAS execution while [`ClipMapMoveEnv`] integrates an
//!   [`ioq3_qcommon::cm_load::ClipMap`].
//! * Goal descriptors use [`MoveGoal`] so this module stays decoupled from
//!   `ai_goal`.
//!
//! Known C bugs deliberately corrected in this port:
//!
//! 1. `BotAvoidSpots` evaluated `VectorDistanceSquared(avoidspots[i].origin, reach->end)`
//!    without assigning the result to `squareddist`, leaving non-continuous
//!    reachabilities (jump/teleporter/jumppad) comparing against the wrong
//!    segment distance. [`bot_avoid_spots`] assigns the squared distance to
//!    `reach.end`.
//! 2. `BotFinishTravel_FuncBobbing` computed normalized `hordir` toward
//!    `reach->end` and then accidentally passed unnormalized `dir`
//!    (`bob_origin - bob_end`) to `EA_Move` and `result.movedir`. Here
//!    `hordir` is used.
//! 3. `BotTravel_BFGJump` compared `ms->viewangles` against zeroed
//!    `result.ideal_viewangles` before computing the aim angles (unlike
//!    `BotTravel_RocketJump`). Here `ideal_viewangles` is computed first.
//! 4. `BotTravel_JumpPad`, `BotFinishTravel_BarrierJump`,
//!    `BotFinishTravel_WalkOffLedge`, `BotFinishTravel_WaterJump`, and mover
//!    close-to-end branches normalize their output `move_dir` before emitting
//!    `EA_Move` so non-zero movement directions are always unit vectors.
//! 5. `BotMoveToGoal` preserves `MOVERESULT_ONTOPOF_ELEVATOR` and
//!    `MOVERESULT_ONTOPOF_FUNCBOB` flags across the travel handler dispatch,
//!    and the airborne unannounced jump-pad fallback loop breaks once a
//!    `TRAVEL_JUMPPAD` reachability is found.

use std::fmt;

use ioq3_qcommon::cm_load::{
    CONTENTS_LAVA, CONTENTS_PLAYERCLIP, CONTENTS_SLIME, CONTENTS_SOLID, CONTENTS_WATER, ClipMap,
};
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::q_math::{
    VEC3_ORIGIN, angle_vectors, dot_product, q_crandom, vectoangles, vector_add, vector_length,
    vector_length_squared, vector_ma, vector_normalize, vector_normalize2, vector_scale,
    vector_subtract,
};

use crate::aas_data::AasReachability;
use crate::aas_move::{
    AasMoveSettings, GroundState, PredictMovementInput, SE_ENTERLAVA, SE_ENTERSLIME, SE_ENTERWATER,
    SE_HITGROUND, SE_HITGROUNDDAMAGE, aas_against_ladder, aas_horizontal_velocity_for_jump,
    aas_jump_reach_run_start, aas_on_ground, aas_point_contents, aas_predict_client_movement,
    aas_predict_client_movement_with_clipmap, aas_swimming, aas_swimming_with_clipmap,
    trace_client_bbox,
};
use crate::aas_route::AasRouting;
use crate::aas_world::{
    AasWorld, AreaId, PRESENCE_CROUCH, PRESENCE_NORMAL, TFL_DONOTENTER, TFL_JUMPPAD,
    TRAVEL_BARRIERJUMP, TRAVEL_BFGJUMP, TRAVEL_CROUCH, TRAVEL_ELEVATOR, TRAVEL_FUNCBOB,
    TRAVEL_GRAPPLEHOOK, TRAVEL_JUMP, TRAVEL_JUMPPAD, TRAVEL_LADDER, TRAVEL_ROCKETJUMP, TRAVEL_SWIM,
    TRAVEL_TELEPORT, TRAVEL_WALK, TRAVEL_WALKOFFLEDGE, TRAVEL_WATERJUMP, TRAVELTYPE_MASK,
};
use crate::libvar::LibVarSystem;

/// Maximum number of concurrent bot movement states (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;
/// Maximum number of brush models tracked for mover types (`MAX_MODELS`).
pub const MAX_MODELS: usize = 256;
/// Maximum reachabilities remembered in the avoid-reach list (`MAX_AVOIDREACH`).
pub const MAX_AVOIDREACH: usize = 1;
/// Maximum avoid spots per movement state (`MAX_AVOIDSPOTS`).
pub const MAX_AVOIDSPOTS: usize = 32;

/// Movement type: walk (`MOVE_WALK`).
pub const MOVE_WALK: i32 = 1;
/// Movement type: crouch (`MOVE_CROUCH`).
pub const MOVE_CROUCH: i32 = 2;
/// Movement type: jump (`MOVE_JUMP`).
pub const MOVE_JUMP: i32 = 4;
/// Movement type: grapple (`MOVE_GRAPPLE`).
pub const MOVE_GRAPPLE: i32 = 8;
/// Movement type: rocket jump (`MOVE_ROCKETJUMP`).
pub const MOVE_ROCKETJUMP: i32 = 16;
/// Movement type: BFG jump (`MOVE_BFGJUMP`).
pub const MOVE_BFGJUMP: i32 = 32;

/// Movement type alias: walk (`MOVE_WALK`).
pub const MOVETYPE_WALK: i32 = MOVE_WALK;
/// Movement type alias: crouch (`MOVE_CROUCH`).
pub const MOVETYPE_CROUCH: i32 = MOVE_CROUCH;
/// Movement type alias: jump (`MOVE_JUMP`).
pub const MOVETYPE_JUMP: i32 = MOVE_JUMP;
/// Movement type alias: grapple (`MOVE_GRAPPLE`).
pub const MOVETYPE_GRAPPLE: i32 = MOVE_GRAPPLE;
/// Movement type alias: rocket jump (`MOVE_ROCKETJUMP`).
pub const MOVETYPE_ROCKETJUMP: i32 = MOVE_ROCKETJUMP;
/// Movement type alias: BFG jump (`MOVE_BFGJUMP`).
pub const MOVETYPE_BFGJUMP: i32 = MOVE_BFGJUMP;

/// Move flag: bot is performing a barrier jump (`MFL_BARRIERJUMP`).
pub const MFL_BARRIERJUMP: i32 = 1;
/// Move flag: bot is standing on ground (`MFL_ONGROUND`).
pub const MFL_ONGROUND: i32 = 2;
/// Move flag: bot is swimming (`MFL_SWIMMING`).
pub const MFL_SWIMMING: i32 = 4;
/// Move flag: bot is against a ladder (`MFL_AGAINSTLADDER`).
pub const MFL_AGAINSTLADDER: i32 = 8;
/// Move flag: bot is performing a water jump (`MFL_WATERJUMP`).
pub const MFL_WATERJUMP: i32 = 16;
/// Move flag: bot is being teleported (`MFL_TELEPORTED`).
pub const MFL_TELEPORTED: i32 = 32;
/// Move flag: bot is being pulled by the grapple hook (`MFL_GRAPPLEPULL`).
pub const MFL_GRAPPLEPULL: i32 = 64;
/// Move flag: bot has an active grapple hook (`MFL_ACTIVEGRAPPLE`).
pub const MFL_ACTIVEGRAPPLE: i32 = 128;
/// Move flag: bot has reset the grapple hook (`MFL_GRAPPLERESET`).
pub const MFL_GRAPPLERESET: i32 = 256;
/// Move flag: bot should walk slowly (`MFL_WALK`).
pub const MFL_WALK: i32 = 512;

/// Move result flag: bot uses view angles for movement (`MOVERESULT_MOVEMENTVIEW`).
pub const MOVERESULT_MOVEMENTVIEW: i32 = 1;
/// Move result flag: bot uses view angles for swimming (`MOVERESULT_SWIMVIEW`).
pub const MOVERESULT_SWIMVIEW: i32 = 2;
/// Move result flag: bot is waiting for a mover or event (`MOVERESULT_WAITING`).
pub const MOVERESULT_WAITING: i32 = 4;
/// Move result flag: movement code set view angles directly (`MOVERESULT_MOVEMENTVIEWSET`).
pub const MOVERESULT_MOVEMENTVIEWSET: i32 = 8;
/// Move result flag: bot uses a weapon for movement (`MOVERESULT_MOVEMENTWEAPON`).
pub const MOVERESULT_MOVEMENTWEAPON: i32 = 16;
/// Move result flag: bot is standing on top of an obstacle (`MOVERESULT_ONTOPOFOBSTACLE`).
pub const MOVERESULT_ONTOPOFOBSTACLE: i32 = 32;
/// Move result flag: bot is standing on top of a `func_bobbing` (`MOVERESULT_ONTOPOF_FUNCBOB`).
pub const MOVERESULT_ONTOPOF_FUNCBOB: i32 = 64;
/// Move result flag: bot is standing on top of a `func_plat` (`MOVERESULT_ONTOPOF_ELEVATOR`).
pub const MOVERESULT_ONTOPOF_ELEVATOR: i32 = 128;
/// Move result flag: a candidate reachability was rejected by an avoid spot (`MOVERESULT_BLOCKEDBYAVOIDSPOT`).
pub const MOVERESULT_BLOCKEDBYAVOIDSPOT: i32 = 256;

/// Avoid spot type: clear all avoid spots (`AVOID_CLEAR`).
pub const AVOID_CLEAR: i32 = 0;
/// Avoid spot type: always avoid this spot (`AVOID_ALWAYS`).
pub const AVOID_ALWAYS: i32 = 1;
/// Avoid spot type: avoid without totally blocking (`AVOID_DONTBLOCK`).
pub const AVOID_DONTBLOCK: i32 = 2;

/// Result type: waiting because elevator is up (`RESULTTYPE_ELEVATORUP`).
pub const RESULTTYPE_ELEVATORUP: i32 = 1;
/// Result type: waiting for `func_bobbing` to arrive (`RESULTTYPE_WAITFORFUNCBOBBING`).
pub const RESULTTYPE_WAITFORFUNCBOBBING: i32 = 2;
/// Result type: grapple path is obstructed (`RESULTTYPE_BADGRAPPLEPATH`).
pub const RESULTTYPE_BADGRAPPLEPATH: i32 = 4;
/// Result type: bot is stuck in a solid area (`RESULTTYPE_INSOLIDAREA`).
pub const RESULTTYPE_INSOLIDAREA: i32 = 8;

/// Brush model type: unclassified (`0`).
pub const MODELTYPE_NONE: i32 = 0;
/// Brush model type: `func_plat` (`MODELTYPE_FUNC_PLAT`).
pub const MODELTYPE_FUNC_PLAT: i32 = 1;
/// Brush model type: `func_bobbing` (`MODELTYPE_FUNC_BOB`).
pub const MODELTYPE_FUNC_BOB: i32 = 2;
/// Brush model type: `func_door` (`MODELTYPE_FUNC_DOOR`).
pub const MODELTYPE_FUNC_DOOR: i32 = 3;
/// Brush model type: `func_static` (`MODELTYPE_FUNC_STATIC`).
pub const MODELTYPE_FUNC_STATIC: i32 = 4;

/// Maximum usermove speed enforced by `EA_Move` (`MAX_USERMOVE`).
pub const MAX_USERMOVE: f32 = 400.0;
/// Elementary action flag: attack (`ACTION_ATTACK`).
pub const ACTION_ATTACK: i32 = 0x0000_0001;
/// Elementary action flag: jump (`ACTION_JUMP`).
pub const ACTION_JUMP: i32 = 0x0000_0010;
/// Elementary action flag: swim/move up (`ACTION_MOVEUP`).
pub const ACTION_MOVEUP: i32 = 0x0000_0020;
/// Elementary action flag: crouch (`ACTION_CROUCH`).
pub const ACTION_CROUCH: i32 = 0x0000_0080;
/// Elementary action flag: move forward (`ACTION_MOVEFORWARD`).
pub const ACTION_MOVEFORWARD: i32 = 0x0000_0200;
/// Elementary action flag: delayed jump (`ACTION_DELAYEDJUMP`).
pub const ACTION_DELAYEDJUMP: i32 = 0x0000_8000;
/// Elementary action flag: walk slowly (`ACTION_WALK`).
pub const ACTION_WALK: i32 = 0x0008_0000;

/// Reserved world entity index (`ENTITYNUM_WORLD = MAX_GENTITIES - 2`).
pub const ENTITYNUM_WORLD: i32 = 1022;
/// Sentinel "no entity" index (`ENTITYNUM_NONE = MAX_GENTITIES - 1`).
pub const ENTITYNUM_NONE: i32 = 1023;
/// Solid body contents mask (`CONTENTS_BODY` in `surfaceflags.h`).
pub const CONTENTS_BODY: i32 = 0x0200_0000;

/// Seconds to avoid reusing a repeatedly selected reachability (`AVOIDREACH_TIME`).
pub const AVOIDREACH_TIME: f32 = 6.0;
/// Tries before a reachability is actively avoided (`AVOIDREACH_TRIES`).
pub const AVOIDREACH_TRIES: i32 = 4;
/// Jump prediction horizon in seconds (`PREDICTIONTIME_JUMP`).
pub const PREDICTIONTIME_JUMP: f32 = 3.0;
/// General move prediction horizon in seconds (`PREDICTIONTIME_MOVE`).
pub const PREDICTIONTIME_MOVE: f32 = 2.0;
/// Default rocket launcher weapon index (`WEAPONINDEX_ROCKET_LAUNCHER`).
pub const WEAPONINDEX_ROCKET_LAUNCHER: i32 = 5;
/// Default BFG10K weapon index (`WEAPONINDEX_BFG`).
pub const WEAPONINDEX_BFG: i32 = 9;
/// Default grapple hook weapon index (`weapindex_grapple`).
pub const WEAPONINDEX_GRAPPLE: i32 = 10;
/// Default missile entity type (`entitytypemissile`).
pub const ENTITYTYPE_MISSILE: i32 = 3;

const EXTERNAL_MOVE_FLAGS: i32 =
    MFL_ONGROUND | MFL_TELEPORTED | MFL_WATERJUMP | MFL_WALK | MFL_GRAPPLEPULL;
const LIQUID_CONTENTS_MASK: i32 = CONTENTS_LAVA | CONTENTS_SLIME | CONTENTS_WATER;
const CROUCH_FALLBACK_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const CROUCH_FALLBACK_MAXS: [f32; 3] = [15.0, 15.0, 8.0];
const UP: [f32; 3] = [0.0, 0.0, 1.0];
const PITCH: usize = 0;

/// Error returned by movement AI handle operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveError {
    /// Handle did not refer to an allocated [`BotMoveState`].
    InvalidMoveState {
        /// Numeric handle value.
        handle: i32,
    },
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidMoveState { handle } => write!(f, "invalid move state {handle}"),
        }
    }
}

impl std::error::Error for MoveError {}

/// Opaque 1-based handle identifying an allocated [`BotMoveState`] (`1..=MAX_CLIENTS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MoveStateHandle(i32);

impl MoveStateHandle {
    /// Construct a handle from a C-style 1-based integer, returning `None` if outside `1..=MAX_CLIENTS`.
    #[must_use]
    pub fn from_raw(handle: i32) -> Option<Self> {
        let index = usize::try_from(handle).ok()?;
        (1..=MAX_CLIENTS).contains(&index).then_some(Self(handle))
    }

    /// 1-based slot index matching C's `botmovestates[handle]`.
    #[must_use]
    pub fn index(self) -> usize {
        usize::try_from(self.0).unwrap_or(0)
    }

    /// Underlying C-style `i32` handle value (`1..=MAX_CLIENTS`).
    #[must_use]
    pub const fn as_raw(self) -> i32 {
        self.0
    }
}

/// Per-frame movement input snapshot passed to [`BotMoveAi::init_move_state`] (`bot_initmove_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotInitMove {
    /// World-space origin of the bot (`origin`).
    pub origin: [f32; 3],
    /// Current velocity of the bot (`velocity`).
    pub velocity: [f32; 3],
    /// Eye view offset relative to `origin` (`viewoffset`).
    pub view_offset: [f32; 3],
    /// Entity number of the bot (`entitynum`).
    pub entity_num: i32,
    /// Client number of the bot (`client`).
    pub client: i32,
    /// Think interval in seconds (`thinktime`).
    pub think_time: f32,
    /// Presence type (`PRESENCE_NORMAL` or `PRESENCE_CROUCH`, `presencetype`).
    pub presence_type: i32,
    /// Current view angles `[pitch, yaw, roll]` (`viewangles`).
    pub view_angles: [f32; 3],
    /// External `MFL_*` flags copied from playerstate (`or_moveflags`).
    pub or_move_flags: i32,
}

/// Minimal goal descriptor decoupled from `ai_goal` (subset of `bot_goal_t` used by movement).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveGoal {
    /// World-space origin of the goal (`origin`).
    pub origin: [f32; 3],
    /// AAS area number containing the goal (`areanum`).
    pub area_num: i32,
    /// Goal bounding box minimums (`mins`).
    pub mins: [f32; 3],
    /// Goal bounding box maximums (`maxs`).
    pub maxs: [f32; 3],
    /// Entity number associated with the goal (`entitynum`).
    pub entity_num: i32,
    /// Goal flags (`flags`).
    pub flags: i32,
}

/// Spatial hazard avoided during reachability selection (`bot_avoidspot_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotAvoidSpot {
    /// World-space center of the spot (`origin`).
    pub origin: [f32; 3],
    /// Radius around `origin` to avoid (`radius`).
    pub radius: f32,
    /// Avoidance policy (`AVOID_CLEAR`, `AVOID_ALWAYS`, or `AVOID_DONTBLOCK`, `type`).
    pub avoid_type: i32,
}

/// Single elementary action emitted during movement execution (`be_ea.c`).
#[derive(Clone, Debug, PartialEq)]
pub enum ElementaryAction {
    /// `EA_Move(client, dir, speed)` with speed clamped to `[-MAX_USERMOVE, MAX_USERMOVE]`.
    Move {
        /// Movement direction.
        dir: [f32; 3],
        /// Clamped movement speed.
        speed: f32,
    },
    /// `EA_Jump(client)`.
    Jump,
    /// `EA_DelayedJump(client)`.
    DelayedJump,
    /// `EA_Crouch(client)`.
    Crouch,
    /// `EA_Walk(client)`.
    Walk,
    /// `EA_MoveForward(client)`.
    MoveForward,
    /// `EA_MoveUp(client)`.
    MoveUp,
    /// `EA_Attack(client)`.
    Attack,
    /// `EA_View(client, viewangles)`.
    View {
        /// Ideal view angles `[pitch, yaw, roll]`.
        view_angles: [f32; 3],
    },
    /// `EA_SelectWeapon(client, weapon)`.
    SelectWeapon(i32),
    /// `EA_Command(client, command)`.
    Command(String),
}

/// Aggregated elementary actions emitted during a movement call (`bot_input_t` + event log).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MoveActions {
    /// Target client number.
    pub client: i32,
    /// Movement direction from the last `EA_Move`.
    pub move_dir: [f32; 3],
    /// Clamped speed from the last `EA_Move`.
    pub speed: f32,
    /// View angles set via `EA_View`, if any.
    pub view_angles: Option<[f32; 3]>,
    /// Bitmask of `ACTION_*` flags raised during this step.
    pub action_flags: i32,
    /// Weapon requested via `EA_SelectWeapon`, if any.
    pub weapon: Option<i32>,
    /// Client console commands emitted via `EA_Command`.
    pub commands: Vec<String>,
    /// Chronological list of emitted elementary actions.
    pub events: Vec<ElementaryAction>,
}

impl MoveActions {
    /// Create an empty action accumulator targeting `client`.
    #[must_use]
    pub const fn new(client: i32) -> Self {
        Self {
            client,
            move_dir: VEC3_ORIGIN,
            speed: 0.0,
            view_angles: None,
            action_flags: 0,
            weapon: None,
            commands: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Record `EA_Move(client, dir, speed)` with speed clamped to `[-MAX_USERMOVE, MAX_USERMOVE]`.
    pub fn ea_move(&mut self, dir: [f32; 3], speed: f32) {
        let clamped = speed.clamp(-MAX_USERMOVE, MAX_USERMOVE);
        self.move_dir = dir;
        self.speed = clamped;
        self.events.push(ElementaryAction::Move {
            dir,
            speed: clamped,
        });
    }

    /// Record `EA_Jump(client)`.
    pub fn ea_jump(&mut self) {
        self.action_flags |= ACTION_JUMP;
        self.events.push(ElementaryAction::Jump);
    }

    /// Record `EA_DelayedJump(client)`.
    pub fn ea_delayed_jump(&mut self) {
        self.action_flags |= ACTION_DELAYEDJUMP;
        self.events.push(ElementaryAction::DelayedJump);
    }

    /// Record `EA_Crouch(client)`.
    pub fn ea_crouch(&mut self) {
        self.action_flags |= ACTION_CROUCH;
        self.events.push(ElementaryAction::Crouch);
    }

    /// Record `EA_Walk(client)`.
    pub fn ea_walk(&mut self) {
        self.action_flags |= ACTION_WALK;
        self.events.push(ElementaryAction::Walk);
    }

    /// Record `EA_MoveForward(client)`.
    pub fn ea_move_forward(&mut self) {
        self.action_flags |= ACTION_MOVEFORWARD;
        self.events.push(ElementaryAction::MoveForward);
    }

    /// Record `EA_MoveUp(client)`.
    pub fn ea_move_up(&mut self) {
        self.action_flags |= ACTION_MOVEUP;
        self.events.push(ElementaryAction::MoveUp);
    }

    /// Record `EA_Attack(client)`.
    pub fn ea_attack(&mut self) {
        self.action_flags |= ACTION_ATTACK;
        self.events.push(ElementaryAction::Attack);
    }

    /// Record `EA_View(client, view_angles)`.
    pub fn ea_view(&mut self, view_angles: [f32; 3]) {
        self.view_angles = Some(view_angles);
        self.events.push(ElementaryAction::View { view_angles });
    }

    /// Record `EA_SelectWeapon(client, weapon)`.
    pub fn ea_select_weapon(&mut self, weapon: i32) {
        self.weapon = Some(weapon);
        self.events.push(ElementaryAction::SelectWeapon(weapon));
    }

    /// Record `EA_Command(client, command)`.
    pub fn ea_command(&mut self, command: &str) {
        self.commands.push(command.to_string());
        self.events
            .push(ElementaryAction::Command(command.to_string()));
    }

    /// Return `true` if `action_flag` is set in `self.action_flags`.
    #[must_use]
    pub const fn has_action(&self, action_flag: i32) -> bool {
        (self.action_flags & action_flag) != 0
    }

    fn prepend_from(&mut self, prefix: Self) {
        if prefix.events.is_empty() && prefix.commands.is_empty() && prefix.action_flags == 0 {
            return;
        }
        self.action_flags |= prefix.action_flags;
        let mut combined_commands = prefix.commands;
        combined_commands.append(&mut self.commands);
        self.commands = combined_commands;
        let mut combined_events = prefix.events;
        combined_events.append(&mut self.events);
        self.events = combined_events;
    }
}

/// Output of [`BotMoveAi::move_to_goal`] (`bot_moveresult_t` plus view direction and actions).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BotMoveResult {
    /// `true` if movement failed altogether (`failure`).
    pub failure: bool,
    /// Failure or waiting classification (`RESULTTYPE_*`, C `type`).
    pub move_type: i32,
    /// `true` if blocked by an entity or stuck in solid (`blocked`).
    pub blocked: bool,
    /// Entity number blocking the bot (`blockentity`).
    pub block_entity: i32,
    /// Last executed AAS travel type (`traveltype`).
    pub travel_type: i32,
    /// Result flags bitmask (`MOVERESULT_*`, `flags`).
    pub flags: i32,
    /// Weapon index used for movement (`weapon`).
    pub weapon: i32,
    /// Movement direction (`movedir`).
    pub move_dir: [f32; 3],
    /// Ideal view angles `[pitch, yaw, roll]` when movement view flags are set (`ideal_viewangles`).
    pub ideal_viewangles: [f32; 3],
    /// Normalized view direction corresponding to `ideal_viewangles` when set.
    pub view_dir: [f32; 3],
    /// Elementary actions emitted during this movement step.
    pub actions: MoveActions,
}

impl BotMoveResult {
    fn cleared(client: i32) -> Self {
        Self {
            actions: MoveActions::new(client),
            ..Self::default()
        }
    }

    fn set_view_from_dir(&mut self, dir: [f32; 3]) {
        self.ideal_viewangles = vectoangles(&dir);
        let (_, normalized) = vector_normalize2(&dir);
        self.view_dir = normalized;
    }
}

/// Per-bot persistent movement state (`bot_movestate_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotMoveState {
    /// Current bot origin (`origin`).
    pub origin: [f32; 3],
    /// Current bot velocity (`velocity`).
    pub velocity: [f32; 3],
    /// Eye view offset (`viewoffset`).
    pub view_offset: [f32; 3],
    /// Entity number of the bot (`entitynum`).
    pub entity_num: i32,
    /// Client number of the bot (`client`).
    pub client: i32,
    /// Bot think interval in seconds (`thinktime`).
    pub think_time: f32,
    /// Presence type (`presencetype`).
    pub presence_type: i32,
    /// Current view angles (`viewangles`).
    pub view_angles: [f32; 3],
    /// Area the bot is currently in (`areanum`).
    pub area_num: i32,
    /// Area the bot was in on the previous frame (`lastareanum`).
    pub last_area_num: i32,
    /// Goal area from the previous frame (`lastgoalareanum`).
    pub last_goal_area_num: i32,
    /// Last selected reachability index (`lastreachnum`).
    pub last_reach_num: i32,
    /// Origin from the previous cycle (`lastorigin`).
    pub last_origin: [f32; 3],
    /// Area number where the active reachability started (`reachareanum`).
    pub reach_area_num: i32,
    /// Active `MFL_*` movement flags (`moveflags`).
    pub move_flags: i32,
    /// Reachability number that triggered a jump (`jumpreach`).
    pub jump_reach: i32,
    /// Timestamp when the grapple was last visible (`grapplevisible_time`).
    pub grapple_visible_time: f32,
    /// Last horizontal distance to the grapple target (`lastgrappledist`).
    pub last_grapple_dist: f32,
    /// Expiration timestamp for the active reachability (`reachability_time`).
    pub reachability_time: f32,
    /// Reachabilities currently tracked for avoidance (`avoidreach`).
    pub avoid_reach: [i32; MAX_AVOIDREACH],
    /// Expiration times for `avoid_reach` entries (`avoidreachtimes`).
    pub avoid_reach_times: [f32; MAX_AVOIDREACH],
    /// Attempt counters for `avoid_reach` entries (`avoidreachtries`).
    pub avoid_reach_tries: [i32; MAX_AVOIDREACH],
    /// Spatial spots to avoid (`avoidspots`).
    pub avoid_spots: [BotAvoidSpot; MAX_AVOIDSPOTS],
    /// Number of active entries in `avoid_spots` (`numavoidspots`).
    pub num_avoid_spots: usize,
}

impl Default for BotMoveState {
    fn default() -> Self {
        Self {
            origin: VEC3_ORIGIN,
            velocity: VEC3_ORIGIN,
            view_offset: VEC3_ORIGIN,
            entity_num: 0,
            client: 0,
            think_time: 0.0,
            presence_type: 0,
            view_angles: VEC3_ORIGIN,
            area_num: 0,
            last_area_num: 0,
            last_goal_area_num: 0,
            last_reach_num: 0,
            last_origin: VEC3_ORIGIN,
            reach_area_num: 0,
            move_flags: 0,
            jump_reach: 0,
            grapple_visible_time: 0.0,
            last_grapple_dist: 0.0,
            reachability_time: 0.0,
            avoid_reach: [0; MAX_AVOIDREACH],
            avoid_reach_times: [0.0; MAX_AVOIDREACH],
            avoid_reach_tries: [0; MAX_AVOIDREACH],
            avoid_spots: [BotAvoidSpot::default(); MAX_AVOIDSPOTS],
            num_avoid_spots: 0,
        }
    }
}

impl BotMoveState {
    /// Slice of currently active avoid spots (`avoid_spots[..num_avoid_spots]`).
    #[must_use]
    pub fn active_avoid_spots(&self) -> &[BotAvoidSpot] {
        let count = self.num_avoid_spots.min(MAX_AVOIDSPOTS);
        &self.avoid_spots[..count]
    }
}

/// Configuration parameters matching the `libvar` entries in `BotSetupMoveAI`.
#[derive(Clone, Debug, PartialEq)]
pub struct BotMoveConfig {
    /// Maximum step-up height (`sv_step`, default `18.0`).
    pub sv_maxstep: f32,
    /// Maximum barrier jump height (`sv_maxbarrier`, default `32.0`).
    pub sv_maxbarrier: f32,
    /// Gravity acceleration (`sv_gravity`, default `800.0`).
    pub sv_gravity: f32,
    /// Rocket launcher weapon index (`weapindex_rocketlauncher`, default `5`).
    pub weapindex_rocketlauncher: i32,
    /// BFG10K weapon index (`weapindex_bfg10k`, default `9`).
    pub weapindex_bfg10k: i32,
    /// Grapple hook weapon index (`weapindex_grapple`, default `10`).
    pub weapindex_grapple: i32,
    /// Missile entity type (`entitytypemissile`, default `3`).
    pub entitytype_missile: i32,
    /// Whether the grapple hook is triggered via console commands (`offhandgrapple`).
    pub offhand_grapple: bool,
    /// Console command to activate off-hand grapple (`cmd_grappleon`).
    pub cmd_grappleon: String,
    /// Console command to release off-hand grapple (`cmd_grappleoff`).
    pub cmd_grappleoff: String,
}

impl Default for BotMoveConfig {
    fn default() -> Self {
        Self {
            sv_maxstep: 18.0,
            sv_maxbarrier: 32.0,
            sv_gravity: 800.0,
            weapindex_rocketlauncher: WEAPONINDEX_ROCKET_LAUNCHER,
            weapindex_bfg10k: WEAPONINDEX_BFG,
            weapindex_grapple: WEAPONINDEX_GRAPPLE,
            entitytype_missile: ENTITYTYPE_MISSILE,
            offhand_grapple: false,
            cmd_grappleon: "grappleon".to_string(),
            cmd_grappleoff: "grappleoff".to_string(),
        }
    }
}

impl BotMoveConfig {
    /// Initialize movement AI config from a [`LibVarSystem`] (`BotSetupMoveAI`).
    #[must_use]
    pub fn from_libvars(libvars: &mut LibVarSystem) -> Self {
        let sv_maxstep = libvars.lib_var_value(b"sv_step", b"18");
        let sv_maxbarrier = libvars.lib_var_value(b"sv_maxbarrier", b"32");
        let sv_gravity = libvars.lib_var_value(b"sv_gravity", b"800");
        let weapindex_rocketlauncher =
            f32_to_i32_trunc(libvars.lib_var_value(b"weapindex_rocketlauncher", b"5"));
        let weapindex_bfg10k = f32_to_i32_trunc(libvars.lib_var_value(b"weapindex_bfg10k", b"9"));
        let weapindex_grapple =
            f32_to_i32_trunc(libvars.lib_var_value(b"weapindex_grapple", b"10"));
        let entitytype_missile =
            f32_to_i32_trunc(libvars.lib_var_value(b"entitytypemissile", b"3"));
        let offhand_grapple = f32_to_i32_trunc(libvars.lib_var_value(b"offhandgrapple", b"0")) != 0;
        let cmd_grappleon =
            String::from_utf8_lossy(&libvars.lib_var_string(b"cmd_grappleon", b"grappleon"))
                .into_owned();
        let cmd_grappleoff =
            String::from_utf8_lossy(&libvars.lib_var_string(b"cmd_grappleoff", b"grappleoff"))
                .into_owned();
        Self {
            sv_maxstep,
            sv_maxbarrier,
            sv_gravity,
            weapindex_rocketlauncher,
            weapindex_bfg10k,
            weapindex_grapple,
            entitytype_missile,
            offhand_grapple,
            cmd_grappleon,
            cmd_grappleoff,
        }
    }
}

/// Subset of `bsp_trace_t` fields consumed by `be_ai_move.c`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BspTrace {
    /// `true` if the entire sweep lies in solid (`allsolid`).
    pub all_solid: bool,
    /// `true` if the trace started in solid (`startsolid`).
    pub start_solid: bool,
    /// Fraction completed (`1.0` = no collision, `fraction`).
    pub fraction: f32,
    /// Final sweep position (`endpos`).
    pub end_pos: [f32; 3],
    /// Entity hit by the sweep (`ENTITYNUM_WORLD`, `ENTITYNUM_NONE`, or dynamic entity).
    pub ent: i32,
}

impl Default for BspTrace {
    fn default() -> Self {
        Self {
            all_solid: false,
            start_solid: false,
            fraction: 1.0,
            end_pos: VEC3_ORIGIN,
            ent: ENTITYNUM_NONE,
        }
    }
}

/// Optional BSP / entity / mover query backend for [`BotMoveAi`].
///
/// Default implementations operate purely on [`AasWorld`] with no dynamic
/// entities or movers.
pub trait MoveEnvironment: fmt::Debug {
    /// Sweep an axis-aligned box `[mins, maxs]` from `start` to `end` (`AAS_Trace`).
    fn bsp_trace(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        pass_ent: i32,
        content_mask: i32,
    ) -> Option<BspTrace> {
        let _ = (start, end, mins, maxs, pass_ent, content_mask);
        None
    }

    /// Return the brush model index for `ent` (`AAS_EntityModelindex` / `AAS_EntityModelNum`).
    fn entity_model_index(&self, ent: i32) -> i32 {
        let _ = ent;
        0
    }

    /// Return `(mins, maxs)` for BSP inline brush model `model_num` (`AAS_BSPModelMinsMaxsOrigin`).
    fn bsp_model_bounds(&self, model_num: i32) -> Option<([f32; 3], [f32; 3])> {
        let _ = model_num;
        None
    }

    /// Return the world-space origin of the mover entity with `model_num`
    /// (`AAS_OriginOfMoverWithModelNum`).
    fn origin_of_mover(&self, model_num: i32) -> Option<[f32; 3]> {
        let _ = model_num;
        None
    }

    /// Return `true` if a flying grapple missile entity is currently active (`GrappleState`).
    fn has_active_grapple_missile(
        &self,
        entity_type_missile: i32,
        weapon_index_grapple: i32,
    ) -> bool {
        let _ = (entity_type_missile, weapon_index_grapple);
        false
    }

    /// Return BSP-style `CONTENTS_*` flags at `point` (`AAS_PointContents`).
    fn point_contents(&self, world: &AasWorld, point: [f32; 3]) -> i32 {
        aas_point_contents(world, point)
    }

    /// Optional [`ClipMap`] for BSP-backed movement prediction.
    fn clip_map(&self) -> Option<&ClipMap> {
        None
    }
}

/// Pure-AAS [`MoveEnvironment`] with no BSP clipmap or dynamic entities.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoMoveEnv;

impl MoveEnvironment for NoMoveEnv {}

/// [`MoveEnvironment`] backed by a static [`ClipMap`].
#[derive(Clone, Copy, Debug)]
pub struct ClipMapMoveEnv<'a> {
    clip_map: &'a ClipMap,
}

impl<'a> ClipMapMoveEnv<'a> {
    /// Wrap `clip_map` for BSP traces, submodel bounds, and point contents.
    #[must_use]
    pub const fn new(clip_map: &'a ClipMap) -> Self {
        Self { clip_map }
    }
}

impl MoveEnvironment for ClipMapMoveEnv<'_> {
    fn bsp_trace(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        pass_ent: i32,
        content_mask: i32,
    ) -> Option<BspTrace> {
        let _ = pass_ent;
        let tr = box_trace(
            self.clip_map,
            start,
            end,
            mins,
            maxs,
            0,
            content_mask,
            false,
        );
        let ent = if tr.fraction < 1.0 || tr.startsolid || tr.allsolid {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        Some(BspTrace {
            all_solid: tr.allsolid,
            start_solid: tr.startsolid,
            fraction: tr.fraction,
            end_pos: tr.endpos,
            ent,
        })
    }

    fn bsp_model_bounds(&self, model_num: i32) -> Option<([f32; 3], [f32; 3])> {
        let idx = usize::try_from(model_num).ok()?;
        let model = self.clip_map.models.get(idx)?;
        Some((model.mins, model.maxs))
    }

    fn point_contents(&self, _world: &AasWorld, point: [f32; 3]) -> i32 {
        self.clip_map.point_contents(point, 0)
    }

    fn clip_map(&self) -> Option<&ClipMap> {
        Some(self.clip_map)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BottomCheck {
    Skip,
    Check,
}

#[derive(Clone, Copy, Debug)]
struct MoveContext<'a> {
    world: &'a AasWorld,
    env: &'a dyn MoveEnvironment,
    config: &'a BotMoveConfig,
    aas_settings: &'a AasMoveSettings,
    time: f32,
}

#[derive(Clone, Copy, Debug)]
struct RouteFilter<'a> {
    last_goal_area_num: i32,
    last_area_num: i32,
    avoid_reach: &'a [i32; MAX_AVOIDREACH],
    avoid_reach_times: &'a [f32; MAX_AVOIDREACH],
    avoid_reach_tries: &'a [i32; MAX_AVOIDREACH],
    avoid_spots: &'a [BotAvoidSpot],
    time: f32,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "mirrors C (int)libvar->value truncation for integer config variables"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value as i32
}

/// Shortest signed angular difference in degrees between `ang1` and `ang2` (`AngleDiff`).
#[must_use]
pub fn angle_diff(ang1: f32, ang2: f32) -> f32 {
    let mut diff = ang1 - ang2;
    if ang1 > ang2 {
        if diff > 180.0 {
            diff -= 360.0;
        }
    } else if diff < -180.0 {
        diff += 360.0;
    }
    diff
}

/// Squared Euclidean distance between `p1` and `p2` (`VectorDistanceSquared`).
#[must_use]
pub fn vector_distance_squared(p1: [f32; 3], p2: [f32; 3]) -> f32 {
    let dir = vector_subtract(&p2, &p1);
    vector_length_squared(&dir)
}

/// Squared distance from point `p` to line segment `[lp1, lp2]` (`DistanceFromLineSquared`).
#[must_use]
pub fn distance_from_line_squared(p: [f32; 3], lp1: [f32; 3], lp2: [f32; 3]) -> f32 {
    let proj = AasWorld::project_point_onto_vector(p, lp1, lp2);
    for axis in 0..3 {
        if (proj[axis] > lp1[axis] && proj[axis] > lp2[axis])
            || (proj[axis] < lp1[axis] && proj[axis] < lp2[axis])
        {
            let endpoint = if (proj[axis] - lp1[axis]).abs() < (proj[axis] - lp2[axis]).abs() {
                lp1
            } else {
                lp2
            };
            let dir = vector_subtract(&p, &endpoint);
            return vector_length_squared(&dir);
        }
    }
    let dir = vector_subtract(&p, &proj);
    vector_length_squared(&dir)
}

/// 2D line intersection matching `Intersection` in `be_ai_move.c`.
///
/// Returns `None` when the lines are parallel (`d == 0`).
#[must_use]
pub fn intersection_2d(p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], p4: [f32; 2]) -> Option<[f32; 2]> {
    let dx1 = p2[0] - p1[0];
    let dy1 = p2[1] - p1[1];
    let dx2 = p4[0] - p3[0];
    let dy2 = p4[1] - p3[1];
    let d = dy1 * dx2 - dx1 * dy2;
    if d == 0.0 {
        return None;
    }
    let x1 = p1[1] * dx1 - p1[0] * dy1;
    let x2 = p3[1] * dx2 - p3[0] * dy2;
    Some([
        ((dx1 * x2 - dx2 * x1) / d).trunc(),
        ((dy1 * x2 - dy2 * x1) / d).trunc(),
    ])
}

/// Find the closest reachable AAS area around `origin` (`BotFuzzyPointReachabilityArea`).
#[must_use]
pub fn fuzzy_point_reachability_area(world: &AasWorld, origin: [f32; 3]) -> Option<AreaId> {
    let mut first_area = None;
    if let Some(area) = world.point_area_num(origin) {
        first_area = Some(area);
        if world.area_reachability_count(area) > 0 {
            return Some(area);
        }
    }

    let up_end = [origin[0], origin[1], origin[2] + 4.0];
    for (area, _) in world.trace_areas(origin, up_end, 10) {
        if world.area_reachability_count(area) > 0 {
            return Some(area);
        }
    }

    let mut best_dist = 999_999.0_f32;
    let mut best_area = None;
    for z in [1_i8, 0, -1] {
        for x in [1_i8, 0, -1] {
            for y in [1_i8, 0, -1] {
                let end = [
                    origin[0] + f32::from(x) * 8.0,
                    origin[1] + f32::from(y) * 8.0,
                    origin[2] + f32::from(z) * 12.0,
                ];
                for (area, entry_point) in world.trace_areas(origin, end, 10) {
                    if world.area_reachability_count(area) > 0 {
                        let delta = vector_subtract(&entry_point, &origin);
                        let dist = vector_length(&delta);
                        if dist < best_dist {
                            best_area = Some(area);
                            best_dist = dist;
                        }
                    }
                    if first_area.is_none() {
                        first_area = Some(area);
                    }
                }
            }
        }
        if best_area.is_some() {
            return best_area;
        }
    }
    first_area
}

/// Return the next elevator or `func_bobbing` reachability index matching `model_num`
/// (`AAS_NextModelReachability`).
#[must_use]
pub fn next_model_reachability(world: &AasWorld, start_num: i32, model_num: i32) -> i32 {
    let reaches = &world.data().reachability;
    let start_idx = if start_num <= 0 {
        1_usize
    } else {
        let Ok(prev) = usize::try_from(start_num) else {
            return 0;
        };
        let Some(next) = prev.checked_add(1) else {
            return 0;
        };
        if next >= reaches.len() {
            return 0;
        }
        next
    };

    for (idx, reach) in reaches.iter().enumerate().skip(start_idx) {
        let travel_type = reach.travel_type & TRAVELTYPE_MASK;
        let matches = (travel_type == TRAVEL_ELEVATOR && reach.face_num == model_num)
            || (travel_type == TRAVEL_FUNCBOB && (reach.face_num & 0x0000_FFFF) == model_num);
        if matches {
            return i32::try_from(idx).unwrap_or(0);
        }
    }
    0
}

/// Evaluate whether `reach` moves toward any hazard in `avoid_spots` (`BotAvoidSpots`).
///
/// Returns `AVOID_ALWAYS`, `AVOID_DONTBLOCK`, or `AVOID_CLEAR`.
#[must_use]
pub fn bot_avoid_spots(
    origin: [f32; 3],
    reach: &AasReachability,
    avoid_spots: &[BotAvoidSpot],
) -> i32 {
    let check_between = !matches!(
        reach.travel_type & TRAVELTYPE_MASK,
        TRAVEL_WALKOFFLEDGE
            | TRAVEL_JUMP
            | TRAVEL_TELEPORT
            | TRAVEL_ELEVATOR
            | TRAVEL_GRAPPLEHOOK
            | TRAVEL_ROCKETJUMP
            | TRAVEL_BFGJUMP
            | TRAVEL_JUMPPAD
            | TRAVEL_FUNCBOB
    );

    let mut avoid_type = AVOID_CLEAR;
    for spot in avoid_spots {
        let squared_radius = spot.radius * spot.radius;
        let dist_to_start_seg = distance_from_line_squared(spot.origin, origin, reach.start);
        if dist_to_start_seg < squared_radius
            && vector_distance_squared(spot.origin, origin) > dist_to_start_seg
        {
            avoid_type = spot.avoid_type;
        } else if check_between {
            let dist_between = distance_from_line_squared(spot.origin, reach.start, reach.end);
            if dist_between < squared_radius
                && vector_distance_squared(spot.origin, reach.start) > dist_between
            {
                avoid_type = spot.avoid_type;
            }
        } else {
            let dist_to_end = vector_distance_squared(spot.origin, reach.end);
            if dist_to_end < squared_radius
                && vector_distance_squared(spot.origin, reach.start) > dist_to_end
            {
                avoid_type = spot.avoid_type;
            }
        }
        if avoid_type == AVOID_ALWAYS {
            return avoid_type;
        }
    }
    avoid_type
}

/// Timeout in seconds granted to execute `reach` (`BotReachabilityTime`).
#[must_use]
pub const fn bot_reachability_time(reach: &AasReachability) -> f32 {
    match reach.travel_type & TRAVELTYPE_MASK {
        TRAVEL_WALK | TRAVEL_CROUCH | TRAVEL_BARRIERJUMP | TRAVEL_WALKOFFLEDGE | TRAVEL_JUMP
        | TRAVEL_SWIM | TRAVEL_WATERJUMP | TRAVEL_TELEPORT => 5.0,
        TRAVEL_LADDER | TRAVEL_ROCKETJUMP | TRAVEL_BFGJUMP => 6.0,
        TRAVEL_ELEVATOR | TRAVEL_JUMPPAD | TRAVEL_FUNCBOB => 10.0,
        _ => 8.0,
    }
}

/// Predict mid-air ballistic landing point and return steering `(dir, speed)` (`BotAirControl`).
///
/// Returns `Some((dir, speed))` if the falling trajectory crosses `goal[2]` within 50 ticks,
/// or `None` otherwise.
#[must_use]
pub fn bot_air_control(
    origin: [f32; 3],
    velocity: [f32; 3],
    goal: [f32; 3],
    gravity: f32,
) -> Option<([f32; 3], f32)> {
    let mut org = origin;
    let mut vel = vector_scale(&velocity, 0.1);
    for _ in 0..50 {
        vel[2] -= gravity * 0.01;
        if vel[2] < 0.0 && org[2] + vel[2] < goal[2] {
            let frac = (goal[2] - org[2]) / vel[2];
            vel = vector_scale(&vel, frac);
            org = vector_add(&org, &vel);
            let mut dir = vector_subtract(&goal, &org);
            let dist = vector_normalize(&mut dir).min(32.0);
            let speed = 400.0 - (400.0 - 13.0 * dist);
            return Some((dir, speed));
        }
        org = vector_add(&org, &vel);
    }
    None
}

/// Stateful manager owning the [`MAX_CLIENTS`] movement state pool (`1..=64`),
/// configuration, brush model classifications, simulation time, and PRNG state.
#[derive(Clone, Debug)]
pub struct BotMoveAi {
    states: Vec<Option<BotMoveState>>,
    config: BotMoveConfig,
    aas_settings: AasMoveSettings,
    model_types: Vec<i32>,
    time: f32,
    rng_seed: i32,
}

impl Default for BotMoveAi {
    fn default() -> Self {
        Self::new()
    }
}

impl BotMoveAi {
    /// Create a movement AI manager with ioquake3 defaults and [`MAX_CLIENTS`] free handles.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(BotMoveConfig::default(), AasMoveSettings::ioq3_defaults())
    }

    /// Create a movement AI manager with explicit movement and AAS physics settings.
    #[must_use]
    pub fn with_config(config: BotMoveConfig, aas_settings: AasMoveSettings) -> Self {
        let mut states = Vec::with_capacity(MAX_CLIENTS + 1);
        states.resize_with(MAX_CLIENTS + 1, || None);
        Self {
            states,
            config,
            aas_settings,
            model_types: vec![MODELTYPE_NONE; MAX_MODELS],
            time: 0.0,
            rng_seed: 1,
        }
    }

    /// Initialize movement AI settings from a [`LibVarSystem`] (`BotSetupMoveAI`).
    #[must_use]
    pub fn from_libvars(libvars: &mut LibVarSystem) -> Self {
        let config = BotMoveConfig::from_libvars(libvars);
        let aas_settings = AasMoveSettings::from_libvars(libvars);
        Self::with_config(config, aas_settings)
    }

    /// Free all allocated [`BotMoveState`] slots (`BotShutdownMoveAI`).
    pub fn shutdown(&mut self) {
        for slot in self.states.iter_mut().skip(1) {
            *slot = None;
        }
    }

    /// Current movement configuration.
    #[must_use]
    pub const fn config(&self) -> &BotMoveConfig {
        &self.config
    }

    /// Mutable movement configuration.
    pub const fn config_mut(&mut self) -> &mut BotMoveConfig {
        &mut self.config
    }

    /// Current AAS physics settings.
    #[must_use]
    pub const fn aas_settings(&self) -> &AasMoveSettings {
        &self.aas_settings
    }

    /// Mutable AAS physics settings.
    pub const fn aas_settings_mut(&mut self) -> &mut AasMoveSettings {
        &mut self.aas_settings
    }

    /// Current AAS simulation timestamp in seconds (`AAS_Time`).
    #[must_use]
    pub const fn time(&self) -> f32 {
        self.time
    }

    /// Set the current AAS simulation timestamp in seconds.
    pub const fn set_time(&mut self, time: f32) {
        self.time = time;
    }

    /// Advance the simulation timestamp by `delta` seconds.
    pub fn advance_time(&mut self, delta: f32) {
        self.time += delta;
    }

    /// Set the deterministic PRNG seed used by water-jump jitter.
    pub const fn set_rng_seed(&mut self, seed: i32) {
        self.rng_seed = seed;
    }

    /// Classify inline brush models from a BSP entity lump string (`BotSetBrushModelTypes`).
    pub fn set_brush_model_types_from_entity_string(&mut self, entity_string: &str) {
        self.model_types.fill(MODELTYPE_NONE);
        for (classname, model) in parse_bsp_entity_models(entity_string) {
            let model_num = parse_brush_model_index(&model);
            let Ok(idx) = usize::try_from(model_num) else {
                continue;
            };
            let Some(slot) = self.model_types.get_mut(idx) else {
                continue;
            };
            if classname.eq_ignore_ascii_case("func_bobbing") {
                *slot = MODELTYPE_FUNC_BOB;
            } else if classname.eq_ignore_ascii_case("func_plat") {
                *slot = MODELTYPE_FUNC_PLAT;
            } else if classname.eq_ignore_ascii_case("func_door") {
                *slot = MODELTYPE_FUNC_DOOR;
            } else if classname.eq_ignore_ascii_case("func_static") {
                *slot = MODELTYPE_FUNC_STATIC;
            }
        }
    }

    /// Directly set the `MODELTYPE_*` classification for inline brush model `model_num`.
    pub fn set_model_type(&mut self, model_num: usize, model_type: i32) {
        if let Some(slot) = self.model_types.get_mut(model_num) {
            *slot = model_type;
        }
    }

    /// Query the `MODELTYPE_*` classification for inline brush model `model_num`.
    #[must_use]
    pub fn model_type(&self, model_num: i32) -> i32 {
        usize::try_from(model_num)
            .ok()
            .and_then(|idx| self.model_types.get(idx).copied())
            .unwrap_or(MODELTYPE_NONE)
    }

    /// Allocate a new [`BotMoveState`] handle in `1..=MAX_CLIENTS` (`BotAllocMoveState`).
    ///
    /// Returns `None` when all [`MAX_CLIENTS`] slots are currently allocated.
    pub fn alloc_move_state(&mut self) -> Option<MoveStateHandle> {
        for slot_idx in 1..=MAX_CLIENTS {
            if let Some(slot) = self.states.get_mut(slot_idx)
                && slot.is_none()
            {
                let raw = i32::try_from(slot_idx).ok()?;
                let handle = MoveStateHandle::from_raw(raw)?;
                *slot = Some(BotMoveState::default());
                return Some(handle);
            }
        }
        None
    }

    /// Free an allocated [`BotMoveState`] (`BotFreeMoveState`).
    ///
    /// # Errors
    ///
    /// Returns [`MoveError::InvalidMoveState`] if `handle` is not allocated.
    pub fn free_move_state(&mut self, handle: MoveStateHandle) -> Result<(), MoveError> {
        let Some(slot) = self.states.get_mut(handle.index()) else {
            return Err(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            });
        };
        if slot.take().is_none() {
            return Err(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            });
        }
        Ok(())
    }

    /// Number of currently allocated movement states.
    #[must_use]
    pub fn allocated_count(&self) -> usize {
        self.states
            .iter()
            .skip(1)
            .filter(|slot| slot.is_some())
            .count()
    }

    /// Borrow an allocated [`BotMoveState`] (`BotMoveStateFromHandle`).
    #[must_use]
    pub fn move_state(&self, handle: MoveStateHandle) -> Option<&BotMoveState> {
        self.states.get(handle.index()).and_then(Option::as_ref)
    }

    /// Mutably borrow an allocated [`BotMoveState`] (`BotMoveStateFromHandle`).
    pub fn move_state_mut(&mut self, handle: MoveStateHandle) -> Option<&mut BotMoveState> {
        self.states.get_mut(handle.index()).and_then(Option::as_mut)
    }

    /// Update per-frame input fields and external move flags (`BotInitMoveState`).
    ///
    /// # Errors
    ///
    /// Returns [`MoveError::InvalidMoveState`] if `handle` is not allocated.
    pub fn init_move_state(
        &mut self,
        handle: MoveStateHandle,
        init_move: &BotInitMove,
    ) -> Result<(), MoveError> {
        let ms = self
            .move_state_mut(handle)
            .ok_or(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            })?;
        ms.origin = init_move.origin;
        ms.velocity = init_move.velocity;
        ms.view_offset = init_move.view_offset;
        ms.entity_num = init_move.entity_num;
        ms.client = init_move.client;
        ms.think_time = init_move.think_time;
        ms.presence_type = init_move.presence_type;
        ms.view_angles = init_move.view_angles;
        ms.move_flags = (ms.move_flags & !EXTERNAL_MOVE_FLAGS)
            | (init_move.or_move_flags & EXTERNAL_MOVE_FLAGS);
        Ok(())
    }

    /// Zero out all fields of a movement state (`BotResetMoveState`).
    ///
    /// # Errors
    ///
    /// Returns [`MoveError::InvalidMoveState`] if `handle` is not allocated.
    pub fn reset_move_state(&mut self, handle: MoveStateHandle) -> Result<(), MoveError> {
        let ms = self
            .move_state_mut(handle)
            .ok_or(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            })?;
        *ms = BotMoveState::default();
        Ok(())
    }

    /// Clear all avoided reachabilities (`BotResetAvoidReach`).
    ///
    /// # Errors
    ///
    /// Returns [`MoveError::InvalidMoveState`] if `handle` is not allocated.
    pub fn reset_avoid_reach(&mut self, handle: MoveStateHandle) -> Result<(), MoveError> {
        let ms = self
            .move_state_mut(handle)
            .ok_or(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            })?;
        ms.avoid_reach = [0; MAX_AVOIDREACH];
        ms.avoid_reach_times = [0.0; MAX_AVOIDREACH];
        ms.avoid_reach_tries = [0; MAX_AVOIDREACH];
        Ok(())
    }

    /// Expire the most recently added avoid-reach entry and decrement its try count
    /// (`BotResetLastAvoidReach`).
    ///
    /// # Errors
    ///
    /// Returns [`MoveError::InvalidMoveState`] if `handle` is not allocated.
    pub fn reset_last_avoid_reach(&mut self, handle: MoveStateHandle) -> Result<(), MoveError> {
        let ms = self
            .move_state_mut(handle)
            .ok_or(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            })?;
        let mut latest_time = 0.0_f32;
        let mut latest_idx = 0_usize;
        for (idx, &t) in ms.avoid_reach_times.iter().enumerate() {
            if t > latest_time {
                latest_time = t;
                latest_idx = idx;
            }
        }
        if latest_time > 0.0 {
            ms.avoid_reach_times[latest_idx] = 0.0;
            if ms.avoid_reach_tries[latest_idx] > 0 {
                ms.avoid_reach_tries[latest_idx] -= 1;
            }
        }
        Ok(())
    }

    /// Add an avoid spot, or clear all avoid spots when `avoid_type == AVOID_CLEAR`
    /// (`BotAddAvoidSpot`).
    ///
    /// # Errors
    ///
    /// Returns [`MoveError::InvalidMoveState`] if `handle` is not allocated.
    pub fn add_avoid_spot(
        &mut self,
        handle: MoveStateHandle,
        origin: [f32; 3],
        radius: f32,
        avoid_type: i32,
    ) -> Result<(), MoveError> {
        let ms = self
            .move_state_mut(handle)
            .ok_or(MoveError::InvalidMoveState {
                handle: handle.as_raw(),
            })?;
        if avoid_type == AVOID_CLEAR {
            ms.num_avoid_spots = 0;
            return Ok(());
        }
        if ms.num_avoid_spots >= MAX_AVOIDSPOTS {
            return Ok(());
        }
        ms.avoid_spots[ms.num_avoid_spots] = BotAvoidSpot {
            origin,
            radius,
            avoid_type,
        };
        ms.num_avoid_spots += 1;
        Ok(())
    }

    /// Resolve the best AAS reachability area at `origin` (`BotReachabilityArea`).
    #[must_use]
    pub fn reachability_area(
        &self,
        world: &AasWorld,
        origin: [f32; 3],
        client: i32,
    ) -> Option<AreaId> {
        self.reachability_area_with_env(world, &NoMoveEnv, origin, client)
    }

    /// Resolve the best AAS reachability area at `origin` with BSP/mover queries
    /// (`BotReachabilityArea`).
    #[must_use]
    pub fn reachability_area_with_env(
        &self,
        world: &AasWorld,
        env: &dyn MoveEnvironment,
        origin: [f32; 3],
        client: i32,
    ) -> Option<AreaId> {
        let (mins, maxs) = AasWorld::presence_type_bounding_box(PRESENCE_CROUCH)
            .unwrap_or((CROUCH_FALLBACK_MINS, CROUCH_FALLBACK_MAXS));
        let end = vector_ma(&origin, -3.0, &UP);
        if let Some(tr) = env.bsp_trace(
            origin,
            end,
            mins,
            maxs,
            client,
            CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
        ) && !tr.start_solid
            && tr.fraction < 1.0
            && tr.ent != ENTITYNUM_NONE
        {
            if tr.ent == ENTITYNUM_WORLD {
                return fuzzy_point_reachability_area(world, origin);
            }
            let model_num = env.entity_model_index(tr.ent);
            let model_type = self.model_type(model_num);
            if model_type == MODELTYPE_FUNC_PLAT || model_type == MODELTYPE_FUNC_BOB {
                let reach_num = next_model_reachability(world, 0, model_num);
                if let Ok(idx) = usize::try_from(reach_num)
                    && let Some(reach) = world.reachability(idx)
                {
                    return world.area_id(reach.area_num);
                }
            }
            if swimming_with_env(world, env, origin) {
                return fuzzy_point_reachability_area(world, origin);
            }
            let area = fuzzy_point_reachability_area(world, origin);
            if let Some(id) = area
                && world.area_reachability_count(id) > 0
            {
                return Some(id);
            }
            let down_end = [origin[0], origin[1], origin[2] - 800.0];
            let trace = trace_client_bbox(world, origin, down_end, PRESENCE_CROUCH, -1);
            let ground_origin = if trace.startsolid {
                origin
            } else {
                trace.endpos
            };
            return fuzzy_point_reachability_area(world, ground_origin);
        }
        fuzzy_point_reachability_area(world, origin)
    }

    /// Compute a look-ahead view target along the planned path toward `goal`
    /// (`BotMovementViewTarget`).
    #[must_use]
    pub fn movement_view_target(
        &self,
        handle: MoveStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        goal: &MoveGoal,
        travel_flags: i32,
        lookahead: f32,
    ) -> Option<[f32; 3]> {
        let ms = self.move_state(handle)?;
        if ms.last_reach_num == 0 {
            return None;
        }
        let mut reach_num = ms.last_reach_num;
        let mut end = ms.origin;
        let mut last_area_num = ms.last_area_num;
        let mut dist = 0.0_f32;
        let mut target = VEC3_ORIGIN;
        let max_hops = world.num_areas().max(64);

        for _ in 0..max_hops {
            if reach_num == 0 || dist >= lookahead {
                break;
            }
            let reach_idx = usize::try_from(reach_num).ok()?;
            let &reach = world.reachability(reach_idx)?;
            if bot_add_to_target(end, reach.start, lookahead, &mut dist, &mut target) {
                return Some(target);
            }
            let travel_type = reach.travel_type & TRAVELTYPE_MASK;
            if matches!(
                travel_type,
                TRAVEL_TELEPORT | TRAVEL_ROCKETJUMP | TRAVEL_BFGJUMP
            ) {
                return Some(target);
            }
            if !matches!(
                travel_type,
                TRAVEL_JUMPPAD | TRAVEL_ELEVATOR | TRAVEL_FUNCBOB
            ) && bot_add_to_target(reach.start, reach.end, lookahead, &mut dist, &mut target)
            {
                return Some(target);
            }

            let filter = RouteFilter {
                last_goal_area_num: ms.last_goal_area_num,
                last_area_num,
                avoid_reach: &ms.avoid_reach,
                avoid_reach_times: &ms.avoid_reach_times,
                avoid_reach_tries: &ms.avoid_reach_tries,
                avoid_spots: &[],
                time: self.time,
            };
            reach_num = get_reachability_to_goal(
                world,
                routing,
                reach.end,
                reach.area_num,
                &filter,
                goal,
                travel_flags,
                None,
            );
            end = reach.end;
            last_area_num = reach.area_num;
            if last_area_num == goal.area_num {
                let _ =
                    bot_add_to_target(reach.end, goal.origin, lookahead, &mut dist, &mut target);
                return Some(target);
            }
        }
        None
    }

    /// Predict the first position along the route from `origin`/`area_num` to `goal`
    /// visible from `goal.origin` (`BotPredictVisiblePosition`).
    #[must_use]
    pub fn predict_visible_position(
        &self,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        origin: [f32; 3],
        area_num: i32,
        goal: &MoveGoal,
        travel_flags: i32,
    ) -> Option<[f32; 3]> {
        self.predict_visible_position_with_env(
            world,
            routing,
            &NoMoveEnv,
            origin,
            area_num,
            goal,
            travel_flags,
        )
    }

    /// Predict a visible route position using an explicit [`MoveEnvironment`]
    /// (`BotPredictVisiblePosition`).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors C BotPredictVisiblePosition plus explicit Rust world/routing/env borrows"
    )]
    #[must_use]
    pub fn predict_visible_position_with_env(
        &self,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        env: &dyn MoveEnvironment,
        origin: [f32; 3],
        mut area_num: i32,
        goal: &MoveGoal,
        travel_flags: i32,
    ) -> Option<[f32; 3]> {
        if area_num <= 0 || goal.area_num <= 0 {
            return None;
        }
        let avoid_reach = [0; MAX_AVOIDREACH];
        let avoid_reach_times = [0.0; MAX_AVOIDREACH];
        let avoid_reach_tries = [0; MAX_AVOIDREACH];
        let last_goal_area_num = goal.area_num;
        let mut last_area_num = area_num;
        let mut end = origin;

        for _ in 0..20 {
            if area_num == goal.area_num {
                break;
            }
            let filter = RouteFilter {
                last_goal_area_num,
                last_area_num,
                avoid_reach: &avoid_reach,
                avoid_reach_times: &avoid_reach_times,
                avoid_reach_tries: &avoid_reach_tries,
                avoid_spots: &[],
                time: self.time,
            };
            let reach_num = get_reachability_to_goal(
                world,
                routing,
                end,
                area_num,
                &filter,
                goal,
                travel_flags,
                None,
            );
            if reach_num == 0 {
                return None;
            }
            let reach_idx = usize::try_from(reach_num).ok()?;
            let &reach = world.reachability(reach_idx)?;
            if bot_visible(world, env, goal.entity_num, goal.origin, reach.start) {
                return Some(reach.start);
            }
            if bot_visible(world, env, goal.entity_num, goal.origin, reach.end) {
                return Some(reach.end);
            }
            if reach.area_num == goal.area_num {
                return Some(reach.end);
            }
            last_area_num = area_num;
            area_num = reach.area_num;
            end = reach.end;
        }
        None
    }

    /// Move the bot in `dir` at `speed` using movement mode `move_type` (`BotMoveInDirection`).
    ///
    /// Returns `Some(actions)` when movement succeeds, or `None` if the handle is invalid
    /// or predicted movement hits a hazard, gap, or wall.
    pub fn move_in_direction(
        &mut self,
        handle: MoveStateHandle,
        world: &AasWorld,
        dir: [f32; 3],
        speed: f32,
        move_type: i32,
    ) -> Option<MoveActions> {
        self.move_in_direction_with_env(handle, world, &NoMoveEnv, dir, speed, move_type)
    }

    /// Move the bot in `dir` with an explicit [`MoveEnvironment`] (`BotMoveInDirection`).
    pub fn move_in_direction_with_env(
        &mut self,
        handle: MoveStateHandle,
        world: &AasWorld,
        env: &dyn MoveEnvironment,
        dir: [f32; 3],
        speed: f32,
        move_type: i32,
    ) -> Option<MoveActions> {
        let ctx = MoveContext {
            world,
            env,
            config: &self.config,
            aas_settings: &self.aas_settings,
            time: self.time,
        };
        let ms = self
            .states
            .get_mut(handle.index())
            .and_then(Option::as_mut)?;
        let mut actions = MoveActions::new(ms.client);
        let ok = if swimming_with_env(world, env, ms.origin) {
            swim_in_direction(dir, speed, &mut actions)
        } else {
            walk_in_direction(&ctx, ms, dir, speed, move_type, &mut actions)
        };
        ok.then_some(actions)
    }

    /// Select a reachability toward `goal` and execute one movement step (`BotMoveToGoal`).
    pub fn move_to_goal(
        &mut self,
        handle: MoveStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        goal: Option<&MoveGoal>,
        travel_flags: i32,
    ) -> BotMoveResult {
        self.move_to_goal_with_env(handle, world, routing, &NoMoveEnv, goal, travel_flags)
    }

    /// Select a reachability toward `goal` and execute one movement step with an explicit
    /// [`MoveEnvironment`] (`BotMoveToGoal`).
    pub fn move_to_goal_with_env(
        &mut self,
        handle: MoveStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        env: &dyn MoveEnvironment,
        goal: Option<&MoveGoal>,
        travel_flags: i32,
    ) -> BotMoveResult {
        let Some(ms) = self.states.get_mut(handle.index()).and_then(Option::as_mut) else {
            return BotMoveResult::default();
        };
        let ctx = MoveContext {
            world,
            env,
            config: &self.config,
            aas_settings: &self.aas_settings,
            time: self.time,
        };
        let mut pre_actions = MoveActions::new(ms.client);
        reset_grapple(&ctx, ms, &mut pre_actions);

        let Some(goal) = goal else {
            let mut result = BotMoveResult::cleared(ms.client);
            result.failure = true;
            result.actions.prepend_from(pre_actions);
            return result;
        };

        ms.move_flags &= !(MFL_SWIMMING | MFL_AGAINSTLADDER);
        if aas_on_ground(
            world,
            ctx.aas_settings,
            ms.origin,
            ms.presence_type,
            ms.entity_num,
        ) {
            ms.move_flags |= MFL_ONGROUND;
        }

        let mut ontop_flags = 0_i32;
        if (ms.move_flags & MFL_ONGROUND) != 0
            && let Some(early) =
                handle_standing_on_entity(&ctx, &self.model_types, ms, &mut ontop_flags)
        {
            let mut early = early;
            early.actions.prepend_from(pre_actions);
            return early;
        }

        if swimming_with_env(world, env, ms.origin) {
            ms.move_flags |= MFL_SWIMMING;
        }
        if aas_against_ladder(world, ms.origin) {
            ms.move_flags |= MFL_AGAINSTLADDER;
        }

        let mut result = if (ms.move_flags & (MFL_ONGROUND | MFL_SWIMMING | MFL_AGAINSTLADDER)) != 0
        {
            move_on_ground_or_liquid(
                &ctx,
                routing,
                ms,
                goal,
                travel_flags,
                ontop_flags,
                &mut self.rng_seed,
            )
        } else {
            move_airborne(&ctx, routing, ms, goal, &mut self.rng_seed)
        };

        if result.blocked {
            ms.reachability_time -= 10.0 * ms.think_time;
        }
        ms.last_origin = ms.origin;
        result.actions.prepend_from(pre_actions);
        result
    }
}

fn swimming_with_env(world: &AasWorld, env: &dyn MoveEnvironment, origin: [f32; 3]) -> bool {
    if let Some(clip_map) = env.clip_map() {
        aas_swimming_with_clipmap(clip_map, origin)
    } else {
        aas_swimming(world, origin)
    }
}

fn bot_visible(
    world: &AasWorld,
    env: &dyn MoveEnvironment,
    ent: i32,
    eye: [f32; 3],
    target: [f32; 3],
) -> bool {
    if let Some(tr) = env.bsp_trace(
        eye,
        target,
        VEC3_ORIGIN,
        VEC3_ORIGIN,
        ent,
        CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
    ) {
        return tr.fraction >= 1.0 && !tr.start_solid;
    }
    let tr = trace_client_bbox(world, eye, target, PRESENCE_CROUCH, ent);
    !tr.startsolid && tr.fraction >= 1.0
}

fn bot_add_to_target(
    start: [f32; 3],
    end: [f32; 3],
    max_dist: f32,
    dist: &mut f32,
    target: &mut [f32; 3],
) -> bool {
    let mut dir = vector_subtract(&end, &start);
    let cur_dist = vector_normalize(&mut dir);
    if *dist + cur_dist < max_dist {
        *target = end;
        *dist += cur_dist;
        false
    } else {
        *target = vector_ma(&start, max_dist - *dist, &dir);
        *dist = max_dist;
        true
    }
}

fn bot_valid_travel(
    world: &AasWorld,
    routing: &AasRouting<'_>,
    reach: &AasReachability,
    travel_flags: i32,
) -> bool {
    if (AasWorld::travel_flag_for_type(reach.travel_type) & !travel_flags) != 0 {
        return false;
    }
    let Some(target_area) = world.area_id(reach.area_num) else {
        return false;
    };
    (routing.area_contents_travel_flags(target_area) & !travel_flags) == 0
}

fn add_to_avoid_reach(ms: &mut BotMoveState, reach_num: i32, avoid_time: f32, current_time: f32) {
    for idx in 0..MAX_AVOIDREACH {
        if ms.avoid_reach[idx] == reach_num {
            if ms.avoid_reach_times[idx] > current_time {
                ms.avoid_reach_tries[idx] += 1;
            } else {
                ms.avoid_reach_tries[idx] = 1;
            }
            ms.avoid_reach_times[idx] = current_time + avoid_time;
            return;
        }
    }
    for idx in 0..MAX_AVOIDREACH {
        if ms.avoid_reach_times[idx] < current_time {
            ms.avoid_reach[idx] = reach_num;
            ms.avoid_reach_times[idx] = current_time + avoid_time;
            ms.avoid_reach_tries[idx] = 1;
            return;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "core reachability selector mirroring BotGetReachabilityToGoal"
)]
fn get_reachability_to_goal(
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    origin: [f32; 3],
    area_num: i32,
    filter: &RouteFilter<'_>,
    goal: &MoveGoal,
    mut travel_flags: i32,
    mut result_flags: Option<&mut i32>,
) -> i32 {
    let Some(area_id) = world.area_id(area_num) else {
        return 0;
    };
    let Some(goal_area_id) = world.area_id(goal.area_num) else {
        return 0;
    };
    if world.area_do_not_enter(area_id) || world.area_do_not_enter(goal_area_id) {
        travel_flags |= TFL_DONOTENTER;
    }

    let mut best_time = 0_i32;
    let mut best_reach_num = 0_i32;
    let mut reach_num = routing.next_area_reachability(area_id, 0);

    while reach_num > 0 {
        let avoided = (0..MAX_AVOIDREACH).any(|idx| {
            filter.avoid_reach[idx] == reach_num
                && filter.avoid_reach_times[idx] >= filter.time
                && filter.avoid_reach_tries[idx] > AVOIDREACH_TRIES
        });
        if !avoided
            && let Ok(reach_idx) = usize::try_from(reach_num)
            && let Some(&reach) = world.reachability(reach_idx)
            && !(filter.last_goal_area_num == goal.area_num
                && reach.area_num == filter.last_area_num)
            && bot_valid_travel(world, routing, &reach, travel_flags)
            && let Some(next_area_id) = world.area_id(reach.area_num)
        {
            let mut travel_time = routing.area_travel_time_to_goal_area(
                next_area_id,
                reach.end,
                goal_area_id,
                travel_flags,
            );
            if travel_time > 0 {
                if bot_avoid_spots(origin, &reach, filter.avoid_spots) == AVOID_CLEAR {
                    travel_time = travel_time.saturating_add(i32::from(reach.travel_time));
                    if best_time == 0 || travel_time < best_time {
                        best_time = travel_time;
                        best_reach_num = reach_num;
                    }
                } else if let Some(flags) = result_flags.as_deref_mut() {
                    *flags |= MOVERESULT_BLOCKEDBYAVOIDSPOT;
                }
            }
        }
        reach_num = routing.next_area_reachability(area_id, reach_num);
    }

    best_reach_num
}

fn bot_gap_distance(
    ctx: &MoveContext<'_>,
    origin: [f32; 3],
    hor_dir: [f32; 3],
    ent_num: i32,
) -> f32 {
    let down_end = [origin[0], origin[1], origin[2] - 60.0];
    let ground_trace = trace_client_bbox(ctx.world, origin, down_end, PRESENCE_CROUCH, ent_num);
    if ground_trace.fraction >= 1.0 {
        return 1.0;
    }
    let mut start_z = ground_trace.endpos[2] + 1.0;

    for dist in (8_u8..=100).step_by(8) {
        let dist_f = f32::from(dist);
        let mut start = vector_ma(&origin, dist_f, &hor_dir);
        start[2] = start_z + 24.0;
        let end = [
            start[0],
            start[1],
            start[2] - (48.0 + ctx.config.sv_maxbarrier),
        ];
        let trace = trace_client_bbox(ctx.world, start, end, PRESENCE_CROUCH, ent_num);
        if !trace.startsolid {
            if trace.endpos[2] < start_z - ctx.config.sv_maxstep - 8.0 {
                let water_probe = [trace.endpos[0], trace.endpos[1], trace.endpos[2] - 20.0];
                if (ctx.env.point_contents(ctx.world, water_probe) & CONTENTS_WATER) != 0 {
                    break;
                }
                return dist_f;
            }
            start_z = trace.endpos[2];
        }
    }
    0.0
}

fn bot_check_barrier_jump(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    dir: [f32; 3],
    speed: f32,
    actions: &mut MoveActions,
) -> bool {
    let up_end = [
        ms.origin[0],
        ms.origin[1],
        ms.origin[2] + ctx.config.sv_maxbarrier,
    ];
    let up_trace = trace_client_bbox(ctx.world, ms.origin, up_end, PRESENCE_NORMAL, ms.entity_num);
    if up_trace.startsolid || up_trace.endpos[2] - ms.origin[2] < ctx.config.sv_maxstep {
        return false;
    }

    let mut hor_dir = [dir[0], dir[1], 0.0];
    let _ = vector_normalize(&mut hor_dir);
    let mut fwd_end = vector_ma(&ms.origin, ms.think_time * speed * 0.5, &hor_dir);
    fwd_end[2] = up_trace.endpos[2];
    let fwd_trace = trace_client_bbox(
        ctx.world,
        up_trace.endpos,
        fwd_end,
        PRESENCE_NORMAL,
        ms.entity_num,
    );
    if fwd_trace.startsolid {
        return false;
    }

    let down_end = [fwd_trace.endpos[0], fwd_trace.endpos[1], ms.origin[2]];
    let down_trace = trace_client_bbox(
        ctx.world,
        fwd_trace.endpos,
        down_end,
        PRESENCE_NORMAL,
        ms.entity_num,
    );
    if down_trace.startsolid
        || down_trace.fraction >= 1.0
        || down_trace.endpos[2] - ms.origin[2] < ctx.config.sv_maxstep
    {
        return false;
    }

    actions.ea_jump();
    actions.ea_move(hor_dir, speed);
    ms.move_flags |= MFL_BARRIERJUMP;
    true
}

fn swim_in_direction(dir: [f32; 3], speed: f32, actions: &mut MoveActions) -> bool {
    let (_, norm_dir) = vector_normalize2(&dir);
    actions.ea_move(norm_dir, speed);
    true
}

fn walk_in_direction(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    dir: [f32; 3],
    speed: f32,
    mut move_type: i32,
    actions: &mut MoveActions,
) -> bool {
    if aas_on_ground(
        ctx.world,
        ctx.aas_settings,
        ms.origin,
        ms.presence_type,
        ms.entity_num,
    ) {
        ms.move_flags |= MFL_ONGROUND;
    }

    if (ms.move_flags & MFL_ONGROUND) == 0 {
        if (ms.move_flags & MFL_BARRIERJUMP) != 0 && ms.velocity[2] < 50.0 {
            actions.ea_move(dir, speed);
        }
        return true;
    }

    if bot_check_barrier_jump(ctx, ms, dir, speed, actions) {
        return true;
    }
    ms.move_flags &= !MFL_BARRIERJUMP;

    let presence_type = if (move_type & MOVE_CROUCH) != 0 && (move_type & MOVE_JUMP) == 0 {
        PRESENCE_CROUCH
    } else {
        PRESENCE_NORMAL
    };
    let mut hor_dir = [dir[0], dir[1], 0.0];
    let _ = vector_normalize(&mut hor_dir);

    if (move_type & MOVE_JUMP) == 0
        && bot_gap_distance(ctx, ms.origin, hor_dir, ms.entity_num) > 0.0
    {
        move_type |= MOVE_JUMP;
    }

    let mut cmd_move = vector_scale(&hor_dir, speed);
    let (max_frames, cmd_frames, stop_event) = if (move_type & MOVE_JUMP) != 0 {
        cmd_move[2] = 400.0;
        (
            f32_to_i32_trunc(PREDICTIONTIME_JUMP / 0.1),
            1,
            SE_HITGROUND | SE_HITGROUNDDAMAGE | SE_ENTERWATER | SE_ENTERSLIME | SE_ENTERLAVA,
        )
    } else {
        (
            2,
            2,
            SE_HITGROUNDDAMAGE | SE_ENTERWATER | SE_ENTERSLIME | SE_ENTERLAVA,
        )
    };

    let input = PredictMovementInput {
        ent_num: ms.entity_num,
        origin: [ms.origin[0], ms.origin[1], ms.origin[2] + 0.5],
        presence_type,
        ground: GroundState::OnGround,
        velocity: ms.velocity,
        cmd_move,
        cmd_frames,
        max_frames,
        frame_time: 0.1,
        stop_event,
        stop_area_num: 0,
        hit_bbox: None,
    };

    let predicted = if let Some(clip_map) = ctx.env.clip_map() {
        aas_predict_client_movement_with_clipmap(ctx.world, clip_map, ctx.aas_settings, &input)
    } else {
        aas_predict_client_movement(ctx.world, ctx.aas_settings, &input)
    };
    let Some(client_move) = predicted else {
        return false;
    };

    if client_move.frames >= max_frames && (move_type & MOVE_JUMP) != 0 {
        return false;
    }
    if (client_move.stopevent & (SE_ENTERSLIME | SE_ENTERLAVA | SE_HITGROUNDDAMAGE)) != 0 {
        return false;
    }
    if (client_move.stopevent & SE_HITGROUND) != 0 {
        let (_, vel_dir) = vector_normalize2(&client_move.velocity);
        if bot_gap_distance(ctx, client_move.endpos, vel_dir, ms.entity_num) > 0.0
            || bot_gap_distance(ctx, client_move.endpos, hor_dir, ms.entity_num) > 0.0
        {
            return false;
        }
    }

    let horiz_delta = [
        client_move.endpos[0] - ms.origin[0],
        client_move.endpos[1] - ms.origin[1],
        0.0,
    ];
    if vector_length(&horiz_delta) < speed * ms.think_time * 0.5 {
        return false;
    }

    if (move_type & MOVE_JUMP) != 0 {
        actions.ea_jump();
    }
    if (move_type & MOVE_CROUCH) != 0 {
        actions.ea_crouch();
    }
    actions.ea_move(hor_dir, speed);
    true
}

fn bot_on_top_of_entity(ctx: &MoveContext<'_>, ms: &BotMoveState) -> Option<i32> {
    let (mins, maxs) = AasWorld::presence_type_bounding_box(ms.presence_type)
        .unwrap_or((CROUCH_FALLBACK_MINS, CROUCH_FALLBACK_MAXS));
    let end = vector_ma(&ms.origin, -3.0, &UP);
    let tr = ctx.env.bsp_trace(
        ms.origin,
        end,
        mins,
        maxs,
        ms.entity_num,
        CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
    )?;
    if !tr.start_solid && tr.ent != ENTITYNUM_WORLD && tr.ent != ENTITYNUM_NONE {
        Some(tr.ent)
    } else {
        None
    }
}

fn handle_standing_on_entity(
    ctx: &MoveContext<'_>,
    model_types: &[i32],
    ms: &mut BotMoveState,
    ontop_flags: &mut i32,
) -> Option<BotMoveResult> {
    let ent = bot_on_top_of_entity(ctx, ms)?;
    let model_num = ctx.env.entity_model_index(ent);
    let model_idx = usize::try_from(model_num).ok()?;
    let &model_type = model_types.get(model_idx)?;

    match model_type {
        MODELTYPE_FUNC_PLAT => {
            let need_reach = usize::try_from(ms.last_reach_num)
                .ok()
                .and_then(|idx| ctx.world.reachability(idx))
                .is_none_or(|r| {
                    (r.travel_type & TRAVELTYPE_MASK) != TRAVEL_ELEVATOR
                        || (r.face_num & 0x0000_FFFF) != model_num
                });
            if need_reach {
                let reach_num = next_model_reachability(ctx.world, 0, model_num);
                if let Ok(idx) = usize::try_from(reach_num)
                    && let Some(reach) = ctx.world.reachability(idx)
                {
                    ms.last_reach_num = reach_num;
                    ms.reachability_time = ctx.time + bot_reachability_time(reach);
                } else {
                    return Some(blocked_on_obstacle_result(ms.client, ent));
                }
            }
            *ontop_flags |= MOVERESULT_ONTOPOF_ELEVATOR;
            None
        }
        MODELTYPE_FUNC_BOB => {
            let need_reach = usize::try_from(ms.last_reach_num)
                .ok()
                .and_then(|idx| ctx.world.reachability(idx))
                .is_none_or(|r| {
                    (r.travel_type & TRAVELTYPE_MASK) != TRAVEL_FUNCBOB
                        || (r.face_num & 0x0000_FFFF) != model_num
                });
            if need_reach {
                let reach_num = next_model_reachability(ctx.world, 0, model_num);
                if let Ok(idx) = usize::try_from(reach_num)
                    && let Some(reach) = ctx.world.reachability(idx)
                {
                    ms.last_reach_num = reach_num;
                    ms.reachability_time = ctx.time + bot_reachability_time(reach);
                } else {
                    return Some(blocked_on_obstacle_result(ms.client, ent));
                }
            }
            *ontop_flags |= MOVERESULT_ONTOPOF_FUNCBOB;
            None
        }
        MODELTYPE_FUNC_STATIC | MODELTYPE_FUNC_DOOR => {
            let area = fuzzy_point_reachability_area(ctx.world, ms.origin);
            ms.area_num = area.map_or(0, AreaId::as_i32);
            if area.is_none_or(|id| ctx.world.area_reachability_count(id) == 0) {
                return Some(blocked_on_obstacle_result(ms.client, ent));
            }
            None
        }
        _ => Some(blocked_on_obstacle_result(ms.client, ent)),
    }
}

fn blocked_on_obstacle_result(client: i32, ent: i32) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(client);
    result.blocked = true;
    result.block_entity = ent;
    result.flags |= MOVERESULT_ONTOPOFOBSTACLE;
    result
}

fn bot_check_blocked(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    dir: [f32; 3],
    bottom_check: BottomCheck,
    result: &mut BotMoveResult,
) {
    let (mut mins, mut maxs) = AasWorld::presence_type_bounding_box(ms.presence_type)
        .unwrap_or((CROUCH_FALLBACK_MINS, CROUCH_FALLBACK_MAXS));
    if dot_product(&dir, &UP).abs() < 0.7 {
        mins[2] += ctx.config.sv_maxstep;
        maxs[2] -= 10.0;
    }
    let end = vector_ma(&ms.origin, 3.0, &dir);
    if let Some(tr) = ctx.env.bsp_trace(
        ms.origin,
        end,
        mins,
        maxs,
        ms.entity_num,
        CONTENTS_SOLID | CONTENTS_PLAYERCLIP | CONTENTS_BODY,
    ) && !tr.start_solid
        && tr.ent != ENTITYNUM_WORLD
        && tr.ent != ENTITYNUM_NONE
    {
        result.blocked = true;
        result.block_entity = tr.ent;
        return;
    }

    if bottom_check == BottomCheck::Check
        && ctx
            .world
            .area_id(ms.area_num)
            .is_none_or(|id| ctx.world.area_reachability_count(id) == 0)
    {
        let (b_mins, b_maxs) = AasWorld::presence_type_bounding_box(ms.presence_type)
            .unwrap_or((CROUCH_FALLBACK_MINS, CROUCH_FALLBACK_MAXS));
        let down_end = vector_ma(&ms.origin, -3.0, &UP);
        if let Some(tr) = ctx.env.bsp_trace(
            ms.origin,
            down_end,
            b_mins,
            b_maxs,
            ms.entity_num,
            CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
        ) && !tr.start_solid
            && tr.ent != ENTITYNUM_WORLD
            && tr.ent != ENTITYNUM_NONE
        {
            result.blocked = true;
            result.block_entity = tr.ent;
            result.flags |= MOVERESULT_ONTOPOFOBSTACLE;
        }
    }
}

fn bot_on_mover(
    ctx: &MoveContext<'_>,
    origin: [f32; 3],
    ent_num: i32,
    reach: &AasReachability,
) -> bool {
    let model_num = reach.face_num & 0x0000_FFFF;
    let (mins, maxs) = ctx
        .env
        .bsp_model_bounds(model_num)
        .unwrap_or((VEC3_ORIGIN, VEC3_ORIGIN));
    let Some(model_origin) = ctx.env.origin_of_mover(model_num) else {
        return false;
    };
    for axis in 0..2 {
        if origin[axis] > model_origin[axis] + maxs[axis] + 16.0
            || origin[axis] < model_origin[axis] + mins[axis] - 16.0
        {
            return false;
        }
    }
    let start = [origin[0], origin[1], origin[2] + 24.0];
    let end = [origin[0], origin[1], origin[2] - 48.0];
    let box_mins = [-16.0, -16.0, -8.0];
    let box_maxs = [16.0, 16.0, 8.0];
    if let Some(tr) = ctx.env.bsp_trace(
        start,
        end,
        box_mins,
        box_maxs,
        ent_num,
        CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
    ) && !tr.start_solid
        && !tr.all_solid
        && tr.ent != ENTITYNUM_NONE
        && ctx.env.entity_model_index(tr.ent) == model_num
    {
        return true;
    }
    false
}

fn mover_down(ctx: &MoveContext<'_>, reach: &AasReachability) -> bool {
    let model_num = reach.face_num & 0x0000_FFFF;
    let (_, maxs) = ctx
        .env
        .bsp_model_bounds(model_num)
        .unwrap_or((VEC3_ORIGIN, VEC3_ORIGIN));
    let Some(origin) = ctx.env.origin_of_mover(model_num) else {
        return false;
    };
    origin[2] + maxs[2] < reach.start[2]
}

fn mover_bottom_center(ctx: &MoveContext<'_>, reach: &AasReachability) -> [f32; 3] {
    let model_num = reach.face_num & 0x0000_FFFF;
    let (mins, maxs) = ctx
        .env
        .bsp_model_bounds(model_num)
        .unwrap_or((VEC3_ORIGIN, VEC3_ORIGIN));
    let origin = ctx.env.origin_of_mover(model_num).unwrap_or(VEC3_ORIGIN);
    let bounds_sum = vector_add(&mins, &maxs);
    let mut center = vector_ma(&origin, 0.5, &bounds_sum);
    center[2] = reach.start[2];
    center
}

fn func_bob_start_end(
    ctx: &MoveContext<'_>,
    reach: &AasReachability,
) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let model_num = reach.face_num & 0x0000_FFFF;
    let Some(mut origin) = ctx.env.origin_of_mover(model_num) else {
        return (VEC3_ORIGIN, VEC3_ORIGIN, VEC3_ORIGIN);
    };
    let (mins, maxs) = ctx
        .env
        .bsp_model_bounds(model_num)
        .unwrap_or((VEC3_ORIGIN, VEC3_ORIGIN));
    let mid = vector_scale(&vector_add(&mins, &maxs), 0.5);
    let mut start = mid;
    let mut end = mid;
    let spawnflags = reach.face_num >> 16;
    let edge_bits = reach.edge_num.cast_unsigned();
    let num0_u16 = u16::try_from((edge_bits >> 16) & 0xFFFF).unwrap_or(0);
    let num1_u16 = u16::try_from(edge_bits & 0xFFFF).unwrap_or(0);
    let num0 = f32::from(num0_u16.cast_signed());
    let num1 = f32::from(num1_u16.cast_signed());

    if (spawnflags & 1) != 0 {
        start[0] = num0;
        end[0] = num1;
        origin[0] += mid[0];
        origin[1] = mid[1];
        origin[2] = mid[2];
    } else if (spawnflags & 2) != 0 {
        start[1] = num0;
        end[1] = num1;
        origin[0] = mid[0];
        origin[1] += mid[1];
        origin[2] = mid[2];
    } else {
        start[2] = num0;
        end[2] = num1;
        origin[0] = mid[0];
        origin[1] = mid[1];
        origin[2] += mid[2];
    }
    (start, end, origin)
}

fn grapple_state(ctx: &MoveContext<'_>, ms: &BotMoveState) -> i32 {
    if (ms.move_flags & MFL_GRAPPLEPULL) != 0 {
        return 2;
    }
    if ctx
        .env
        .has_active_grapple_missile(ctx.config.entitytype_missile, ctx.config.weapindex_grapple)
    {
        return 1;
    }
    0
}

fn reset_grapple(ctx: &MoveContext<'_>, ms: &mut BotMoveState, actions: &mut MoveActions) {
    let still_grapple = usize::try_from(ms.last_reach_num)
        .ok()
        .and_then(|idx| ctx.world.reachability(idx))
        .is_some_and(|r| (r.travel_type & TRAVELTYPE_MASK) == TRAVEL_GRAPPLEHOOK);
    if !still_grapple
        && ((ms.move_flags & MFL_ACTIVEGRAPPLE) != 0 || ms.grapple_visible_time != 0.0)
    {
        if ctx.config.offhand_grapple {
            actions.ea_command(&ctx.config.cmd_grappleoff);
        }
        ms.move_flags &= !MFL_ACTIVEGRAPPLE;
        ms.grapple_visible_time = 0.0;
    }
}

fn move_in_goal_area(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    goal: &MoveGoal,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut dir = [
        goal.origin[0] - ms.origin[0],
        goal.origin[1] - ms.origin[1],
        0.0,
    ];
    if (ms.move_flags & MFL_SWIMMING) != 0 {
        dir[2] = goal.origin[2] - ms.origin[2];
        result.travel_type = TRAVEL_SWIM;
    } else {
        result.travel_type = TRAVEL_WALK;
    }

    let dist = vector_normalize(&mut dir).min(100.0);
    let mut speed = 400.0 - (400.0 - 4.0 * dist);
    if speed < 10.0 {
        speed = 0.0;
    }

    bot_check_blocked(ctx, ms, dir, BottomCheck::Check, &mut result);
    result.actions.ea_move(dir, speed);
    result.move_dir = dir;

    if (ms.move_flags & MFL_SWIMMING) != 0 {
        result.set_view_from_dir(dir);
        result.flags |= MOVERESULT_SWIMVIEW;
    }

    ms.last_reach_num = 0;
    ms.last_area_num = 0;
    ms.last_goal_area_num = goal.area_num;
    ms.last_origin = ms.origin;
    result
}

fn move_on_ground_or_liquid(
    ctx: &MoveContext<'_>,
    routing: &mut AasRouting<'_>,
    ms: &mut BotMoveState,
    goal: &MoveGoal,
    travel_flags: i32,
    ontop_flags: i32,
    rng_seed: &mut i32,
) -> BotMoveResult {
    let Some(area_id) = fuzzy_point_reachability_area(ctx.world, ms.origin) else {
        ms.area_num = 0;
        let mut result = BotMoveResult::cleared(ms.client);
        result.failure = true;
        result.blocked = true;
        result.block_entity = 0;
        result.move_type = RESULTTYPE_INSOLIDAREA;
        result.flags |= ontop_flags;
        return result;
    };
    ms.area_num = area_id.as_i32();

    if ms.area_num == goal.area_num {
        let mut result = move_in_goal_area(ctx, ms, goal);
        result.flags |= ontop_flags;
        return result;
    }

    let mut reach_num = ms.last_reach_num;
    if reach_num != 0 {
        reach_num =
            validate_cached_reachability(ctx, ms, goal, travel_flags, ontop_flags, reach_num);
    }

    let mut result_flags = ontop_flags;
    if reach_num == 0 {
        let filter = RouteFilter {
            last_goal_area_num: ms.last_goal_area_num,
            last_area_num: ms.last_area_num,
            avoid_reach: &ms.avoid_reach,
            avoid_reach_times: &ms.avoid_reach_times,
            avoid_reach_tries: &ms.avoid_reach_tries,
            avoid_spots: ms.active_avoid_spots(),
            time: ctx.time,
        };
        reach_num = get_reachability_to_goal(
            ctx.world,
            routing,
            ms.origin,
            ms.area_num,
            &filter,
            goal,
            travel_flags,
            Some(&mut result_flags),
        );
        ms.reach_area_num = ms.area_num;
        ms.jump_reach = 0;
        ms.move_flags &= !MFL_GRAPPLERESET;

        if let Ok(idx) = usize::try_from(reach_num)
            && let Some(reach) = ctx.world.reachability(idx)
        {
            ms.reachability_time = ctx.time + bot_reachability_time(reach);
            add_to_avoid_reach(ms, reach_num, AVOIDREACH_TIME, ctx.time);
        }
    }

    ms.last_reach_num = reach_num;
    ms.last_goal_area_num = goal.area_num;
    ms.last_area_num = ms.area_num;

    let Some(reach) = usize::try_from(reach_num)
        .ok()
        .and_then(|idx| ctx.world.reachability(idx))
        .copied()
    else {
        let mut result = BotMoveResult::cleared(ms.client);
        result.failure = true;
        result.flags |= result_flags;
        return result;
    };

    let mut result = dispatch_travel(ctx, ms, &reach, rng_seed);
    result.travel_type = reach.travel_type;
    result.flags |= result_flags;
    result
}

fn validate_cached_reachability(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    goal: &MoveGoal,
    travel_flags: i32,
    ontop_flags: i32,
    reach_num: i32,
) -> i32 {
    let Some(reach) = usize::try_from(reach_num)
        .ok()
        .and_then(|idx| ctx.world.reachability(idx))
    else {
        return 0;
    };
    if (AasWorld::travel_flag_for_type(reach.travel_type) & travel_flags) == 0 {
        return 0;
    }
    match reach.travel_type & TRAVELTYPE_MASK {
        TRAVEL_GRAPPLEHOOK => {
            if ms.reachability_time < ctx.time || (ms.move_flags & MFL_GRAPPLERESET) != 0 {
                return 0;
            }
        }
        TRAVEL_ELEVATOR | TRAVEL_FUNCBOB => {
            if (ontop_flags & (MOVERESULT_ONTOPOF_ELEVATOR | MOVERESULT_ONTOPOF_FUNCBOB)) != 0 {
                ms.reachability_time = ctx.time + 5.0;
            }
            if ms.area_num == reach.area_num || ms.reachability_time < ctx.time {
                return 0;
            }
        }
        _ => {
            if ms.last_goal_area_num != goal.area_num
                || ms.reachability_time < ctx.time
                || ms.last_area_num != ms.area_num
            {
                return 0;
            }
        }
    }
    reach_num
}

fn move_airborne(
    ctx: &MoveContext<'_>,
    routing: &mut AasRouting<'_>,
    ms: &mut BotMoveState,
    goal: &MoveGoal,
    rng_seed: &mut i32,
) -> BotMoveResult {
    let back_end = vector_ma(&ms.origin, -2.0 * ms.think_time, &ms.velocity);
    let traced_areas = ctx.world.trace_areas(ms.origin, back_end, 16);
    for (area_id, _) in traced_areas.into_iter().rev() {
        if !ctx.world.area_jump_pad(area_id) {
            continue;
        }
        let filter = RouteFilter {
            last_goal_area_num: ms.last_goal_area_num,
            last_area_num: ms.last_area_num,
            avoid_reach: &ms.avoid_reach,
            avoid_reach_times: &ms.avoid_reach_times,
            avoid_reach_tries: &ms.avoid_reach_tries,
            avoid_spots: ms.active_avoid_spots(),
            time: ctx.time,
        };
        let jp_reach = get_reachability_to_goal(
            ctx.world,
            routing,
            back_end,
            area_id.as_i32(),
            &filter,
            goal,
            TFL_JUMPPAD,
            None,
        );
        if jp_reach != 0 {
            ms.last_reach_num = jp_reach;
            ms.last_area_num = area_id.as_i32();
            break;
        }
        let mut found_fallback = false;
        let mut candidate = routing.next_area_reachability(area_id, 0);
        while candidate > 0 {
            if let Ok(idx) = usize::try_from(candidate)
                && let Some(reach) = ctx.world.reachability(idx)
                && (reach.travel_type & TRAVELTYPE_MASK) == TRAVEL_JUMPPAD
            {
                ms.last_reach_num = candidate;
                ms.last_area_num = area_id.as_i32();
                found_fallback = true;
            }
            candidate = routing.next_area_reachability(area_id, candidate);
        }
        if found_fallback {
            break;
        }
    }

    let Some(reach) = usize::try_from(ms.last_reach_num)
        .ok()
        .and_then(|idx| ctx.world.reachability(idx))
        .copied()
    else {
        return BotMoveResult::cleared(ms.client);
    };

    let mut result = dispatch_finish_travel(ctx, ms, &reach, rng_seed);
    result.travel_type = reach.travel_type;
    result
}

fn dispatch_travel(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
    rng_seed: &mut i32,
) -> BotMoveResult {
    match reach.travel_type & TRAVELTYPE_MASK {
        TRAVEL_WALK => travel_walk(ctx, ms, reach),
        TRAVEL_CROUCH => travel_crouch(ctx, ms, reach),
        TRAVEL_BARRIERJUMP => travel_barrier_jump(ctx, ms, reach),
        TRAVEL_LADDER => travel_ladder(ms, reach),
        TRAVEL_WALKOFFLEDGE => travel_walk_off_ledge(ctx, ms, reach),
        TRAVEL_JUMP => travel_jump(ctx, ms, reach),
        TRAVEL_SWIM => travel_swim(ctx, ms, reach),
        TRAVEL_WATERJUMP => travel_water_jump(ms, reach, rng_seed),
        TRAVEL_TELEPORT => travel_teleport(ctx, ms, reach),
        TRAVEL_ELEVATOR => travel_elevator(ctx, ms, reach),
        TRAVEL_GRAPPLEHOOK => travel_grapple(ctx, ms, reach),
        TRAVEL_ROCKETJUMP => travel_weapon_jump(ms, reach, ctx.config.weapindex_rocketlauncher),
        TRAVEL_BFGJUMP => travel_weapon_jump(ms, reach, ctx.config.weapindex_bfg10k),
        TRAVEL_JUMPPAD => travel_jump_pad(ctx, ms, reach),
        TRAVEL_FUNCBOB => travel_func_bobbing(ctx, ms, reach),
        _ => BotMoveResult::cleared(ms.client),
    }
}

fn dispatch_finish_travel(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
    rng_seed: &mut i32,
) -> BotMoveResult {
    match reach.travel_type & TRAVELTYPE_MASK {
        TRAVEL_WALK => travel_walk(ctx, ms, reach),
        TRAVEL_BARRIERJUMP => finish_travel_barrier_jump(ctx, ms, reach),
        TRAVEL_LADDER => travel_ladder(ms, reach),
        TRAVEL_WALKOFFLEDGE => finish_travel_walk_off_ledge(ctx, ms, reach),
        TRAVEL_JUMP => finish_travel_jump(ms, reach),
        TRAVEL_SWIM => travel_swim(ctx, ms, reach),
        TRAVEL_WATERJUMP => finish_travel_water_jump(ctx, ms, reach, rng_seed),
        TRAVEL_ELEVATOR => finish_travel_elevator(ctx, ms, reach),
        TRAVEL_GRAPPLEHOOK => travel_grapple(ctx, ms, reach),
        TRAVEL_ROCKETJUMP | TRAVEL_BFGJUMP => finish_travel_weapon_jump(ctx, ms, reach),
        TRAVEL_JUMPPAD => finish_travel_jump_pad(ctx, ms, reach),
        TRAVEL_FUNCBOB => finish_travel_func_bobbing(ctx, ms, reach),
        _ => BotMoveResult::cleared(ms.client),
    }
}

fn travel_walk(ctx: &MoveContext<'_>, ms: &BotMoveState, reach: &AasReachability) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut hor_dir = [
        reach.start[0] - ms.origin[0],
        reach.start[1] - ms.origin[1],
        0.0,
    ];
    let mut dist = vector_normalize(&mut hor_dir);
    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);

    if dist < 10.0 {
        hor_dir = [
            reach.end[0] - ms.origin[0],
            reach.end[1] - ms.origin[1],
            0.0,
        ];
        dist = vector_normalize(&mut hor_dir);
    }

    let next_presence = ctx
        .world
        .area_id(reach.area_num)
        .and_then(|id| ctx.world.area_presence_type(id))
        .unwrap_or(0);
    if (next_presence & PRESENCE_NORMAL) == 0 && dist < 20.0 {
        result.actions.ea_crouch();
    }

    let gap_dist = bot_gap_distance(ctx, ms.origin, hor_dir, ms.entity_num);
    let speed = if (ms.move_flags & MFL_WALK) != 0 {
        result.actions.ea_walk();
        if gap_dist > 0.0 {
            200.0 - (180.0 - gap_dist)
        } else {
            200.0
        }
    } else if gap_dist > 0.0 {
        400.0 - (360.0 - 2.0 * gap_dist)
    } else {
        400.0
    };

    result.actions.ea_move(hor_dir, speed);
    result.move_dir = hor_dir;
    result
}

fn travel_crouch(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut hor_dir = [
        reach.end[0] - ms.origin[0],
        reach.end[1] - ms.origin[1],
        0.0,
    ];
    let _ = vector_normalize(&mut hor_dir);
    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);
    result.actions.ea_crouch();
    result.actions.ea_move(hor_dir, 400.0);
    result.move_dir = hor_dir;
    result
}

fn travel_barrier_jump(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut hor_dir = [
        reach.start[0] - ms.origin[0],
        reach.start[1] - ms.origin[1],
        0.0,
    ];
    let dist = vector_normalize(&mut hor_dir);
    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);

    if dist < 9.0 {
        result.actions.ea_jump();
    } else {
        let clamped_dist = dist.min(60.0);
        let speed = 360.0 - (360.0 - 6.0 * clamped_dist);
        result.actions.ea_move(hor_dir, speed);
    }
    result.move_dir = hor_dir;
    result
}

fn finish_travel_barrier_jump(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if ms.velocity[2] < 250.0 {
        let mut hor_dir = [
            reach.end[0] - ms.origin[0],
            reach.end[1] - ms.origin[1],
            0.0,
        ];
        let _ = vector_normalize(&mut hor_dir);
        bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);
        result.actions.ea_move(hor_dir, 400.0);
        result.move_dir = hor_dir;
    }
    result
}

fn travel_swim(ctx: &MoveContext<'_>, ms: &BotMoveState, reach: &AasReachability) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut dir = vector_subtract(&reach.start, &ms.origin);
    let _ = vector_normalize(&mut dir);
    bot_check_blocked(ctx, ms, dir, BottomCheck::Check, &mut result);
    result.actions.ea_move(dir, 400.0);
    result.move_dir = dir;
    result.set_view_from_dir(dir);
    result.flags |= MOVERESULT_SWIMVIEW;
    result
}

fn travel_water_jump(
    ms: &BotMoveState,
    reach: &AasReachability,
    rng_seed: &mut i32,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut dir = vector_subtract(&reach.end, &ms.origin);
    let mut hor_dir = [dir[0], dir[1], 0.0];
    dir[2] += 15.0 + q_crandom(rng_seed) * 40.0;
    let _ = vector_normalize(&mut dir);
    let dist = vector_normalize(&mut hor_dir);
    result.actions.ea_move_forward();
    if dist < 40.0 {
        result.actions.ea_move_up();
    }
    result.set_view_from_dir(dir);
    result.flags |= MOVERESULT_MOVEMENTVIEW;
    result.move_dir = dir;
    result
}

fn finish_travel_water_jump(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
    rng_seed: &mut i32,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if (ms.move_flags & MFL_WATERJUMP) != 0 {
        return result;
    }
    let probe = [ms.origin[0], ms.origin[1], ms.origin[2] - 32.0];
    if (ctx.env.point_contents(ctx.world, probe) & LIQUID_CONTENTS_MASK) == 0 {
        return result;
    }
    let mut dir = vector_subtract(&reach.end, &ms.origin);
    dir[0] += q_crandom(rng_seed) * 10.0;
    dir[1] += q_crandom(rng_seed) * 10.0;
    dir[2] += 70.0 + q_crandom(rng_seed) * 10.0;
    let _ = vector_normalize(&mut dir);
    result.actions.ea_move(dir, 400.0);
    result.set_view_from_dir(dir);
    result.flags |= MOVERESULT_MOVEMENTVIEW;
    result.move_dir = dir;
    result
}

fn travel_walk_off_ledge(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut start_dir = vector_subtract(&reach.start, &ms.origin);
    let _ = vector_normalize(&mut start_dir);
    bot_check_blocked(ctx, ms, start_dir, BottomCheck::Check, &mut result);

    let reach_hor_delta = [
        reach.end[0] - reach.start[0],
        reach.end[1] - reach.start[1],
        0.0,
    ];
    let reach_hor_dist = vector_length(&reach_hor_delta);

    let mut hor_dir = [
        reach.start[0] - ms.origin[0],
        reach.start[1] - ms.origin[1],
        0.0,
    ];
    let dist = vector_normalize(&mut hor_dir);

    let speed = if dist < 48.0 {
        hor_dir = [
            reach.end[0] - ms.origin[0],
            reach.end[1] - ms.origin[1],
            0.0,
        ];
        let _ = vector_normalize(&mut hor_dir);
        if reach_hor_dist < 20.0 {
            100.0
        } else {
            aas_horizontal_velocity_for_jump(ctx.aas_settings, 0.0, reach.start, reach.end)
                .unwrap_or(400.0)
        }
    } else if reach_hor_dist < 20.0 {
        let clamped_dist = dist.min(64.0);
        400.0 - (256.0 - 4.0 * clamped_dist)
    } else {
        400.0
    };

    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);
    result.actions.ea_move(hor_dir, speed);
    result.move_dir = hor_dir;
    result
}

fn finish_travel_walk_off_ledge(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let dir = vector_subtract(&reach.end, &ms.origin);
    bot_check_blocked(ctx, ms, dir, BottomCheck::Check, &mut result);

    let mut v = [dir[0], dir[1], 0.0];
    let dist = vector_normalize(&mut v);
    let end = if dist > 16.0 {
        vector_ma(&reach.end, 16.0, &v)
    } else {
        reach.end
    };

    let (hor_dir, speed) = bot_air_control(ms.origin, ms.velocity, end, ctx.config.sv_gravity)
        .unwrap_or_else(|| {
            let mut fallback = [dir[0], dir[1], 0.0];
            let _ = vector_normalize(&mut fallback);
            (fallback, 400.0)
        });
    result.actions.ea_move(hor_dir, speed);
    result.move_dir = hor_dir;
    result
}

fn travel_jump(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut run_start = aas_jump_reach_run_start(ctx.world, ctx.aas_settings, reach);
    let mut hor_dir = [
        run_start[0] - reach.start[0],
        run_start[1] - reach.start[1],
        0.0,
    ];
    let _ = vector_normalize(&mut hor_dir);

    let start = [reach.start[0], reach.start[1], reach.start[2] + 1.0];
    run_start = vector_ma(&reach.start, 80.0, &hor_dir);
    for gap_dist in (0_u8..80).step_by(10) {
        let mut probe = vector_ma(&start, f32::from(gap_dist) + 10.0, &hor_dir);
        probe[2] += 1.0;
        let area_raw = ctx.world.point_area_num(probe).map_or(0, AreaId::as_i32);
        if area_raw != ms.reach_area_num {
            run_start = vector_ma(&reach.start, f32::from(gap_dist), &hor_dir);
            break;
        }
    }

    let mut dir1 = [
        ms.origin[0] - reach.start[0],
        ms.origin[1] - reach.start[1],
        0.0,
    ];
    let dist1 = vector_normalize(&mut dir1);
    let mut dir2 = [
        ms.origin[0] - run_start[0],
        ms.origin[1] - run_start[1],
        0.0,
    ];
    let dist2 = vector_normalize(&mut dir2);

    if dot_product(&dir1, &dir2) < -0.8 || dist2 < 5.0 {
        hor_dir = [
            reach.end[0] - ms.origin[0],
            reach.end[1] - ms.origin[1],
            0.0,
        ];
        let _ = vector_normalize(&mut hor_dir);
        if dist1 < 24.0 {
            result.actions.ea_jump();
        } else if dist1 < 32.0 {
            result.actions.ea_delayed_jump();
        }
        result.actions.ea_move(hor_dir, 600.0);
        ms.jump_reach = ms.last_reach_num;
    } else {
        hor_dir = [
            run_start[0] - ms.origin[0],
            run_start[1] - ms.origin[1],
            0.0,
        ];
        let _ = vector_normalize(&mut hor_dir);
        let clamped = dist2.min(80.0);
        let speed = 400.0 - (400.0 - 5.0 * clamped);
        result.actions.ea_move(hor_dir, speed);
    }
    result.move_dir = hor_dir;
    result
}

fn finish_travel_jump(ms: &BotMoveState, reach: &AasReachability) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if ms.jump_reach == 0 {
        return result;
    }
    let mut hor_dir = [
        reach.end[0] - ms.origin[0],
        reach.end[1] - ms.origin[1],
        0.0,
    ];
    let dist = vector_normalize(&mut hor_dir);
    let mut hor_dir2 = [
        reach.end[0] - reach.start[0],
        reach.end[1] - reach.start[1],
        0.0,
    ];
    let _ = vector_normalize(&mut hor_dir2);
    if dot_product(&hor_dir, &hor_dir2) < -0.5 && dist < 24.0 {
        return result;
    }
    result.actions.ea_move(hor_dir, 800.0);
    result.move_dir = hor_dir;
    result
}

fn travel_ladder(ms: &BotMoveState, reach: &AasReachability) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut dir = vector_subtract(&reach.end, &ms.origin);
    let _ = vector_normalize(&mut dir);
    let view_dir = [dir[0], dir[1], 3.0 * dir[2]];
    result.set_view_from_dir(view_dir);
    result.actions.ea_move(VEC3_ORIGIN, 0.0);
    result.actions.ea_move_forward();
    result.flags |= MOVERESULT_MOVEMENTVIEW;
    result.move_dir = dir;
    result
}

fn travel_teleport(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if (ms.move_flags & MFL_TELEPORTED) != 0 {
        return result;
    }
    let mut hor_dir = vector_subtract(&reach.start, &ms.origin);
    if (ms.move_flags & MFL_SWIMMING) == 0 {
        hor_dir[2] = 0.0;
    }
    let dist = vector_normalize(&mut hor_dir);
    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);
    let speed = if dist < 30.0 { 200.0 } else { 400.0 };
    result.actions.ea_move(hor_dir, speed);
    if (ms.move_flags & MFL_SWIMMING) != 0 {
        result.flags |= MOVERESULT_SWIMVIEW;
    }
    result.move_dir = hor_dir;
    result
}

fn travel_elevator(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if bot_on_mover(ctx, ms.origin, ms.entity_num, reach) {
        if (ms.origin[2] - reach.end[2]).abs() < ctx.config.sv_maxbarrier {
            let mut hor_dir = [
                reach.end[0] - ms.origin[0],
                reach.end[1] - ms.origin[1],
                0.0,
            ];
            let _ = vector_normalize(&mut hor_dir);
            if !bot_check_barrier_jump(ctx, ms, hor_dir, 100.0, &mut result.actions) {
                result.actions.ea_move(hor_dir, 400.0);
            }
            result.move_dir = hor_dir;
        } else {
            let bottom_center = mover_bottom_center(ctx, reach);
            let mut hor_dir = [
                bottom_center[0] - ms.origin[0],
                bottom_center[1] - ms.origin[1],
                0.0,
            ];
            let dist = vector_normalize(&mut hor_dir);
            if dist > 10.0 {
                let speed = 400.0 - (400.0 - 4.0 * dist.min(100.0));
                result.actions.ea_move(hor_dir, speed);
                result.move_dir = hor_dir;
            }
        }
        return result;
    }

    if let Some(early) = mover_approach_near_end(ctx, ms, reach, &mut result) {
        return early;
    }

    let mut dir1 = vector_subtract(&reach.start, &ms.origin);
    if (ms.move_flags & MFL_SWIMMING) == 0 {
        dir1[2] = 0.0;
    }
    let dist1 = vector_normalize(&mut dir1);

    if !mover_down(ctx, reach) {
        bot_check_blocked(ctx, ms, dir1, BottomCheck::Skip, &mut result);
        let speed = 360.0 - (360.0 - 6.0 * dist1.min(60.0));
        if (ms.move_flags & MFL_SWIMMING) == 0
            && !bot_check_barrier_jump(ctx, ms, dir1, 50.0, &mut result.actions)
            && speed > 5.0
        {
            result.actions.ea_move(dir1, speed);
        }
        result.move_dir = dir1;
        if (ms.move_flags & MFL_SWIMMING) != 0 {
            result.flags |= MOVERESULT_SWIMVIEW;
        }
        result.move_type = RESULTTYPE_ELEVATORUP;
        result.flags |= MOVERESULT_WAITING;
        return result;
    }

    mover_board_platform(ctx, ms, reach, dir1, dist1, &mut result);
    result
}

fn finish_travel_elevator(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let bottom_center = mover_bottom_center(ctx, reach);
    let mut bottom_dir = vector_subtract(&bottom_center, &ms.origin);
    let mut top_dir = vector_subtract(&reach.end, &ms.origin);
    let chosen = if bottom_dir[2].abs() < top_dir[2].abs() {
        let _ = vector_normalize(&mut bottom_dir);
        bottom_dir
    } else {
        let _ = vector_normalize(&mut top_dir);
        top_dir
    };
    result.actions.ea_move(chosen, 300.0);
    result.move_dir = chosen;
    result
}

fn travel_func_bobbing(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let (bob_start, bob_end, bob_origin) = func_bob_start_end(ctx, reach);

    if bot_on_mover(ctx, ms.origin, ms.entity_num, reach) {
        let to_end = vector_subtract(&bob_origin, &bob_end);
        if vector_length(&to_end) < 24.0 {
            let mut hor_dir = [
                reach.end[0] - ms.origin[0],
                reach.end[1] - ms.origin[1],
                0.0,
            ];
            let _ = vector_normalize(&mut hor_dir);
            if !bot_check_barrier_jump(ctx, ms, hor_dir, 100.0, &mut result.actions) {
                result.actions.ea_move(hor_dir, 400.0);
            }
            result.move_dir = hor_dir;
        } else {
            let bottom_center = mover_bottom_center(ctx, reach);
            let mut hor_dir = [
                bottom_center[0] - ms.origin[0],
                bottom_center[1] - ms.origin[1],
                0.0,
            ];
            let dist = vector_normalize(&mut hor_dir);
            if dist > 10.0 {
                let speed = 400.0 - (400.0 - 4.0 * dist.min(100.0));
                result.actions.ea_move(hor_dir, speed);
                result.move_dir = hor_dir;
            }
        }
        return result;
    }

    if let Some(early) = mover_approach_near_end(ctx, ms, reach, &mut result) {
        return early;
    }

    let mut dir1 = vector_subtract(&reach.start, &ms.origin);
    if (ms.move_flags & MFL_SWIMMING) == 0 {
        dir1[2] = 0.0;
    }
    let dist1 = vector_normalize(&mut dir1);

    let to_start = vector_subtract(&bob_origin, &bob_start);
    if vector_length(&to_start) > 16.0 {
        bot_check_blocked(ctx, ms, dir1, BottomCheck::Skip, &mut result);
        let speed = 360.0 - (360.0 - 6.0 * dist1.min(60.0));
        if (ms.move_flags & MFL_SWIMMING) == 0
            && !bot_check_barrier_jump(ctx, ms, dir1, 50.0, &mut result.actions)
            && speed > 5.0
        {
            result.actions.ea_move(dir1, speed);
        }
        result.move_dir = dir1;
        if (ms.move_flags & MFL_SWIMMING) != 0 {
            result.flags |= MOVERESULT_SWIMVIEW;
        }
        result.move_type = RESULTTYPE_WAITFORFUNCBOBBING;
        result.flags |= MOVERESULT_WAITING;
        return result;
    }

    mover_board_platform(ctx, ms, reach, dir1, dist1, &mut result);
    result
}

fn finish_travel_func_bobbing(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let (_, bob_end, bob_origin) = func_bob_start_end(ctx, reach);
    let to_end = vector_subtract(&bob_origin, &bob_end);
    if vector_length(&to_end) < 16.0 {
        let mut hor_dir = vector_subtract(&reach.end, &ms.origin);
        if (ms.move_flags & MFL_SWIMMING) == 0 {
            hor_dir[2] = 0.0;
        }
        let dist = vector_normalize(&mut hor_dir);
        let speed = 360.0 - (360.0 - 6.0 * dist.min(60.0));
        if speed > 5.0 {
            result.actions.ea_move(hor_dir, speed);
        }
        result.move_dir = hor_dir;
        if (ms.move_flags & MFL_SWIMMING) != 0 {
            result.flags |= MOVERESULT_SWIMVIEW;
        }
    } else {
        let bottom_center = mover_bottom_center(ctx, reach);
        let mut hor_dir = vector_subtract(&bottom_center, &ms.origin);
        if (ms.move_flags & MFL_SWIMMING) == 0 {
            hor_dir[2] = 0.0;
        }
        let dist = vector_normalize(&mut hor_dir);
        if dist > 5.0 {
            let speed = 400.0 - (400.0 - 4.0 * dist.min(100.0));
            result.actions.ea_move(hor_dir, speed);
            result.move_dir = hor_dir;
        }
    }
    result
}

fn mover_approach_near_end(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
    result: &mut BotMoveResult,
) -> Option<BotMoveResult> {
    let mut dir = vector_subtract(&reach.end, &ms.origin);
    let dist = vector_normalize(&mut dir);
    if dist >= 64.0 {
        return None;
    }
    let speed = 360.0 - (360.0 - 6.0 * dist.min(60.0));
    let swimming = (ms.move_flags & MFL_SWIMMING) != 0;
    if (swimming || !bot_check_barrier_jump(ctx, ms, dir, 50.0, &mut result.actions)) && speed > 5.0
    {
        result.actions.ea_move(dir, speed);
    }
    result.move_dir = dir;
    if swimming {
        result.flags |= MOVERESULT_SWIMVIEW;
    }
    ms.reachability_time = 0.0;
    Some(result.clone())
}

fn mover_board_platform(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
    dir1: [f32; 3],
    dist1: f32,
    result: &mut BotMoveResult,
) {
    let bottom_center = mover_bottom_center(ctx, reach);
    let mut dir2 = vector_subtract(&bottom_center, &ms.origin);
    if (ms.move_flags & MFL_SWIMMING) == 0 {
        dir2[2] = 0.0;
    }
    let dist2 = vector_normalize(&mut dir2);
    let (dir, dist) = if dist1 < 20.0 || dist2 < dist1 || dot_product(&dir1, &dir2) < 0.0 {
        (dir2, dist2)
    } else {
        (dir1, dist1)
    };
    bot_check_blocked(ctx, ms, dir, BottomCheck::Skip, result);
    let speed = 400.0 - (400.0 - 6.0 * dist.min(60.0));
    if (ms.move_flags & MFL_SWIMMING) == 0
        && !bot_check_barrier_jump(ctx, ms, dir, 50.0, &mut result.actions)
    {
        result.actions.ea_move(dir, speed);
    }
    result.move_dir = dir;
    if (ms.move_flags & MFL_SWIMMING) != 0 {
        result.flags |= MOVERESULT_SWIMVIEW;
    }
}

fn travel_grapple_active(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
    result: &mut BotMoveResult,
) {
    let state = grapple_state(ctx, ms);
    let dir = [
        reach.end[0] - ms.origin[0],
        reach.end[1] - ms.origin[1],
        0.0,
    ];
    let dist = vector_length(&dir);
    let finished_near_end = state != 0 && dist < 48.0 && ms.last_grapple_dist - dist < 1.0;
    let lost_or_stalled = (state == 0 || (state == 2 && dist > ms.last_grapple_dist - 2.0))
        && ms.grapple_visible_time < ctx.time - 0.4;
    if finished_near_end || lost_or_stalled {
        if ctx.config.offhand_grapple {
            result.actions.ea_command(&ctx.config.cmd_grappleoff);
        }
        ms.move_flags &= !MFL_ACTIVEGRAPPLE;
        ms.move_flags |= MFL_GRAPPLERESET;
        ms.reachability_time = 0.0;
        return;
    }
    if state != 0 && !(state == 2 && dist > ms.last_grapple_dist - 2.0) {
        ms.grapple_visible_time = ctx.time;
    }
    if !ctx.config.offhand_grapple {
        result.actions.ea_attack();
    }
    ms.last_grapple_dist = dist;
}

fn travel_grapple(
    ctx: &MoveContext<'_>,
    ms: &mut BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if (ms.move_flags & MFL_GRAPPLERESET) != 0 {
        if ctx.config.offhand_grapple {
            result.actions.ea_command(&ctx.config.cmd_grappleoff);
        }
        ms.move_flags &= !MFL_ACTIVEGRAPPLE;
        return result;
    }
    if !ctx.config.offhand_grapple {
        result.weapon = ctx.config.weapindex_grapple;
        result.flags |= MOVERESULT_MOVEMENTWEAPON;
    }

    if (ms.move_flags & MFL_ACTIVEGRAPPLE) != 0 {
        travel_grapple_active(ctx, ms, reach, &mut result);
        return result;
    }

    ms.grapple_visible_time = ctx.time;
    let mut dir = vector_subtract(&reach.start, &ms.origin);
    if (ms.move_flags & MFL_SWIMMING) == 0 {
        dir[2] = 0.0;
    }
    let eye = vector_add(&ms.origin, &ms.view_offset);
    let view_dir = vector_subtract(&reach.end, &eye);
    let dist = vector_normalize(&mut dir);
    result.set_view_from_dir(view_dir);
    result.flags |= MOVERESULT_MOVEMENTVIEW;

    if dist < 5.0
        && angle_diff(result.ideal_viewangles[0], ms.view_angles[0]).abs() < 2.0
        && angle_diff(result.ideal_viewangles[1], ms.view_angles[1]).abs() < 2.0
    {
        let trace_end = ctx
            .env
            .bsp_trace(
                eye,
                reach.end,
                VEC3_ORIGIN,
                VEC3_ORIGIN,
                ms.entity_num,
                CONTENTS_SOLID,
            )
            .map_or_else(
                || {
                    trace_client_bbox(ctx.world, eye, reach.end, PRESENCE_CROUCH, ms.entity_num)
                        .endpos
                },
                |tr| tr.end_pos,
            );
        let miss = vector_subtract(&reach.end, &trace_end);
        if vector_length(&miss) > 16.0 {
            result.failure = true;
            result.move_type = RESULTTYPE_BADGRAPPLEPATH;
            return result;
        }
        if ctx.config.offhand_grapple {
            result.actions.ea_command(&ctx.config.cmd_grappleon);
        } else {
            result.actions.ea_attack();
        }
        ms.move_flags |= MFL_ACTIVEGRAPPLE;
        ms.last_grapple_dist = 999_999.0;
    } else {
        let speed = if dist < 70.0 {
            300.0 - (300.0 - 4.0 * dist)
        } else {
            400.0
        };
        bot_check_blocked(ctx, ms, dir, BottomCheck::Check, &mut result);
        result.actions.ea_move(dir, speed);
        result.move_dir = dir;
    }

    if let Some(area) = ctx.world.point_area_num(ms.origin)
        && area.as_i32() != ms.reach_area_num
    {
        ms.reachability_time = 0.0;
    }
    result
}

fn travel_weapon_jump(
    ms: &mut BotMoveState,
    reach: &AasReachability,
    weapon_index: i32,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut hor_dir = [
        reach.start[0] - ms.origin[0],
        reach.start[1] - ms.origin[1],
        0.0,
    ];
    let dist = vector_normalize(&mut hor_dir);
    result.ideal_viewangles = vectoangles(&hor_dir);
    result.ideal_viewangles[PITCH] = 90.0;

    if dist < 5.0
        && angle_diff(result.ideal_viewangles[0], ms.view_angles[0]).abs() < 5.0
        && angle_diff(result.ideal_viewangles[1], ms.view_angles[1]).abs() < 5.0
    {
        hor_dir = [
            reach.end[0] - ms.origin[0],
            reach.end[1] - ms.origin[1],
            0.0,
        ];
        let _ = vector_normalize(&mut hor_dir);
        result.actions.ea_jump();
        result.actions.ea_attack();
        result.actions.ea_move(hor_dir, 800.0);
        ms.jump_reach = ms.last_reach_num;
    } else {
        let speed = 400.0 - (400.0 - 5.0 * dist.min(80.0));
        result.actions.ea_move(hor_dir, speed);
    }

    result.ideal_viewangles = vectoangles(&hor_dir);
    result.ideal_viewangles[PITCH] = 90.0;
    result.view_dir = angle_vectors(&result.ideal_viewangles).0;
    result.actions.ea_view(result.ideal_viewangles);
    result.flags |= MOVERESULT_MOVEMENTVIEWSET;
    result.actions.ea_select_weapon(weapon_index);
    result.weapon = weapon_index;
    result.flags |= MOVERESULT_MOVEMENTWEAPON;
    result.move_dir = hor_dir;
    result
}

fn finish_travel_weapon_jump(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    if ms.jump_reach == 0 {
        return result;
    }
    let (hor_dir, speed) =
        bot_air_control(ms.origin, ms.velocity, reach.end, ctx.config.sv_gravity).unwrap_or_else(
            || {
                let mut dir = [
                    reach.end[0] - ms.origin[0],
                    reach.end[1] - ms.origin[1],
                    0.0,
                ];
                let _ = vector_normalize(&mut dir);
                (dir, 400.0)
            },
        );
    result.actions.ea_move(hor_dir, speed);
    result.move_dir = hor_dir;
    result
}

fn travel_jump_pad(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let mut hor_dir = [
        reach.start[0] - ms.origin[0],
        reach.start[1] - ms.origin[1],
        0.0,
    ];
    let _ = vector_normalize(&mut hor_dir);
    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);
    result.actions.ea_move(hor_dir, 400.0);
    result.move_dir = hor_dir;
    result
}

fn finish_travel_jump_pad(
    ctx: &MoveContext<'_>,
    ms: &BotMoveState,
    reach: &AasReachability,
) -> BotMoveResult {
    let mut result = BotMoveResult::cleared(ms.client);
    let (hor_dir, speed) =
        bot_air_control(ms.origin, ms.velocity, reach.end, ctx.config.sv_gravity).unwrap_or_else(
            || {
                let mut dir = [
                    reach.end[0] - ms.origin[0],
                    reach.end[1] - ms.origin[1],
                    0.0,
                ];
                let _ = vector_normalize(&mut dir);
                (dir, 400.0)
            },
        );
    bot_check_blocked(ctx, ms, hor_dir, BottomCheck::Check, &mut result);
    result.actions.ea_move(hor_dir, speed);
    result.move_dir = hor_dir;
    result
}

fn parse_bsp_entity_models(entity_string: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let bytes = entity_string.as_bytes();
    let mut pos = 0_usize;

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos] != b'{' {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        pos += 1;

        let mut classname = None;
        let mut model = None;
        while pos < bytes.len() {
            pos = skip_ws_and_comments(bytes, pos);
            if pos >= bytes.len() || bytes[pos] == b'}' {
                pos = pos.saturating_add(1);
                break;
            }
            let Some((key, next_pos)) = read_quoted_string(bytes, pos) else {
                pos += 1;
                continue;
            };
            pos = skip_ws_and_comments(bytes, next_pos);
            let Some((val, after_val)) = read_quoted_string(bytes, pos) else {
                continue;
            };
            pos = after_val;
            if key.eq_ignore_ascii_case("classname") {
                classname = Some(val);
            } else if key.eq_ignore_ascii_case("model") {
                model = Some(val);
            }
        }
        if let (Some(cn), Some(mdl)) = (classname, model) {
            entries.push((cn, mdl));
        }
    }
    entries
}

fn skip_ws_and_comments(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
        } else if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
            pos += 2;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
        } else {
            break;
        }
    }
    pos
}

fn read_quoted_string(bytes: &[u8], pos: usize) -> Option<(String, usize)> {
    if bytes.get(pos).copied() != Some(b'"') {
        return None;
    }
    let start = pos + 1;
    let mut end = start;
    while end < bytes.len() && bytes[end] != b'"' {
        end += 1;
    }
    let text = String::from_utf8_lossy(&bytes[start..end]).into_owned();
    let next = if end < bytes.len() { end + 1 } else { end };
    Some((text, next))
}

fn parse_brush_model_index(model: &str) -> i32 {
    let tail = model.get(1..).unwrap_or("");
    let trimmed = tail.trim_start();
    let mut sign = 1_i32;
    let mut digits = trimmed.as_bytes();
    if let Some(&first) = digits.first() {
        if first == b'-' {
            sign = -1;
            digits = &digits[1..];
        } else if first == b'+' {
            digits = &digits[1..];
        }
    }
    let mut acc = 0_i32;
    for &b in digits {
        if !b.is_ascii_digit() {
            break;
        }
        acc = acc.saturating_mul(10).saturating_add(i32::from(b - b'0'));
    }
    acc.saturating_mul(sign)
}
