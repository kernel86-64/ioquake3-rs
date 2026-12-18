//! Unified `BotLib` facade and elementary action controller (`code/botlib/be_interface.c`, `be_ea.c`).
//!
//! Wires together the ported Quake III Arena botlib subsystems into a single
//! context-owned [`BotLib`] facade with no global mutable state, alongside the
//! per-client [`ElementaryActions`] controller and [`bot_input_to_usercmd`]
//! conversion (`BotInputToUserCommand` in `code/game/ai_main.c`).

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::Path;

use ioq3_qcommon::cm_load::{ClipMap, CmError};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::q_math::{angle_vectors, dot_product, vectoangles, vector_length};

use crate::aas_entity::{AasEntityManager, BotEntityState, EntityError};
use crate::aas_move::{AasMoveSettings, aas_point_contents};
use crate::aas_route::{AasRouting, RoutingAreaState};
use crate::aas_routealt::AlternativeRouting;
use crate::aas_world::{AasWorld, AasWorldError, AreaId, MapChecksumMode};
use crate::ai_chat::{BotCharacter, CharacterError, DEFAULT_CHARACTER, load_character};
use crate::ai_chat_engine::{
    BotChatAi, CHAT_ALL, CHAT_TEAM, ChatCommand, ChatEngine, ChatError, ChatStateHandle,
    DEFAULT_MATCH_FILE, DEFAULT_RCHAT_FILE, DEFAULT_RND_FILE, DEFAULT_SYN_FILE,
};
use crate::ai_goal::{
    BotGoal, DEFAULT_DROPPED_WEIGHT, DEFAULT_ITEM_CONFIG, GT_FFA, GoalAi, GoalError,
    GoalStateHandle, ItemConfig, MAX_ITEMINFO, MAX_LEVELITEMS, touching_goal,
};
use crate::ai_move::{
    BotInitMove, BotMoveAi, BotMoveConfig, BotMoveResult, BspTrace, ClipMapMoveEnv,
    ElementaryAction, MOVERESULT_MOVEMENTVIEW, MOVERESULT_MOVEMENTVIEWSET, MOVERESULT_SWIMVIEW,
    MoveActions, MoveEnvironment, MoveError, MoveGoal, MoveStateHandle,
};
use crate::ai_weap::{
    DEFAULT_MAX_PROJECTILEINFO, DEFAULT_MAX_WEAPONINFO, DEFAULT_WEAPON_CONFIG, WeaponAi,
    WeaponConfig, WeaponConfigLimits, WeaponError, WeaponStateHandle, WeaponWeightEvaluator,
};
use crate::ai_weight::{WeightConfig, WeightError, read_weight_config};
use crate::libvar::LibVarSystem;
use crate::precomp::PrecompError;

/// `BotLib` API version (`BOTLIB_API_VERSION` in `code/botlib/botlib.h`).
pub const BOTLIB_API_VERSION: i32 = 2;

/// Maximum number of concurrent bot clients (`MAX_CLIENTS` = 64).
pub const MAX_BOT_CLIENTS: usize = 64;

/// Default maximum entity slots tracked by AAS (`maxentities` libvar default).
pub const DEFAULT_MAX_ENTITIES: usize = 1024;

/// Maximum user movement speed enforced by `EA_Move` (`MAX_USERMOVE` in `be_ea.c`).
pub const MAX_USERMOVE: f32 = 400.0;

// =========================================================================
// BotLib error codes (`BLERR_*` in `code/botlib/botlib.h`)
// =========================================================================

/// No error (`BLERR_NOERROR`).
pub const BLERR_NOERROR: i32 = 0;
/// Bot library used before being set up (`BLERR_LIBRARYNOTSETUP`).
pub const BLERR_LIBRARYNOTSETUP: i32 = 1;
/// Entity number outside configured entity table (`BLERR_INVALIDENTITYNUMBER`).
pub const BLERR_INVALIDENTITYNUMBER: i32 = 2;
/// No AAS file available for map (`BLERR_NOAASFILE`).
pub const BLERR_NOAASFILE: i32 = 3;
/// Cannot open AAS file (`BLERR_CANNOTOPENAASFILE`).
pub const BLERR_CANNOTOPENAASFILE: i32 = 4;
/// Incorrect AAS file identifier (`BLERR_WRONGAASFILEID`).
pub const BLERR_WRONGAASFILEID: i32 = 5;
/// Incorrect AAS file version (`BLERR_WRONGAASFILEVERSION`).
pub const BLERR_WRONGAASFILEVERSION: i32 = 6;
/// Cannot read AAS file lump (`BLERR_CANNOTREADAASLUMP`).
pub const BLERR_CANNOTREADAASLUMP: i32 = 7;
/// Cannot load initial chats (`BLERR_CANNOTLOADICHAT`).
pub const BLERR_CANNOTLOADICHAT: i32 = 8;
/// Cannot load item weights (`BLERR_CANNOTLOADITEMWEIGHTS`).
pub const BLERR_CANNOTLOADITEMWEIGHTS: i32 = 9;
/// Cannot load item configuration (`BLERR_CANNOTLOADITEMCONFIG`).
pub const BLERR_CANNOTLOADITEMCONFIG: i32 = 10;
/// Cannot load weapon weights (`BLERR_CANNOTLOADWEAPONWEIGHTS`).
pub const BLERR_CANNOTLOADWEAPONWEIGHTS: i32 = 11;
/// Cannot load weapon configuration (`BLERR_CANNOTLOADWEAPONCONFIG`).
pub const BLERR_CANNOTLOADWEAPONCONFIG: i32 = 12;

// =========================================================================
// Elementary Action flags (`ACTION_*` in `code/botlib/botlib.h`)
// =========================================================================

/// Elementary action flag: primary attack (`ACTION_ATTACK`).
pub const ACTION_ATTACK: i32 = 0x0000_0001;
/// Elementary action flag: use holdable item (`ACTION_USE`).
pub const ACTION_USE: i32 = 0x0000_0002;
/// Elementary action flag: respawn while dead (`ACTION_RESPAWN`).
pub const ACTION_RESPAWN: i32 = 0x0000_0008;
/// Elementary action flag: jump (`ACTION_JUMP`).
pub const ACTION_JUMP: i32 = 0x0000_0010;
/// Elementary action flag: swim / move up (`ACTION_MOVEUP`).
pub const ACTION_MOVEUP: i32 = 0x0000_0020;
/// Elementary action flag: crouch (`ACTION_CROUCH`).
pub const ACTION_CROUCH: i32 = 0x0000_0080;
/// Elementary action flag: swim / move down (`ACTION_MOVEDOWN`).
pub const ACTION_MOVEDOWN: i32 = 0x0000_0100;
/// Elementary action flag: move forward at full speed (`ACTION_MOVEFORWARD`).
pub const ACTION_MOVEFORWARD: i32 = 0x0000_0200;
/// Elementary action flag: move backward at full speed (`ACTION_MOVEBACK`).
pub const ACTION_MOVEBACK: i32 = 0x0000_0800;
/// Elementary action flag: strafe left at full speed (`ACTION_MOVELEFT`).
pub const ACTION_MOVELEFT: i32 = 0x0000_1000;
/// Elementary action flag: strafe right at full speed (`ACTION_MOVERIGHT`).
pub const ACTION_MOVERIGHT: i32 = 0x0000_2000;
/// Elementary action flag: jump converted on command emission (`ACTION_DELAYEDJUMP`).
pub const ACTION_DELAYEDJUMP: i32 = 0x0000_8000;
/// Elementary action flag: chat talk balloon (`ACTION_TALK`).
pub const ACTION_TALK: i32 = 0x0001_0000;
/// Elementary action flag: taunt / gesture (`ACTION_GESTURE`).
pub const ACTION_GESTURE: i32 = 0x0002_0000;
/// Elementary action flag: walk slowly (`ACTION_WALK`).
pub const ACTION_WALK: i32 = 0x0008_0000;
/// Elementary action flag: affirmative team gesture (`ACTION_AFFIRMATIVE`).
pub const ACTION_AFFIRMATIVE: i32 = 0x0010_0000;
/// Elementary action flag: negative team gesture (`ACTION_NEGATIVE`).
pub const ACTION_NEGATIVE: i32 = 0x0020_0000;
/// Elementary action flag: get-flag team gesture (`ACTION_GETFLAG`).
pub const ACTION_GETFLAG: i32 = 0x0080_0000;
/// Elementary action flag: guard-base team gesture (`ACTION_GUARDBASE`).
pub const ACTION_GUARDBASE: i32 = 0x0100_0000;
/// Elementary action flag: patrol team gesture (`ACTION_PATROL`).
pub const ACTION_PATROL: i32 = 0x0200_0000;
/// Elementary action flag: follow-me team gesture (`ACTION_FOLLOWME`).
pub const ACTION_FOLLOWME: i32 = 0x0800_0000;
/// Elementary action latch indicating the bot jumped on the previous frame (`ACTION_JUMPEDLASTFRAME`).
pub const ACTION_JUMPEDLASTFRAME: i32 = 0x1000_0000;

// =========================================================================
// UserCmd button bits (`BUTTON_*` in `code/qcommon/q_shared.h`)
// =========================================================================

/// `UserCmd` button bit: primary attack (`BUTTON_ATTACK`).
pub const BUTTON_ATTACK: i32 = 1;
/// `UserCmd` button bit: talk balloon (`BUTTON_TALK`).
pub const BUTTON_TALK: i32 = 2;
/// `UserCmd` button bit: use holdable item (`BUTTON_USE_HOLDABLE`).
pub const BUTTON_USE_HOLDABLE: i32 = 4;
/// `UserCmd` button bit: taunt / gesture (`BUTTON_GESTURE`).
pub const BUTTON_GESTURE: i32 = 8;
/// `UserCmd` button bit: walking movement modifier (`BUTTON_WALKING`).
pub const BUTTON_WALKING: i32 = 16;
/// `UserCmd` button bit: affirmative gesture (`BUTTON_AFFIRMATIVE`).
pub const BUTTON_AFFIRMATIVE: i32 = 32;
/// `UserCmd` button bit: negative gesture (`BUTTON_NEGATIVE`).
pub const BUTTON_NEGATIVE: i32 = 64;
/// `UserCmd` button bit: get-flag gesture (`BUTTON_GETFLAG`).
pub const BUTTON_GETFLAG: i32 = 128;
/// `UserCmd` button bit: guard-base gesture (`BUTTON_GUARDBASE`).
pub const BUTTON_GUARDBASE: i32 = 256;
/// `UserCmd` button bit: patrol gesture (`BUTTON_PATROL`).
pub const BUTTON_PATROL: i32 = 512;
/// `UserCmd` button bit: follow-me gesture (`BUTTON_FOLLOWME`).
pub const BUTTON_FOLLOWME: i32 = 1024;

/// Bot library variable store backed by [`LibVarSystem`].
pub type LibVarStore = LibVarSystem;

const BOTFILES_BASE_FOLDER: &str = "botfiles";
const MIN_VIEW_DIR_LENGTH: f32 = 1e-4;

// =========================================================================
// Elementary Action Controller (`code/botlib/be_ea.c`)
// =========================================================================

/// Per-frame bot elementary input snapshot (`bot_input_t` in `code/botlib/botlib.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotInput {
    /// Time elapsed since the last output in seconds (`thinktime`).
    pub think_time: f32,
    /// Desired world-space movement direction (`dir`).
    pub dir: [f32; 3],
    /// Movement speed in `[-MAX_USERMOVE, MAX_USERMOVE]` (`speed`).
    pub speed: f32,
    /// Desired view angles `[pitch, yaw, roll]` in degrees (`viewangles`).
    pub viewangles: [f32; 3],
    /// Bitmask of `ACTION_*` elementary action flags (`actionflags`).
    pub actionflags: i32,
    /// Selected weapon index (`weapon`).
    pub weapon: i32,
}

/// Outbound client console command queued by [`ElementaryActions`] (`BotClientCommand`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EaClientCommand {
    /// Global chat broadcast (`EA_Say`).
    Say(String),
    /// Team chat broadcast (`EA_SayTeam`).
    SayTeam(String),
    /// Raw client console command (`EA_Command`).
    Command(String),
}

impl EaClientCommand {
    /// Format this command as the console string sent to `BotClientCommand`.
    pub fn to_command_string(&self) -> String {
        match self {
            Self::Say(msg) => format!("say {msg}"),
            Self::SayTeam(msg) => format!("say_team {msg}"),
            Self::Command(cmd) => cmd.clone(),
        }
    }
}

/// Per-client elementary action state and command queue (`code/botlib/be_ea.c`).
#[derive(Clone, Debug)]
pub struct ElementaryActions {
    inputs: Vec<BotInput>,
    commands: Vec<Vec<EaClientCommand>>,
}

impl Default for ElementaryActions {
    fn default() -> Self {
        Self::new()
    }
}

impl ElementaryActions {
    /// Allocate per-client elementary action buffers for [`MAX_BOT_CLIENTS`] slots (`EA_Setup`).
    pub fn new() -> Self {
        Self::with_max_clients(MAX_BOT_CLIENTS)
    }

    /// Allocate per-client elementary action buffers for `max_clients` slots.
    pub fn with_max_clients(max_clients: usize) -> Self {
        Self {
            inputs: vec![BotInput::default(); max_clients],
            commands: vec![Vec::new(); max_clients],
        }
    }

    /// Configured client slot capacity.
    pub fn max_clients(&self) -> usize {
        self.inputs.len()
    }

    /// Reset all client input buffers and drop all queued client commands (`EA_Shutdown` / reset).
    pub fn clear_all(&mut self) {
        for input in &mut self.inputs {
            *input = BotInput::default();
        }
        for queue in &mut self.commands {
            queue.clear();
        }
    }

    /// Raise an arbitrary `ACTION_*` bitmask on `client` (`EA_Action`).
    pub fn ea_action(&mut self, client: usize, action: i32) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.actionflags |= action;
        }
    }

    /// Raise [`ACTION_ATTACK`] for `client` (`EA_Attack`).
    pub fn ea_attack(&mut self, client: usize) {
        self.ea_action(client, ACTION_ATTACK);
    }

    /// Raise [`ACTION_USE`] for `client` (`EA_Use`).
    pub fn ea_use(&mut self, client: usize) {
        self.ea_action(client, ACTION_USE);
    }

    /// Raise [`ACTION_TALK`] for `client` (`EA_Talk`).
    pub fn ea_talk(&mut self, client: usize) {
        self.ea_action(client, ACTION_TALK);
    }

    /// Raise [`ACTION_WALK`] for `client` (`EA_Walk`).
    pub fn ea_walk(&mut self, client: usize) {
        self.ea_action(client, ACTION_WALK);
    }

    /// Raise [`ACTION_RESPAWN`] for `client` (`EA_Respawn`).
    pub fn ea_respawn(&mut self, client: usize) {
        self.ea_action(client, ACTION_RESPAWN);
    }

    /// Raise [`ACTION_GESTURE`] for `client` (`EA_Gesture`).
    pub fn ea_gesture(&mut self, client: usize) {
        self.ea_action(client, ACTION_GESTURE);
    }

    /// Request a jump on `client`, suppressed for one frame when [`ACTION_JUMPEDLASTFRAME`] is set (`EA_Jump`).
    pub fn ea_jump(&mut self, client: usize) {
        if let Some(bi) = self.inputs.get_mut(client) {
            if (bi.actionflags & ACTION_JUMPEDLASTFRAME) != 0 {
                bi.actionflags &= !ACTION_JUMP;
            } else {
                bi.actionflags |= ACTION_JUMP;
            }
        }
    }

    /// Request a delayed jump on `client`, suppressed when [`ACTION_JUMPEDLASTFRAME`] is set (`EA_DelayedJump`).
    pub fn ea_delayed_jump(&mut self, client: usize) {
        if let Some(bi) = self.inputs.get_mut(client) {
            if (bi.actionflags & ACTION_JUMPEDLASTFRAME) != 0 {
                bi.actionflags &= !ACTION_DELAYEDJUMP;
            } else {
                bi.actionflags |= ACTION_DELAYEDJUMP;
            }
        }
    }

    /// Raise [`ACTION_CROUCH`] for `client` (`EA_Crouch`).
    pub fn ea_crouch(&mut self, client: usize) {
        self.ea_action(client, ACTION_CROUCH);
    }

    /// Raise [`ACTION_MOVEUP`] for `client` (`EA_MoveUp`).
    pub fn ea_move_up(&mut self, client: usize) {
        self.ea_action(client, ACTION_MOVEUP);
    }

    /// Raise [`ACTION_MOVEDOWN`] for `client` (`EA_MoveDown`).
    pub fn ea_move_down(&mut self, client: usize) {
        self.ea_action(client, ACTION_MOVEDOWN);
    }

    /// Raise [`ACTION_MOVEFORWARD`] for `client` (`EA_MoveForward`).
    pub fn ea_move_forward(&mut self, client: usize) {
        self.ea_action(client, ACTION_MOVEFORWARD);
    }

    /// Raise [`ACTION_MOVEBACK`] for `client` (`EA_MoveBack`).
    pub fn ea_move_back(&mut self, client: usize) {
        self.ea_action(client, ACTION_MOVEBACK);
    }

    /// Raise [`ACTION_MOVELEFT`] for `client` (`EA_MoveLeft`).
    pub fn ea_move_left(&mut self, client: usize) {
        self.ea_action(client, ACTION_MOVELEFT);
    }

    /// Raise [`ACTION_MOVERIGHT`] for `client` (`EA_MoveRight`).
    pub fn ea_move_right(&mut self, client: usize) {
        self.ea_action(client, ACTION_MOVERIGHT);
    }

    /// Set `client`'s movement direction and speed clamped to `[-MAX_USERMOVE, MAX_USERMOVE]` (`EA_Move`).
    pub fn ea_move(&mut self, client: usize, dir: [f32; 3], speed: f32) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.dir = dir;
            bi.speed = if speed.is_finite() {
                speed.clamp(-MAX_USERMOVE, MAX_USERMOVE)
            } else {
                0.0
            };
        }
    }

    /// Set `client`'s desired view angles `[pitch, yaw, roll]` in degrees (`EA_View`).
    pub fn ea_view(&mut self, client: usize, viewangles: [f32; 3]) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.viewangles = viewangles;
        }
    }

    /// Set `client`'s selected weapon index (`EA_SelectWeapon`).
    pub fn ea_select_weapon(&mut self, client: usize, weapon: i32) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.weapon = weapon;
        }
    }

    /// Queue a global chat message (`say <msg>`) for `client` (`EA_Say`).
    pub fn ea_say(&mut self, client: usize, msg: &str) {
        if let Some(queue) = self.commands.get_mut(client) {
            queue.push(EaClientCommand::Say(msg.to_string()));
        }
    }

    /// Queue a team chat message (`say_team <msg>`) for `client` (`EA_SayTeam`).
    pub fn ea_say_team(&mut self, client: usize, msg: &str) {
        if let Some(queue) = self.commands.get_mut(client) {
            queue.push(EaClientCommand::SayTeam(msg.to_string()));
        }
    }

    /// Queue a raw client console command for `client` (`EA_Command`).
    pub fn ea_command(&mut self, client: usize, command: &str) {
        if let Some(queue) = self.commands.get_mut(client) {
            queue.push(EaClientCommand::Command(command.to_string()));
        }
    }

    /// End regular frame hook (no-op matching `EA_EndRegular` in `be_ea.c`).
    pub fn ea_end_regular(&mut self, client: usize, think_time: f32) {
        let _ = (client, think_time);
    }

    /// Reset transient per-frame input for `client`, latching [`ACTION_JUMPEDLASTFRAME`]
    /// if [`ACTION_JUMP`] was active (`EA_ResetInput`).
    ///
    /// Preserves `viewangles` and `weapon` across frames just like `be_ea.c`.
    pub fn ea_reset_input(&mut self, client: usize) {
        if let Some(bi) = self.inputs.get_mut(client) {
            let jumped = (bi.actionflags & ACTION_JUMP) != 0;
            bi.think_time = 0.0;
            bi.dir = [0.0; 3];
            bi.speed = 0.0;
            bi.actionflags = if jumped { ACTION_JUMPEDLASTFRAME } else { 0 };
        }
    }

    /// Stamp `think_time` and return a copy of `client`'s current [`BotInput`] (`EA_GetInput`).
    ///
    /// Returns [`BotInput::default()`] if `client` is out of range.
    pub fn ea_get_input(&mut self, client: usize, think_time: f32) -> BotInput {
        let Some(bi) = self.inputs.get_mut(client) else {
            return BotInput::default();
        };
        bi.think_time = think_time;
        *bi
    }

    /// Borrow `client`'s current [`BotInput`] without modifying `think_time`.
    pub fn peek_input(&self, client: usize) -> Option<&BotInput> {
        self.inputs.get(client)
    }

    /// Drain and return all queued [`EaClientCommand`] entries for `client` in FIFO order.
    pub fn drain_commands(&mut self, client: usize) -> Vec<EaClientCommand> {
        self.commands
            .get_mut(client)
            .map_or_else(Vec::new, std::mem::take)
    }

    /// Inspect pending [`EaClientCommand`] entries queued for `client` without draining them.
    pub fn pending_commands(&self, client: usize) -> &[EaClientCommand] {
        self.commands.get(client).map_or(&[], Vec::as_slice)
    }

    /// Replay every [`ElementaryAction`] captured inside a [`MoveActions`] batch onto `client`.
    pub fn apply_move_actions(&mut self, client: usize, actions: &MoveActions) {
        for event in &actions.events {
            match event {
                ElementaryAction::Move { dir, speed } => self.ea_move(client, *dir, *speed),
                ElementaryAction::Jump => self.ea_jump(client),
                ElementaryAction::DelayedJump => self.ea_delayed_jump(client),
                ElementaryAction::Crouch => self.ea_crouch(client),
                ElementaryAction::Walk => self.ea_walk(client),
                ElementaryAction::MoveForward => self.ea_move_forward(client),
                ElementaryAction::MoveUp => self.ea_move_up(client),
                ElementaryAction::Attack => self.ea_attack(client),
                ElementaryAction::View { view_angles } => self.ea_view(client, *view_angles),
                ElementaryAction::SelectWeapon(weapon) => self.ea_select_weapon(client, *weapon),
                ElementaryAction::Command(cmd) => self.ea_command(client, cmd),
            }
        }
    }

    /// Queue a [`ChatCommand`] produced by [`crate::ai_chat_engine::BotChatState::enter_chat`] onto `client`.
    pub fn apply_chat_command(&mut self, client: usize, chat: &ChatCommand) {
        match chat.send_to {
            CHAT_ALL => self.ea_say(client, &chat.message),
            CHAT_TEAM => self.ea_say_team(client, &chat.message),
            _ => self.ea_command(client, &chat.command),
        }
    }
}

/// Encode a floating-point angle in degrees into a 16-bit Quake III wire angle (`ANGLE2SHORT`).
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C macro ANGLE2SHORT((int)((x)*65536/360) & 65535)"
)]
pub fn angle_to_short(angle: f32) -> i32 {
    if !angle.is_finite() {
        return 0;
    }
    ((angle * 65_536.0_f32 / 360.0_f32) as i32) & 0xFFFF
}

fn short_angle_to_i16(short_angle: i32) -> i16 {
    u16::try_from(short_angle & 0xFFFF)
        .unwrap_or(0)
        .cast_signed()
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C signed-char truncation of clamped [-127, 127] usercmd movement"
)]
fn f32_to_move_i8(value: f32) -> i8 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(-127.0, 127.0) as i8
}

/// Convert a [`BotInput`] snapshot into a Quake III Arena [`UserCmd`] (`BotInputToUserCommand`
/// in `code/game/ai_main.c`).
///
/// Maps `ACTION_*` flags to `BUTTON_*` bits and movement overrides (treating
/// [`ACTION_DELAYEDJUMP`] as [`ACTION_JUMP`], [`ACTION_MOVEUP`] alongside
/// [`ACTION_JUMP`], and [`ACTION_MOVEDOWN`] alongside [`ACTION_CROUCH`]), encodes
/// relative 16-bit view angles by subtracting `prev_angles` (in degrees) modulo
/// `2^16`, and projects `input.dir` onto the bot's horizontal/3D view basis scaled
/// by `input.speed * 127 / 400`.
pub fn bot_input_to_usercmd(input: &BotInput, server_time: i32, prev_angles: [f32; 3]) -> UserCmd {
    let mut ucmd = UserCmd {
        server_time,
        ..UserCmd::default()
    };

    let mut actionflags = input.actionflags;
    if (actionflags & ACTION_DELAYEDJUMP) != 0 {
        actionflags |= ACTION_JUMP;
        actionflags &= !ACTION_DELAYEDJUMP;
    }

    if (actionflags & ACTION_RESPAWN) != 0 {
        ucmd.buttons = BUTTON_ATTACK;
    }
    if (actionflags & ACTION_ATTACK) != 0 {
        ucmd.buttons |= BUTTON_ATTACK;
    }
    if (actionflags & ACTION_TALK) != 0 {
        ucmd.buttons |= BUTTON_TALK;
    }
    if (actionflags & ACTION_GESTURE) != 0 {
        ucmd.buttons |= BUTTON_GESTURE;
    }
    if (actionflags & ACTION_USE) != 0 {
        ucmd.buttons |= BUTTON_USE_HOLDABLE;
    }
    if (actionflags & ACTION_WALK) != 0 {
        ucmd.buttons |= BUTTON_WALKING;
    }
    if (actionflags & ACTION_AFFIRMATIVE) != 0 {
        ucmd.buttons |= BUTTON_AFFIRMATIVE;
    }
    if (actionflags & ACTION_NEGATIVE) != 0 {
        ucmd.buttons |= BUTTON_NEGATIVE;
    }
    if (actionflags & ACTION_GETFLAG) != 0 {
        ucmd.buttons |= BUTTON_GETFLAG;
    }
    if (actionflags & ACTION_GUARDBASE) != 0 {
        ucmd.buttons |= BUTTON_GUARDBASE;
    }
    if (actionflags & ACTION_PATROL) != 0 {
        ucmd.buttons |= BUTTON_PATROL;
    }
    if (actionflags & ACTION_FOLLOWME) != 0 {
        ucmd.buttons |= BUTTON_FOLLOWME;
    }

    ucmd.weapon = u8::try_from(input.weapon.clamp(0, i32::from(u8::MAX))).unwrap_or(0);

    for axis in 0..3 {
        let view_short = short_angle_to_i16(angle_to_short(input.viewangles[axis]));
        let delta_short = short_angle_to_i16(angle_to_short(prev_angles[axis]));
        ucmd.angles[axis] = i32::from(view_short.wrapping_sub(delta_short));
    }

    let move_angles = [
        if input.dir[2] == 0.0 {
            0.0
        } else {
            input.viewangles[0]
        },
        input.viewangles[1],
        0.0,
    ];
    let (forward, right, _) = angle_vectors(&move_angles);

    let clamped_speed = if input.speed.is_finite() {
        input.speed.clamp(-MAX_USERMOVE, MAX_USERMOVE)
    } else {
        0.0
    };
    let scaled_speed = clamped_speed * 127.0 / MAX_USERMOVE;

    let mut f = dot_product(&forward, &input.dir);
    let mut r = dot_product(&right, &input.dir);
    let mut u = forward[2].abs() * input.dir[2];

    let m = f.abs().max(r.abs()).max(u.abs());
    if m > 0.0 {
        let scale = scaled_speed / m;
        f *= scale;
        r *= scale;
        u *= scale;
    }

    ucmd.forward_move = f32_to_move_i8(f);
    ucmd.right_move = f32_to_move_i8(r);
    ucmd.up_move = f32_to_move_i8(u);

    if (actionflags & ACTION_MOVEFORWARD) != 0 {
        ucmd.forward_move = 127;
    }
    if (actionflags & ACTION_MOVEBACK) != 0 {
        ucmd.forward_move = -127;
    }
    if (actionflags & ACTION_MOVELEFT) != 0 {
        ucmd.right_move = -127;
    }
    if (actionflags & ACTION_MOVERIGHT) != 0 {
        ucmd.right_move = 127;
    }
    if (actionflags & (ACTION_JUMP | ACTION_MOVEUP)) != 0 {
        ucmd.up_move = 127;
    }
    if (actionflags & (ACTION_CROUCH | ACTION_MOVEDOWN)) != 0 {
        ucmd.up_move = -127;
    }

    ucmd
}

// =========================================================================
// Glue adapters & Errors
// =========================================================================

/// Adapter bridging [`WeightConfig`] (`ai_weight`) to [`WeaponWeightEvaluator`] (`ai_weap`).
#[derive(Clone, Debug, PartialEq)]
pub struct FuzzyWeaponWeights {
    config: WeightConfig,
}

impl FuzzyWeaponWeights {
    /// Wrap a parsed [`WeightConfig`] as a [`WeaponWeightEvaluator`].
    pub const fn new(config: WeightConfig) -> Self {
        Self { config }
    }

    /// Borrow the underlying [`WeightConfig`].
    pub const fn config(&self) -> &WeightConfig {
        &self.config
    }
}

impl WeaponWeightEvaluator for FuzzyWeaponWeights {
    fn find_weight(&self, name: &str) -> Option<usize> {
        self.config.find_fuzzy_weight(name)
    }

    fn evaluate_weight(&self, inventory: &[i32], weight_index: usize) -> f32 {
        self.config.fuzzy_weight(inventory, weight_index)
    }
}

/// Convert a [`BotGoal`] from `ai_goal` into a [`MoveGoal`] for `ai_move`.
pub const fn bot_goal_to_move_goal(goal: &BotGoal) -> MoveGoal {
    MoveGoal {
        origin: goal.origin,
        area_num: goal.areanum,
        mins: goal.mins,
        maxs: goal.maxs,
        entity_num: goal.entitynum,
        flags: goal.flags,
    }
}

/// Error returned by [`BotLib`] lifecycle, loading, entity, and decision operations.
#[derive(Debug)]
pub enum BotLibError {
    /// Operation required [`BotLib::setup`] to be called first (`BLERR_LIBRARYNOTSETUP`).
    NotInitialized,
    /// Client slot index was outside `0..max_clients`.
    InvalidClientNumber {
        /// Requested client index.
        client: usize,
        /// Configured client capacity.
        max_clients: usize,
    },
    /// Entity index was outside `0..max_entities` (`BLERR_INVALIDENTITYNUMBER`).
    InvalidEntityNumber {
        /// Requested entity index.
        ent_num: usize,
        /// Configured entity capacity.
        max_entities: usize,
    },
    /// Operation required a loaded AAS map, but none is loaded (`BLERR_NOAASFILE`).
    MapNotLoaded,
    /// Failure loading or validating the map's `.aas` world.
    AasWorld(AasWorldError),
    /// Failure reading assets from `.pk3` archives.
    Asset(AssetError),
    /// Failure parsing the map's `.bsp` collision map.
    ClipMap(CmError),
    /// Failure updating or linking an AAS entity.
    Entity(EntityError),
    /// Failure inside the goal AI subsystem (`items.c` / goal handles).
    Goal(GoalError),
    /// Failure inside the movement AI subsystem.
    Move(MoveError),
    /// Failure inside the weapon AI subsystem (`weapons.c` / weapon handles).
    Weapon(WeaponError),
    /// Failure inside the chat AI subsystem (`syn.c`, `rnd.c`, `match.c`, `rchat.c`, `*_t.c`).
    Chat(ChatError),
    /// Failure loading a bot character profile (`*_c.c`).
    Character(CharacterError),
    /// Failure parsing a fuzzy weight configuration (`*_i.c`, `*_w.c`).
    Weight(WeightError),
    /// Failure inside the script precompiler.
    Precomp(PrecompError),
}

impl BotLibError {
    /// Map this error to the closest C `BLERR_*` status code from `code/botlib/botlib.h`.
    pub const fn blerr_code(&self) -> i32 {
        match self {
            Self::InvalidEntityNumber { .. } | Self::Entity(_) => BLERR_INVALIDENTITYNUMBER,
            Self::MapNotLoaded => BLERR_NOAASFILE,
            Self::AasWorld(AasWorldError::MissingAas { .. }) => BLERR_CANNOTOPENAASFILE,
            Self::AasWorld(_) => BLERR_CANNOTREADAASLUMP,
            Self::Goal(GoalError::Weight(_)) => BLERR_CANNOTLOADITEMWEIGHTS,
            Self::Goal(_) => BLERR_CANNOTLOADITEMCONFIG,
            Self::Weapon(_) => BLERR_CANNOTLOADWEAPONCONFIG,
            Self::Chat(_) => BLERR_CANNOTLOADICHAT,
            Self::Weight(_) => BLERR_CANNOTLOADWEAPONWEIGHTS,
            Self::NotInitialized
            | Self::InvalidClientNumber { .. }
            | Self::Asset(_)
            | Self::ClipMap(_)
            | Self::Move(_)
            | Self::Character(_)
            | Self::Precomp(_) => BLERR_LIBRARYNOTSETUP,
        }
    }
}

impl fmt::Display for BotLibError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInitialized => f.write_str("bot library used before being setup"),
            Self::InvalidClientNumber {
                client,
                max_clients,
            } => write!(
                f,
                "invalid client number {client}, expected [0, {max_clients})"
            ),
            Self::InvalidEntityNumber {
                ent_num,
                max_entities,
            } => write!(
                f,
                "invalid entity number {ent_num}, expected [0, {max_entities})"
            ),
            Self::MapNotLoaded => f.write_str("no AAS map loaded"),
            Self::AasWorld(err) => write!(f, "AAS world error: {err}"),
            Self::Asset(err) => write!(f, "asset error: {err}"),
            Self::ClipMap(err) => write!(f, "BSP clipmap error: {err}"),
            Self::Entity(err) => write!(f, "AAS entity error: {err}"),
            Self::Goal(err) => write!(f, "goal AI error: {err}"),
            Self::Move(err) => write!(f, "move AI error: {err}"),
            Self::Weapon(err) => write!(f, "weapon AI error: {err}"),
            Self::Chat(err) => write!(f, "chat AI error: {err}"),
            Self::Character(err) => write!(f, "character profile error: {err}"),
            Self::Weight(err) => write!(f, "weight config error: {err}"),
            Self::Precomp(err) => write!(f, "precompiler error: {err}"),
        }
    }
}

impl std::error::Error for BotLibError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::AasWorld(err) => Some(err),
            Self::Asset(err) => Some(err),
            Self::ClipMap(err) => Some(err),
            Self::Entity(err) => Some(err),
            Self::Goal(err) => Some(err),
            Self::Move(err) => Some(err),
            Self::Weapon(err) => Some(err),
            Self::Chat(err) => Some(err),
            Self::Character(err) => Some(err),
            Self::Weight(err) => Some(err),
            Self::Precomp(err) => Some(err),
            Self::NotInitialized
            | Self::InvalidClientNumber { .. }
            | Self::InvalidEntityNumber { .. }
            | Self::MapNotLoaded => None,
        }
    }
}

impl From<AasWorldError> for BotLibError {
    fn from(err: AasWorldError) -> Self {
        Self::AasWorld(err)
    }
}

impl From<AssetError> for BotLibError {
    fn from(err: AssetError) -> Self {
        Self::Asset(err)
    }
}

impl From<CmError> for BotLibError {
    fn from(err: CmError) -> Self {
        Self::ClipMap(err)
    }
}

impl From<EntityError> for BotLibError {
    fn from(err: EntityError) -> Self {
        Self::Entity(err)
    }
}

impl From<GoalError> for BotLibError {
    fn from(err: GoalError) -> Self {
        Self::Goal(err)
    }
}

impl From<MoveError> for BotLibError {
    fn from(err: MoveError) -> Self {
        Self::Move(err)
    }
}

impl From<WeaponError> for BotLibError {
    fn from(err: WeaponError) -> Self {
        Self::Weapon(err)
    }
}

impl From<ChatError> for BotLibError {
    fn from(err: ChatError) -> Self {
        Self::Chat(err)
    }
}

impl From<CharacterError> for BotLibError {
    fn from(err: CharacterError) -> Self {
        Self::Character(err)
    }
}

impl From<WeightError> for BotLibError {
    fn from(err: WeightError) -> Self {
        Self::Weight(err)
    }
}

impl From<PrecompError> for BotLibError {
    fn from(err: PrecompError) -> Self {
        Self::Precomp(err)
    }
}

// =========================================================================
// High-level bot decision pipeline types
// =========================================================================

/// Input snapshot for one bot AI decision tick in [`BotLib::step_bot_decision`].
#[derive(Clone, Copy, Debug)]
pub struct BotDecisionInput<'a> {
    /// Bot client slot index (`0..max_clients`).
    pub client: usize,
    /// Allocated goal state handle for this bot.
    pub goal_state: GoalStateHandle,
    /// Allocated movement state handle for this bot.
    pub move_state: MoveStateHandle,
    /// Optional weapon state handle used to pick the best fight weapon.
    pub weapon_state: Option<WeaponStateHandle>,
    /// Per-frame physical movement state snapshot (`bot_initmove_t`).
    pub init_move: BotInitMove,
    /// Bot inventory slice indexed by `INVENTORY_*` from `botfiles/inv.h`.
    pub inventory: &'a [i32],
    /// Allowed AAS travel flags (`TFL_*`, e.g. `TFL_DEFAULT`).
    pub travel_flags: i32,
    /// Server command timestamp in milliseconds written to [`UserCmd::server_time`].
    pub server_time: i32,
    /// Delta / reference view angles in degrees subtracted when encoding [`UserCmd::angles`].
    pub prev_angles: [f32; 3],
}

/// Output produced by one bot AI decision tick in [`BotLib::step_bot_decision`].
#[derive(Clone, Debug, PartialEq)]
pub struct BotDecisionResult {
    /// Active top goal pursued during this tick, if any.
    pub goal: Option<BotGoal>,
    /// Detailed result from [`BotMoveAi::move_to_goal_with_env`].
    pub move_result: BotMoveResult,
    /// Weapon chosen by [`WeaponAi::choose_best_fight_weapon`], if a weapon state was provided.
    pub selected_weapon: Option<i32>,
    /// Elementary action input snapshot captured via [`ElementaryActions::ea_get_input`].
    pub bot_input: BotInput,
    /// Encoded Quake III Arena [`UserCmd`] produced via [`bot_input_to_usercmd`].
    pub user_cmd: UserCmd,
    /// Client console commands drained from [`ElementaryActions`] for this tick.
    pub commands: Vec<EaClientCommand>,
}

// =========================================================================
// Unified BotLib Facade (`code/botlib/be_interface.c`)
// =========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BotLibState {
    Uninitialized,
    Initialized,
}

#[derive(Debug)]
struct BotLibMoveEnv<'a> {
    clip_map: Option<&'a ClipMap>,
    entities: &'a AasEntityManager,
}

impl MoveEnvironment for BotLibMoveEnv<'_> {
    fn bsp_trace(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        pass_ent: i32,
        content_mask: i32,
    ) -> Option<BspTrace> {
        let cm = self.clip_map?;
        ClipMapMoveEnv::new(cm).bsp_trace(start, end, mins, maxs, pass_ent, content_mask)
    }

    fn entity_model_index(&self, ent: i32) -> i32 {
        usize::try_from(ent)
            .ok()
            .map_or(0, |idx| self.entities.entity_model_index(idx))
    }

    fn bsp_model_bounds(&self, model_num: i32) -> Option<([f32; 3], [f32; 3])> {
        let cm = self.clip_map?;
        ClipMapMoveEnv::new(cm).bsp_model_bounds(model_num)
    }

    fn origin_of_mover(&self, model_num: i32) -> Option<[f32; 3]> {
        self.entities.origin_of_mover_with_model_num(model_num)
    }

    fn has_active_grapple_missile(
        &self,
        entity_type_missile: i32,
        weapon_index_grapple: i32,
    ) -> bool {
        let mut next = self.entities.next_entity(0);
        while let Some(ent) = next {
            next = self.entities.next_entity(ent);
            if let Some(info) = self.entities.entity_info(ent)
                && info.entity_type == entity_type_missile
                && info.weapon == weapon_index_grapple
            {
                return true;
            }
        }
        false
    }

    fn point_contents(&self, world: &AasWorld, point: [f32; 3]) -> i32 {
        match self.clip_map {
            Some(cm) => cm.point_contents(point, 0),
            None => aas_point_contents(world, point),
        }
    }

    fn clip_map(&self) -> Option<&ClipMap> {
        self.clip_map
    }
}

/// Unified Quake III Arena `BotLib` facade (`code/botlib/be_interface.c`).
///
/// Owns all ported botlib subsystems: library variables ([`LibVarStore`]),
/// optional loaded [`AasWorld`] and [`ClipMap`], persisted routing area states
/// and [`AlternativeRouting`], [`AasEntityManager`], [`GoalAi`], [`BotMoveAi`],
/// [`WeaponAi`], [`BotChatAi`], [`ElementaryActions`], and simulation time.
#[derive(Debug)]
pub struct BotLib {
    state: BotLibState,
    max_clients: usize,
    max_entities: usize,
    libvars: LibVarStore,
    aas_world: Option<AasWorld>,
    clip_map: Option<ClipMap>,
    routing_area_states: Vec<RoutingAreaState>,
    alt_routing: AlternativeRouting,
    entity_manager: AasEntityManager,
    goal_ai: GoalAi,
    move_ai: BotMoveAi,
    weapon_ai: WeaponAi,
    chat_ai: BotChatAi,
    ea: ElementaryActions,
    bot_time: f32,
}

impl Default for BotLib {
    fn default() -> Self {
        Self::new()
    }
}

impl BotLib {
    /// Construct an uninitialized [`BotLib`] instance.
    ///
    /// Call [`Self::setup`] before invoking frame, map, entity, or bot decision methods.
    pub fn new() -> Self {
        Self {
            state: BotLibState::Uninitialized,
            max_clients: MAX_BOT_CLIENTS,
            max_entities: DEFAULT_MAX_ENTITIES,
            libvars: LibVarStore::new(),
            aas_world: None,
            clip_map: None,
            routing_area_states: Vec::new(),
            alt_routing: AlternativeRouting::default(),
            entity_manager: AasEntityManager::new(DEFAULT_MAX_ENTITIES, 0),
            goal_ai: GoalAi::new(),
            move_ai: BotMoveAi::new(),
            weapon_ai: WeaponAi::new(),
            chat_ai: BotChatAi::new(ChatEngine::new()),
            ea: ElementaryActions::new(),
            bot_time: 0.0,
        }
    }

    /// Initialize all botlib subsystems (`Export_BotLibSetup` in `be_interface.c`).
    ///
    /// Reads `maxclients` (clamped to `1..=MAX_BOT_CLIENTS`) and `maxentities`
    /// from [`Self::libvars`], configures [`BotMoveAi`] from libvars, and marks
    /// the library ready for frame and map operations.
    ///
    /// # Errors
    ///
    /// Currently infallible and returns `Ok(())`; returns [`Result`] for API
    /// symmetry with `Export_BotLibSetup`.
    pub fn setup(&mut self) -> Result<(), BotLibError> {
        let max_clients_raw = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"maxclients", b"64"),
            1,
            MAX_BOT_CLIENTS,
        );
        let max_entities_raw = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"maxentities", b"1024"),
            1,
            DEFAULT_MAX_ENTITIES * 4,
        );

        self.max_clients = max_clients_raw;
        self.max_entities = max_entities_raw;
        self.aas_world = None;
        self.clip_map = None;
        self.routing_area_states.clear();
        self.alt_routing.shutdown();
        self.entity_manager = AasEntityManager::new(self.max_entities, 0);
        self.goal_ai = GoalAi::new();
        self.move_ai = BotMoveAi::from_libvars(&mut self.libvars);
        self.weapon_ai = WeaponAi::new();
        self.chat_ai = BotChatAi::new(ChatEngine::new());
        self.ea = ElementaryActions::with_max_clients(self.max_clients);
        self.bot_time = 0.0;
        self.state = BotLibState::Initialized;
        Ok(())
    }

    /// Shut down all botlib subsystems, unload the active map, and clear libvars
    /// (`Export_BotLibShutdown` in `be_interface.c`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] if [`Self::setup`] has not been called
    /// or [`Self::shutdown`] was already invoked.
    pub fn shutdown(&mut self) -> Result<(), BotLibError> {
        self.require_initialized()?;
        self.chat_ai.shutdown();
        self.move_ai.shutdown();
        self.goal_ai.shutdown();
        self.weapon_ai.shutdown();
        self.alt_routing.shutdown();
        self.aas_world = None;
        self.clip_map = None;
        self.routing_area_states.clear();
        self.entity_manager = AasEntityManager::new(self.max_entities, 0);
        self.ea.clear_all();
        self.libvars.clear();
        self.bot_time = 0.0;
        self.state = BotLibState::Uninitialized;
        Ok(())
    }

    /// Return `true` when [`Self::setup`] has completed and [`Self::shutdown`] has not been called.
    pub const fn is_initialized(&self) -> bool {
        matches!(self.state, BotLibState::Initialized)
    }

    /// Return `true` when an [`AasWorld`] map is currently loaded.
    pub const fn is_map_loaded(&self) -> bool {
        self.aas_world.is_some()
    }

    /// Begin a new botlib simulation frame at `time` seconds (`Export_BotLibStartFrame` / `AAS_StartFrame`).
    ///
    /// Updates [`Self::bot_time`] and [`BotMoveAi::time`], unlinks entities that were not
    /// refreshed during the previous frame, and invalidates all entity slots for the new frame.
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] if the library is not set up.
    pub fn start_frame(&mut self, time: f32) -> Result<(), BotLibError> {
        self.require_initialized()?;
        self.bot_time = time;
        self.move_ai.set_time(time);
        self.entity_manager.unlink_invalid_entities();
        self.entity_manager.invalidate_entities();
        Ok(())
    }

    /// Load a map's `.aas` navigation mesh, `.bsp` collision map, and bot script tables
    /// (`items.c`, `weapons.c`, `syn.c`, `rnd.c`, `match.c`, `rchat.c`) from `paks`
    /// (`Export_BotLibLoadMap`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] if [`Self::setup`] has not been called, or
    /// propagates AAS, BSP, asset, goal, weapon, or chat loading errors.
    pub fn load_map_from_pak(&mut self, map_name: &str, paks: &PakSet) -> Result<(), BotLibError> {
        self.require_initialized()?;

        let world = AasWorld::load_map_from_pak(paks, map_name, MapChecksumMode::VerifyAgainstBsp)?;
        let bsp_bytes = paks.load_bsp(map_name)?;
        let clip_map = ClipMap::load(&bsp_bytes)?;

        // Verify routing initialization on the loaded world.
        let _initial_routing = AasRouting::new(&world);

        let item_config_name = self.libvar_string_or("itemconfig", DEFAULT_ITEM_CONFIG);
        let weapon_config_name = self.libvar_string_or("weaponconfig", DEFAULT_WEAPON_CONFIG);
        let syn_file = self.libvar_string_or("synfile", DEFAULT_SYN_FILE);
        let rnd_file = self.libvar_string_or("rndfile", DEFAULT_RND_FILE);
        let match_file = self.libvar_string_or("matchfile", DEFAULT_MATCH_FILE);
        let no_chat = f32_to_i32_trunc(self.libvars.lib_var_value(b"nochat", b"0")) != 0;
        let rchat_file = (!no_chat).then_some(DEFAULT_RCHAT_FILE);

        let max_iteminfo = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"max_iteminfo", b"256"),
            1,
            MAX_ITEMINFO * 4,
        );
        let max_levelitems = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"max_levelitems", b"256"),
            1,
            MAX_LEVELITEMS * 4,
        );
        let gametype = f32_to_i32_trunc(self.libvars.lib_var_value(b"ai_gametype", b"0"));
        let dropped_weight = self.libvars.lib_var_value(b"droppedweight", b"1000");

        let max_weaponinfo = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"max_weaponinfo", b"32"),
            1,
            DEFAULT_MAX_WEAPONINFO * 4,
        );
        let max_projectileinfo = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"max_projectileinfo", b"32"),
            1,
            DEFAULT_MAX_PROJECTILEINFO * 4,
        );

        let item_loader = preload_precomp_closure(paks, &[item_config_name.as_str()])?;
        let item_config =
            ItemConfig::load_with_max_items(&item_config_name, max_iteminfo, item_loader)?;

        let weapon_loader = preload_precomp_closure(paks, &[weapon_config_name.as_str()])?;
        let weapon_limits = WeaponConfigLimits::new(max_weaponinfo, max_projectileinfo);
        let weapon_config =
            WeaponConfig::load_with_limits(&weapon_config_name, weapon_limits, weapon_loader)?;

        let mut chat_roots: Vec<&str> = vec![&syn_file, &rnd_file, &match_file];
        if let Some(rc) = rchat_file {
            chat_roots.push(rc);
        }
        let chat_loader = preload_precomp_closure(paks, &chat_roots)?;
        let chat_engine = ChatEngine::setup_with_files(
            &syn_file,
            &rnd_file,
            &match_file,
            rchat_file,
            chat_loader,
        )?;

        self.goal_ai.set_config(item_config);
        self.goal_ai.set_max_levelitems(max_levelitems);
        self.goal_ai
            .set_gametype(if gametype == 0 { GT_FFA } else { gametype });
        self.goal_ai.set_dropped_weight(if dropped_weight == 0.0 {
            DEFAULT_DROPPED_WEIGHT
        } else {
            dropped_weight
        });
        self.goal_ai
            .init_level_items(&clip_map.entity_string, &world, Some(&clip_map));

        *self.move_ai.config_mut() = BotMoveConfig::from_libvars(&mut self.libvars);
        *self.move_ai.aas_settings_mut() = AasMoveSettings::from_libvars(&mut self.libvars);
        self.move_ai
            .set_brush_model_types_from_entity_string(&clip_map.entity_string);

        self.weapon_ai.set_config(weapon_config);
        self.chat_ai.engine = chat_engine;

        self.install_world_state(world, Some(clip_map));
        Ok(())
    }

    /// Install an already-built [`AasWorld`] and optional [`ClipMap`] directly.
    ///
    /// Useful for synthetic worlds and headless unit tests without `.pk3` archives.
    /// If `clip_map` is `Some`, initializes level items (when an [`ItemConfig`] is
    /// installed) and brush model classifications from `clip_map.entity_string`.
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] if [`Self::setup`] has not been called.
    pub fn load_world(
        &mut self,
        world: AasWorld,
        clip_map: Option<ClipMap>,
    ) -> Result<(), BotLibError> {
        self.require_initialized()?;
        let _initial_routing = AasRouting::new(&world);
        if let Some(cm) = clip_map.as_ref() {
            if self.goal_ai.config().is_some() {
                self.goal_ai
                    .init_level_items(&cm.entity_string, &world, Some(cm));
            }
            self.move_ai
                .set_brush_model_types_from_entity_string(&cm.entity_string);
        }
        self.install_world_state(world, clip_map);
        Ok(())
    }

    fn install_world_state(&mut self, world: AasWorld, clip_map: Option<ClipMap>) {
        let num_areas = world.num_areas();
        self.routing_area_states = vec![RoutingAreaState::Enabled; num_areas];
        self.alt_routing = AlternativeRouting::new(&world);
        self.entity_manager = AasEntityManager::new(self.max_entities, num_areas);
        self.aas_world = Some(world);
        self.clip_map = clip_map;
    }

    // ---------------------------------------------------------------------
    // Library variable helpers (`Export_BotLibVarSet` / `Export_BotLibVarGet`)
    // ---------------------------------------------------------------------

    /// Set a botlib variable (`Export_BotLibVarSet`).
    pub fn var_set(&mut self, name: &str, value: &str) {
        self.libvars.set(name.as_bytes(), value.as_bytes());
    }

    /// Read a botlib variable as a UTF-8 string (`Export_BotLibVarGet`).
    pub fn var_get(&self, name: &str) -> String {
        String::from_utf8_lossy(&self.libvars.get_string(name.as_bytes())).into_owned()
    }

    /// Read a botlib variable's parsed numeric value (`LibVarGetValue`).
    pub fn var_get_value(&self, name: &str) -> f32 {
        self.libvars.get_value(name.as_bytes())
    }

    // ---------------------------------------------------------------------
    // Entity & routing helpers
    // ---------------------------------------------------------------------

    /// Update an AAS entity snapshot and relink it into the active world (`Export_BotLibUpdateEntity`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`], [`BotLibError::InvalidEntityNumber`],
    /// [`BotLibError::MapNotLoaded`], or [`BotLibError::Entity`].
    pub fn update_entity(
        &mut self,
        ent_num: usize,
        state: &BotEntityState,
    ) -> Result<(), BotLibError> {
        self.require_initialized()?;
        if ent_num >= self.max_entities {
            return Err(BotLibError::InvalidEntityNumber {
                ent_num,
                max_entities: self.max_entities,
            });
        }
        let world = self.aas_world.as_ref().ok_or(BotLibError::MapNotLoaded)?;
        let clip_map = self.clip_map.as_ref();
        self.entity_manager.update_entity_with_bsp_bounds(
            world,
            ent_num,
            state,
            self.bot_time,
            |model_index, _angles| {
                clip_map
                    .and_then(|cm| {
                        usize::try_from(model_index)
                            .ok()
                            .and_then(|idx| cm.model_bounds(idx))
                    })
                    .unwrap_or((state.mins, state.maxs))
            },
        )?;
        Ok(())
    }

    /// Synchronize [`GoalAi`] level items against valid `ET_ITEM` entities (`BotUpdateEntityItems`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] or [`BotLibError::MapNotLoaded`].
    pub fn update_entity_items(&mut self) -> Result<(), BotLibError> {
        self.require_initialized()?;
        let world = self.aas_world.as_ref().ok_or(BotLibError::MapNotLoaded)?;
        self.goal_ai
            .update_entity_items(world, &self.entity_manager, self.bot_time);
        Ok(())
    }

    /// Enable or disable an AAS area for routing and return its previous state (`AAS_EnableRoutingArea`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] or [`BotLibError::MapNotLoaded`].
    pub fn enable_routing_area(
        &mut self,
        area: AreaId,
        state: RoutingAreaState,
    ) -> Result<RoutingAreaState, BotLibError> {
        self.require_initialized()?;
        if self.aas_world.is_none() {
            return Err(BotLibError::MapNotLoaded);
        }
        let Some(slot) = self.routing_area_states.get_mut(area.index()) else {
            return Ok(RoutingAreaState::Disabled);
        };
        let previous = *slot;
        *slot = state;
        Ok(previous)
    }

    /// Query the persisted routing state of `area`, or `None` if no map is loaded or `area` is out of range.
    pub fn routing_area_state(&self, area: AreaId) -> Option<RoutingAreaState> {
        self.routing_area_states.get(area.index()).copied()
    }

    /// Construct an [`AasRouting`] engine borrowing the loaded [`AasWorld`] with any
    /// [`Self::enable_routing_area`] overrides applied.
    pub fn routing(&self) -> Option<AasRouting<'_>> {
        let world = self.aas_world.as_ref()?;
        Some(build_routing(world, &self.routing_area_states))
    }

    /// Compute AAS travel time (in hundredths of a second) from `area`/`origin` to `goal_area`
    /// (`AAS_AreaTravelTimeToGoalArea`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`] or [`BotLibError::MapNotLoaded`].
    pub fn area_travel_time_to_goal_area(
        &self,
        area: AreaId,
        origin: [f32; 3],
        goal_area: AreaId,
        travel_flags: i32,
    ) -> Result<i32, BotLibError> {
        self.require_initialized()?;
        let mut routing = self.routing().ok_or(BotLibError::MapNotLoaded)?;
        Ok(routing.area_travel_time_to_goal_area(area, origin, goal_area, travel_flags))
    }

    // ---------------------------------------------------------------------
    // Per-bot pak asset loaders
    // ---------------------------------------------------------------------

    /// Load a bot character profile (`botfiles/bots/*_c.c`) at `skill` from `paks` (`BotLoadCharacter`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`], [`BotLibError::Asset`], or [`BotLibError::Character`].
    pub fn load_character_from_pak(
        &self,
        charfile: &str,
        skill: f32,
        paks: &PakSet,
    ) -> Result<BotCharacter, BotLibError> {
        self.require_initialized()?;
        let loader = preload_precomp_closure(paks, &[charfile, DEFAULT_CHARACTER])?;
        Ok(load_character(charfile, skill, loader)?)
    }

    /// Load fuzzy item weights (`botfiles/bots/*_i.c`) from `paks` onto goal state `handle`
    /// (`BotLoadItemWeights`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`], [`BotLibError::Asset`], or [`BotLibError::Goal`].
    pub fn load_item_weights_from_pak(
        &mut self,
        handle: GoalStateHandle,
        filename: &str,
        paks: &PakSet,
    ) -> Result<(), BotLibError> {
        self.require_initialized()?;
        let loader = preload_precomp_closure(paks, &[filename])?;
        self.goal_ai.load_item_weights(handle, filename, loader)?;
        Ok(())
    }

    /// Load fuzzy weapon weights (`botfiles/bots/*_w.c`) from `paks` onto weapon state `handle`
    /// (`BotLoadWeaponWeights`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`], [`BotLibError::Asset`], [`BotLibError::Weight`],
    /// or [`BotLibError::Weapon`].
    pub fn load_weapon_weights_from_pak(
        &mut self,
        handle: WeaponStateHandle,
        filename: &str,
        paks: &PakSet,
    ) -> Result<(), BotLibError> {
        self.require_initialized()?;
        let loader = preload_precomp_closure(paks, &[filename])?;
        let weights = read_weight_config(filename, loader)?;
        self.weapon_ai
            .set_weapon_weights(handle, Box::new(FuzzyWeaponWeights::new(weights)))?;
        Ok(())
    }

    /// Load a bot chat file (`botfiles/bots/*_t.c`) from `paks` onto chat state `handle`
    /// (`BotLoadChatFile`).
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`], [`BotLibError::Asset`], or [`BotLibError::Chat`].
    pub fn load_chat_file_from_pak(
        &mut self,
        handle: ChatStateHandle,
        chatfile: &str,
        chatname: &str,
        paks: &PakSet,
    ) -> Result<(), BotLibError> {
        self.require_initialized()?;
        let loader = preload_precomp_closure(paks, &[chatfile])?;
        let state = self.chat_ai.state_mut(handle)?;
        state.load_chat_file(chatfile, chatname, loader)?;
        Ok(())
    }

    // ---------------------------------------------------------------------
    // High-level bot decision pipeline
    // ---------------------------------------------------------------------

    /// Drive a single bot client through goal selection (`GoalAi::choose_ltg_item`),
    /// movement planning (`BotMoveAi::move_to_goal_with_env`), weapon selection,
    /// elementary action recording ([`ElementaryActions`]), and [`UserCmd`] encoding.
    ///
    /// Resets transient per-frame [`ElementaryActions`] state for `input.client` at the end
    /// of the step so consecutive ticks maintain [`ACTION_JUMPEDLASTFRAME`] correctly.
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError::NotInitialized`], [`BotLibError::InvalidClientNumber`],
    /// [`BotLibError::MapNotLoaded`], or [`BotLibError::Move`] if `input.move_state` is invalid.
    pub fn step_bot_decision(
        &mut self,
        input: &BotDecisionInput<'_>,
    ) -> Result<BotDecisionResult, BotLibError> {
        self.require_initialized()?;
        self.require_valid_client(input.client)?;

        let world = self.aas_world.as_ref().ok_or(BotLibError::MapNotLoaded)?;
        let mut routing = build_routing(world, &self.routing_area_states);
        let env = BotLibMoveEnv {
            clip_map: self.clip_map.as_ref(),
            entities: &self.entity_manager,
        };

        execute_bot_decision(
            world,
            &mut routing,
            &env,
            &mut self.goal_ai,
            &mut self.move_ai,
            &self.weapon_ai,
            &mut self.ea,
            self.bot_time,
            input,
        )
    }

    /// Drive a batch of bots for the current frame while reusing one [`AasRouting`] cache
    /// across all entries in `inputs`.
    ///
    /// # Errors
    ///
    /// Returns [`BotLibError`] on the first invalid or failing bot decision in `inputs`.
    pub fn step_bot_decisions(
        &mut self,
        inputs: &[BotDecisionInput<'_>],
    ) -> Result<Vec<BotDecisionResult>, BotLibError> {
        self.require_initialized()?;
        for input in inputs {
            self.require_valid_client(input.client)?;
        }

        let world = self.aas_world.as_ref().ok_or(BotLibError::MapNotLoaded)?;
        let mut routing = build_routing(world, &self.routing_area_states);
        let env = BotLibMoveEnv {
            clip_map: self.clip_map.as_ref(),
            entities: &self.entity_manager,
        };

        let mut results = Vec::with_capacity(inputs.len());
        for input in inputs {
            let result = execute_bot_decision(
                world,
                &mut routing,
                &env,
                &mut self.goal_ai,
                &mut self.move_ai,
                &self.weapon_ai,
                &mut self.ea,
                self.bot_time,
                input,
            )?;
            results.push(result);
        }
        Ok(results)
    }

    // ---------------------------------------------------------------------
    // Subsystem accessors
    // ---------------------------------------------------------------------

    /// Configured client slot capacity.
    pub const fn max_clients(&self) -> usize {
        self.max_clients
    }

    /// Configured entity slot capacity.
    pub const fn max_entities(&self) -> usize {
        self.max_entities
    }

    /// Current botlib frame timestamp in seconds (`AAS_Time`).
    pub const fn bot_time(&self) -> f32 {
        self.bot_time
    }

    /// Borrow the library variable store.
    pub const fn libvars(&self) -> &LibVarStore {
        &self.libvars
    }

    /// Mutably borrow the library variable store.
    pub const fn libvars_mut(&mut self) -> &mut LibVarStore {
        &mut self.libvars
    }

    /// Borrow the loaded [`AasWorld`], if any.
    pub const fn aas_world(&self) -> Option<&AasWorld> {
        self.aas_world.as_ref()
    }

    /// Borrow the loaded BSP [`ClipMap`], if any.
    pub const fn clip_map(&self) -> Option<&ClipMap> {
        self.clip_map.as_ref()
    }

    /// Borrow the [`AlternativeRouting`] scratch state.
    pub const fn alt_routing(&self) -> &AlternativeRouting {
        &self.alt_routing
    }

    /// Mutably borrow the [`AlternativeRouting`] scratch state.
    pub const fn alt_routing_mut(&mut self) -> &mut AlternativeRouting {
        &mut self.alt_routing
    }

    /// Borrow the [`AasEntityManager`].
    pub const fn entity_manager(&self) -> &AasEntityManager {
        &self.entity_manager
    }

    /// Mutably borrow the [`AasEntityManager`].
    pub const fn entity_manager_mut(&mut self) -> &mut AasEntityManager {
        &mut self.entity_manager
    }

    /// Borrow the [`GoalAi`] subsystem.
    pub const fn goal_ai(&self) -> &GoalAi {
        &self.goal_ai
    }

    /// Mutably borrow the [`GoalAi`] subsystem.
    pub const fn goal_ai_mut(&mut self) -> &mut GoalAi {
        &mut self.goal_ai
    }

    /// Borrow the [`BotMoveAi`] subsystem.
    pub const fn move_ai(&self) -> &BotMoveAi {
        &self.move_ai
    }

    /// Mutably borrow the [`BotMoveAi`] subsystem.
    pub const fn move_ai_mut(&mut self) -> &mut BotMoveAi {
        &mut self.move_ai
    }

    /// Borrow the [`WeaponAi`] subsystem.
    pub const fn weapon_ai(&self) -> &WeaponAi {
        &self.weapon_ai
    }

    /// Mutably borrow the [`WeaponAi`] subsystem.
    pub const fn weapon_ai_mut(&mut self) -> &mut WeaponAi {
        &mut self.weapon_ai
    }

    /// Borrow the [`BotChatAi`] subsystem.
    pub const fn chat_ai(&self) -> &BotChatAi {
        &self.chat_ai
    }

    /// Mutably borrow the [`BotChatAi`] subsystem.
    pub const fn chat_ai_mut(&mut self) -> &mut BotChatAi {
        &mut self.chat_ai
    }

    /// Borrow the [`ElementaryActions`] controller.
    pub const fn ea(&self) -> &ElementaryActions {
        &self.ea
    }

    /// Mutably borrow the [`ElementaryActions`] controller.
    pub const fn ea_mut(&mut self) -> &mut ElementaryActions {
        &mut self.ea
    }

    fn require_initialized(&self) -> Result<(), BotLibError> {
        if self.is_initialized() {
            Ok(())
        } else {
            Err(BotLibError::NotInitialized)
        }
    }

    fn require_valid_client(&self, client: usize) -> Result<(), BotLibError> {
        if client < self.max_clients {
            Ok(())
        } else {
            Err(BotLibError::InvalidClientNumber {
                client,
                max_clients: self.max_clients,
            })
        }
    }

    fn libvar_string_or(&mut self, name: &str, default: &str) -> String {
        let bytes = self
            .libvars
            .lib_var_string(name.as_bytes(), default.as_bytes());
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.is_empty() {
            default.to_string()
        } else {
            text
        }
    }
}

// =========================================================================
// Internal helpers
// =========================================================================

fn build_routing<'a>(world: &'a AasWorld, area_states: &[RoutingAreaState]) -> AasRouting<'a> {
    let mut routing = AasRouting::new(world);
    for (idx, &state) in area_states.iter().enumerate().skip(1) {
        if state == RoutingAreaState::Disabled
            && let Some(area) = AreaId::from_usize(idx)
        {
            let _ = routing.enable_routing_area(area, RoutingAreaState::Disabled);
        }
    }
    routing
}

#[expect(
    clippy::too_many_arguments,
    reason = "disjoint-field helper coordinating GoalAi, BotMoveAi, WeaponAi, and ElementaryActions"
)]
fn execute_bot_decision(
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    env: &dyn MoveEnvironment,
    goal_ai: &mut GoalAi,
    move_ai: &mut BotMoveAi,
    weapon_ai: &WeaponAi,
    ea: &mut ElementaryActions,
    bot_time: f32,
    input: &BotDecisionInput<'_>,
) -> Result<BotDecisionResult, BotLibError> {
    if let Some(top) = goal_ai.get_top_goal(input.goal_state)
        && touching_goal(input.init_move.origin, &top)
    {
        let _ = goal_ai.pop_goal(input.goal_state);
    }

    if goal_ai.get_top_goal(input.goal_state).is_none() {
        let _ = goal_ai.choose_ltg_item(
            input.goal_state,
            world,
            routing,
            input.init_move.origin,
            input.inventory,
            input.travel_flags,
            bot_time,
        );
    }

    let active_goal = goal_ai.get_top_goal(input.goal_state);
    let move_goal = active_goal.as_ref().map(bot_goal_to_move_goal);

    move_ai.init_move_state(input.move_state, &input.init_move)?;
    let move_result = move_ai.move_to_goal_with_env(
        input.move_state,
        world,
        routing,
        env,
        move_goal.as_ref(),
        input.travel_flags,
    );

    let desired_view = resolve_decision_view_angles(&move_result, input.init_move.view_angles);
    ea.ea_view(input.client, desired_view);
    ea.apply_move_actions(input.client, &move_result.actions);

    let selected_weapon = input
        .weapon_state
        .map(|ws| weapon_ai.choose_best_fight_weapon(ws, input.inventory))
        .filter(|&w| w > 0);
    if let Some(weapon) = selected_weapon
        && move_result.actions.weapon.is_none()
    {
        ea.ea_select_weapon(input.client, weapon);
    }

    let bot_input = ea.ea_get_input(input.client, input.init_move.think_time);
    let user_cmd = bot_input_to_usercmd(&bot_input, input.server_time, input.prev_angles);
    let commands = ea.drain_commands(input.client);
    ea.ea_reset_input(input.client);

    Ok(BotDecisionResult {
        goal: active_goal,
        move_result,
        selected_weapon,
        bot_input,
        user_cmd,
        commands,
    })
}

fn resolve_decision_view_angles(move_result: &BotMoveResult, fallback: [f32; 3]) -> [f32; 3] {
    let uses_movement_view = (move_result.flags
        & (MOVERESULT_MOVEMENTVIEW | MOVERESULT_MOVEMENTVIEWSET | MOVERESULT_SWIMVIEW))
        != 0;
    if uses_movement_view {
        return move_result.ideal_viewangles;
    }
    if vector_length(&move_result.move_dir) > MIN_VIEW_DIR_LENGTH {
        return vectoangles(&move_result.move_dir);
    }
    fallback
}

/// Preload `roots` and all transitively `#include`d files from `paks` into an
/// in-memory `'static` lookup closure suitable for `Precompiler::set_loader`.
fn preload_precomp_closure(
    paks: &PakSet,
    roots: &[&str],
) -> Result<impl FnMut(&str) -> Option<Vec<u8>> + 'static, BotLibError> {
    let mut cache: HashMap<String, Vec<u8>> = HashMap::new();
    let mut queue: VecDeque<String> = roots.iter().map(|&r| normalize_pak_path(r)).collect();

    while let Some(raw_path) = queue.pop_front() {
        let key = raw_path.to_ascii_lowercase();
        if cache.contains_key(&key) {
            continue;
        }
        let Some((resolved_key, bytes)) = read_botfile_from_pak(paks, &raw_path)? else {
            continue;
        };
        let parent_dir = Path::new(&resolved_key)
            .parent()
            .and_then(Path::to_str)
            .unwrap_or_default()
            .to_string();

        for inc in scan_includes(&bytes) {
            let norm_inc = normalize_pak_path(&inc);
            if !parent_dir.is_empty() && !norm_inc.starts_with("botfiles/") {
                let sibling = format!("{parent_dir}/{norm_inc}");
                if !cache.contains_key(&sibling.to_ascii_lowercase()) {
                    queue.push_back(sibling);
                }
            }
            if !cache.contains_key(&norm_inc.to_ascii_lowercase()) {
                queue.push_back(norm_inc);
            }
        }

        cache.insert(key, bytes.clone());
        cache.insert(resolved_key.to_ascii_lowercase(), bytes);
    }

    Ok(move |path: &str| {
        let norm = normalize_pak_path(path).to_ascii_lowercase();
        if let Some(bytes) = cache.get(&norm) {
            return Some(bytes.clone());
        }
        if !norm.starts_with("botfiles/") {
            let with_base = format!("{BOTFILES_BASE_FOLDER}/{norm}");
            if let Some(bytes) = cache.get(&with_base) {
                return Some(bytes.clone());
            }
        }
        if let Some(stripped) = norm.strip_prefix("botfiles/")
            && let Some(bytes) = cache.get(stripped)
        {
            return Some(bytes.clone());
        }
        None
    })
}

fn read_botfile_from_pak(
    paks: &PakSet,
    raw_path: &str,
) -> Result<Option<(String, Vec<u8>)>, AssetError> {
    let norm = normalize_pak_path(raw_path);
    if let Some(bytes) = paks.read_file(&norm)? {
        return Ok(Some((norm, bytes)));
    }
    if !norm.starts_with("botfiles/") {
        let with_base = format!("{BOTFILES_BASE_FOLDER}/{norm}");
        if let Some(bytes) = paks.read_file(&with_base)? {
            return Ok(Some((with_base, bytes)));
        }
    }
    if let Some(stripped) = norm.strip_prefix("botfiles/")
        && let Some(bytes) = paks.read_file(stripped)?
    {
        return Ok(Some((stripped.to_string(), bytes)));
    }
    Ok(None)
}

fn normalize_pak_path(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_string()
}

fn scan_includes(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut includes = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(after_hash) = trimmed.strip_prefix('#') else {
            continue;
        };
        let after_ws = after_hash.trim_start();
        let Some(after_include) = after_ws.strip_prefix("include") else {
            continue;
        };
        let rest = after_include.trim_start();
        let extracted = if let Some(inner) = rest.strip_prefix('"') {
            inner.split('"').next()
        } else if let Some(inner) = rest.strip_prefix('<') {
            inner.split('>').next()
        } else {
            None
        };
        if let Some(target) = extracted
            && !target.is_empty()
        {
            includes.push(target.to_string());
        }
    }
    includes
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C (int)libvar->value truncation for integer config variables"
)]
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value as i32
}

fn f32_to_usize_clamped(value: f32, min_val: usize, max_val: usize) -> usize {
    let truncated = f32_to_i32_trunc(value);
    if truncated <= 0 {
        return min_val;
    }
    usize::try_from(truncated)
        .unwrap_or(max_val)
        .clamp(min_val, max_val)
}
