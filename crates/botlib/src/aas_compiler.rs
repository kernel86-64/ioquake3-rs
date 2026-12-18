//! Quake III Arena `BotLib` elementary actions (`code/botlib/be_ea.c`) and
//! top-level `BotLib` lifecycle interface (`code/botlib/be_interface.c`).
//!
//! Provides:
//! - [`BotInput`], [`EaClientCommand`], [`ElementaryActions`], and
//!   [`bot_input_to_usercmd`] (`BotInputToUserCommand` in `code/game/ai_main.c`)
//!   for converting per-frame bot AI intent into Quake III Arena [`UserCmd`]
//!   wire commands.
//! - [`BotLibLifecycleState`], [`BotLibInterface`], and [`ConnectivityReport`]
//!   for managing `BotLib` setup, library variables, frame stepping, AAS map
//!   loading from raw bytes, entity updates, and BFS reachability connectivity
//!   audits over the loaded [`AasWorld`].

use std::collections::VecDeque;

use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::q_math::{angle_vectors, dot_product};

use crate::aas_entity::BotEntityState;
use crate::aas_file::AasFileError;
use crate::aas_world::{AasWorld, AasWorldError, AreaId, BspChecksumCheck};
use crate::botlib_api::BotLib;
use crate::libvar::LibVarSystem;

/// Top-level exported `BotLib` engine type wrapped by [`BotLibInterface`].
pub type BotlibExport = BotLib;

// =========================================================================
// BotLib API version, limits, and error codes (`code/botlib/botlib.h`)
// =========================================================================

/// `BotLib` exported interface version (`BOTLIB_API_VERSION`).
pub const BOTLIB_API_VERSION: i32 = 2;

/// Maximum number of concurrent bot client slots (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;

/// Maximum movement speed enforced by `EA_Move` (`MAX_USERMOVE` in `be_ea.c`).
pub const MAX_USERMOVE: f32 = 400.0;

/// Operation succeeded (`BLERR_NOERROR`).
pub const BLERR_NOERROR: i32 = 0;
/// Bot library was used before [`BotLibInterface::setup`] (`BLERR_LIBRARYNOTSETUP`).
pub const BLERR_LIBRARYNOTSETUP: i32 = 1;
/// Entity number is outside the configured entity table (`BLERR_INVALIDENTITYNUMBER`).
pub const BLERR_INVALIDENTITYNUMBER: i32 = 2;
/// No AAS map data was provided or loaded (`BLERR_NOAASFILE`).
pub const BLERR_NOAASFILE: i32 = 3;
/// AAS data could not be opened or had a truncated header (`BLERR_CANNOTOPENAASFILE`).
pub const BLERR_CANNOTOPENAASFILE: i32 = 4;
/// Incorrect AAS file magic identifier (`BLERR_WRONGAASFILEID`).
pub const BLERR_WRONGAASFILEID: i32 = 5;
/// Unsupported AAS file format version (`BLERR_WRONGAASFILEVERSION`).
pub const BLERR_WRONGAASFILEVERSION: i32 = 6;
/// Malformed or unreadable AAS lump or cross-reference (`BLERR_CANNOTREADAASLUMP`).
pub const BLERR_CANNOTREADAASLUMP: i32 = 7;

// =========================================================================
// Elementary Action flags (`ACTION_*` in `code/botlib/botlib.h`)
// =========================================================================

/// Elementary action flag: primary attack (`ACTION_ATTACK`).
pub const ACTION_ATTACK: u32 = 0x0000_0001;
/// Elementary action flag: use holdable item (`ACTION_USE`).
pub const ACTION_USE: u32 = 0x0000_0002;
/// Elementary action flag: respawn while dead (`ACTION_RESPAWN`).
pub const ACTION_RESPAWN: u32 = 0x0000_0008;
/// Elementary action flag: jump (`ACTION_JUMP`).
pub const ACTION_JUMP: u32 = 0x0000_0010;
/// Elementary action flag: swim or move upward (`ACTION_MOVEUP`).
pub const ACTION_MOVEUP: u32 = 0x0000_0020;
/// Elementary action flag: crouch (`ACTION_CROUCH`).
pub const ACTION_CROUCH: u32 = 0x0000_0080;
/// Elementary action flag: swim or move downward (`ACTION_MOVEDOWN`).
pub const ACTION_MOVEDOWN: u32 = 0x0000_0100;
/// Elementary action flag: full-speed forward movement (`ACTION_MOVEFORWARD`).
pub const ACTION_MOVEFORWARD: u32 = 0x0000_0200;
/// Elementary action flag: full-speed backward movement (`ACTION_MOVEBACK`).
pub const ACTION_MOVEBACK: u32 = 0x0000_0800;
/// Elementary action flag: full-speed strafe left (`ACTION_MOVELEFT`).
pub const ACTION_MOVELEFT: u32 = 0x0000_1000;
/// Elementary action flag: full-speed strafe right (`ACTION_MOVERIGHT`).
pub const ACTION_MOVERIGHT: u32 = 0x0000_2000;
/// Elementary action flag: jump deferred until usercmd synthesis (`ACTION_DELAYEDJUMP`).
pub const ACTION_DELAYEDJUMP: u32 = 0x0000_8000;
/// Elementary action flag: chat talk balloon (`ACTION_TALK`).
pub const ACTION_TALK: u32 = 0x0001_0000;
/// Elementary action flag: taunt / gesture (`ACTION_GESTURE`).
pub const ACTION_GESTURE: u32 = 0x0002_0000;
/// Elementary action flag: walk slowly (`ACTION_WALK`, `0x00080000` in `code/botlib/botlib.h`).
pub const ACTION_WALK: u32 = 0x0008_0000;
/// Elementary action flag: affirmative team gesture (`ACTION_AFFIRMATIVE`).
pub const ACTION_AFFIRMATIVE: u32 = 0x0010_0000;
/// Elementary action flag: negative team gesture (`ACTION_NEGATIVE`).
pub const ACTION_NEGATIVE: u32 = 0x0020_0000;
/// Elementary action flag: get-flag team gesture (`ACTION_GETFLAG`).
pub const ACTION_GETFLAG: u32 = 0x0080_0000;
/// Elementary action flag: guard-base team gesture (`ACTION_GUARDBASE`).
pub const ACTION_GUARDBASE: u32 = 0x0100_0000;
/// Elementary action flag: patrol team gesture (`ACTION_PATROL`).
pub const ACTION_PATROL: u32 = 0x0200_0000;
/// Elementary action flag: follow-me team gesture (`ACTION_FOLLOWME`).
pub const ACTION_FOLLOWME: u32 = 0x0800_0000;
/// Elementary action latch indicating the bot jumped on the previous frame (`ACTION_JUMPEDLASTFRAME`).
pub const ACTION_JUMPEDLASTFRAME: u32 = 0x1000_0000;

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
/// `UserCmd` button bit: walking speed modifier (`BUTTON_WALKING`).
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

// =========================================================================
// Elementary Actions (`code/botlib/be_ea.c`)
// =========================================================================

/// Per-frame bot elementary input snapshot (`bot_input_t` in `code/botlib/botlib.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotInput {
    /// Time elapsed since the last output in seconds (`thinktime`).
    pub thinktime: f32,
    /// Desired world-space movement direction (`dir`).
    pub dir: [f32; 3],
    /// Movement speed clamped to `[-MAX_USERMOVE, MAX_USERMOVE]` (`speed`).
    pub speed: f32,
    /// Desired view angles `[pitch, yaw, roll]` in degrees (`viewangles`).
    pub viewangles: [f32; 3],
    /// Bitmask of `ACTION_*` elementary action flags (`actionflags`).
    pub actionflags: u32,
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
    /// Render this command as the console string delivered to `BotClientCommand`.
    pub fn to_command_string(&self) -> String {
        match self {
            Self::Say(text) => format!("say {text}"),
            Self::SayTeam(text) => format!("say_team {text}"),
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
    /// Allocate per-client elementary action buffers for [`MAX_CLIENTS`] slots (`EA_Setup`).
    pub fn new() -> Self {
        Self::with_max_clients(MAX_CLIENTS)
    }

    /// Allocate per-client elementary action buffers for `max_clients` slots,
    /// clamped to `0..=MAX_CLIENTS`.
    pub fn with_max_clients(max_clients: usize) -> Self {
        let count = max_clients.min(MAX_CLIENTS);
        Self {
            inputs: vec![BotInput::default(); count],
            commands: vec![Vec::new(); count],
        }
    }

    /// Configured number of bot client slots.
    pub fn max_clients(&self) -> usize {
        self.inputs.len()
    }

    /// Reset all client input buffers and drop all queued client commands (`EA_Shutdown`).
    pub fn clear_all(&mut self) {
        for input in &mut self.inputs {
            *input = BotInput::default();
        }
        for queue in &mut self.commands {
            queue.clear();
        }
    }

    /// Queue a global chat message (`say <msg>`) for `client` (`EA_Say`).
    pub fn ea_say(&mut self, client: usize, text: &str) {
        if let Some(queue) = self.commands.get_mut(client) {
            queue.push(EaClientCommand::Say(text.to_string()));
        }
    }

    /// Queue a team chat message (`say_team <msg>`) for `client` (`EA_SayTeam`).
    pub fn ea_say_team(&mut self, client: usize, text: &str) {
        if let Some(queue) = self.commands.get_mut(client) {
            queue.push(EaClientCommand::SayTeam(text.to_string()));
        }
    }

    /// Queue a raw client console command for `client` (`EA_Command`).
    pub fn ea_command(&mut self, client: usize, command: &str) {
        if let Some(queue) = self.commands.get_mut(client) {
            queue.push(EaClientCommand::Command(command.to_string()));
        }
    }

    /// Raise an arbitrary `ACTION_*` bitmask on `client` (`EA_Action`).
    pub fn ea_action(&mut self, client: usize, action: u32) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.actionflags |= action;
        }
    }

    /// Raise [`ACTION_GESTURE`] for `client` (`EA_Gesture`).
    pub fn ea_gesture(&mut self, client: usize) {
        self.ea_action(client, ACTION_GESTURE);
    }

    /// Raise [`ACTION_TALK`] for `client` (`EA_Talk`).
    pub fn ea_talk(&mut self, client: usize) {
        self.ea_action(client, ACTION_TALK);
    }

    /// Raise [`ACTION_ATTACK`] for `client` (`EA_Attack`).
    pub fn ea_attack(&mut self, client: usize) {
        self.ea_action(client, ACTION_ATTACK);
    }

    /// Raise [`ACTION_USE`] for `client` (`EA_Use`).
    pub fn ea_use(&mut self, client: usize) {
        self.ea_action(client, ACTION_USE);
    }

    /// Raise [`ACTION_RESPAWN`] for `client` (`EA_Respawn`).
    pub fn ea_respawn(&mut self, client: usize) {
        self.ea_action(client, ACTION_RESPAWN);
    }

    /// Raise [`ACTION_WALK`] for `client` (`EA_Walk`).
    pub fn ea_walk(&mut self, client: usize) {
        self.ea_action(client, ACTION_WALK);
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

    /// Raise [`ACTION_CROUCH`] for `client` (`EA_Crouch`).
    pub fn ea_crouch(&mut self, client: usize) {
        self.ea_action(client, ACTION_CROUCH);
    }

    /// Request a jump on `client`, suppressed for one frame when
    /// [`ACTION_JUMPEDLASTFRAME`] is latched (`EA_Jump`).
    pub fn ea_jump(&mut self, client: usize) {
        if let Some(bi) = self.inputs.get_mut(client) {
            if (bi.actionflags & ACTION_JUMPEDLASTFRAME) != 0 {
                bi.actionflags &= !ACTION_JUMP;
            } else {
                bi.actionflags |= ACTION_JUMP;
            }
        }
    }

    /// Request a delayed jump on `client`, suppressed for one frame when
    /// [`ACTION_JUMPEDLASTFRAME`] is latched (`EA_DelayedJump`).
    pub fn ea_delayed_jump(&mut self, client: usize) {
        if let Some(bi) = self.inputs.get_mut(client) {
            if (bi.actionflags & ACTION_JUMPEDLASTFRAME) != 0 {
                bi.actionflags &= !ACTION_DELAYEDJUMP;
            } else {
                bi.actionflags |= ACTION_DELAYEDJUMP;
            }
        }
    }

    /// Select weapon index `weapon` for `client` (`EA_SelectWeapon`).
    pub fn ea_select_weapon(&mut self, client: usize, weapon: i32) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.weapon = weapon;
        }
    }

    /// Set `client`'s desired view angles `[pitch, yaw, roll]` in degrees (`EA_View`).
    pub fn ea_view(&mut self, client: usize, viewangles: [f32; 3]) {
        if let Some(bi) = self.inputs.get_mut(client) {
            bi.viewangles = viewangles;
        }
    }

    /// Set `client`'s world movement direction and speed clamped to
    /// `[-MAX_USERMOVE, MAX_USERMOVE]` (`EA_Move`).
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

    /// End-of-regular-frame hook (no-op matching `EA_EndRegular` in `be_ea.c`).
    pub fn ea_end_regular(&mut self, client: usize, thinktime: f32) {
        let _ = (client, thinktime);
    }

    /// Stamp `thinktime` and return a copy of `client`'s [`BotInput`] (`EA_GetInput`),
    /// or `None` if `client` is out of range.
    pub fn ea_get_input(&mut self, client: usize, thinktime: f32) -> Option<BotInput> {
        let bi = self.inputs.get_mut(client)?;
        bi.thinktime = thinktime;
        Some(*bi)
    }

    /// Reset transient per-frame input for `client`, latching [`ACTION_JUMPEDLASTFRAME`]
    /// if [`ACTION_JUMP`] was active (`EA_ResetInput`).
    ///
    /// Preserves `viewangles` and `weapon` across frames just like `be_ea.c`.
    pub fn ea_reset_input(&mut self, client: usize) {
        if let Some(bi) = self.inputs.get_mut(client) {
            let jumped = (bi.actionflags & ACTION_JUMP) != 0;
            bi.thinktime = 0.0;
            bi.dir = [0.0; 3];
            bi.speed = 0.0;
            bi.actionflags = if jumped { ACTION_JUMPEDLASTFRAME } else { 0 };
        }
    }

    /// Drain and return all queued [`EaClientCommand`] items for `client` in FIFO order.
    ///
    /// Returns an empty `Vec` if `client` is out of range.
    pub fn drain_commands(&mut self, client: usize) -> Vec<EaClientCommand> {
        self.commands
            .get_mut(client)
            .map_or_else(Vec::new, std::mem::take)
    }

    /// Inspect pending [`EaClientCommand`] items queued for `client` without draining them.
    pub fn pending_commands(&self, client: usize) -> &[EaClientCommand] {
        self.commands.get(client).map_or(&[], Vec::as_slice)
    }
}

/// Encode a floating-point angle in degrees into a 16-bit Quake III short angle (`ANGLE2SHORT`).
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

/// Convert a [`BotInput`] snapshot into a Quake III Arena [`UserCmd`]
/// (`BotInputToUserCommand` in `code/game/ai_main.c`).
///
/// - Expands [`ACTION_DELAYEDJUMP`] into [`ACTION_JUMP`].
/// - Maps `ACTION_*` flags into `BUTTON_*` bits on `ucmd.buttons`.
/// - Encodes `input.viewangles` via [`angle_to_short`] and subtracts `delta_angles`
///   using 16-bit two's-complement wrapping (`short temp = ucmd->angles[j] - delta_angles[j]`).
/// - Projects world-space `input.dir` onto the horizontal/3D forward and right basis
///   derived from `input.viewangles`, normalized by max-axis magnitude and scaled by
///   `input.speed * 127 / 400`.
/// - Applies discrete `ACTION_MOVE*`, `ACTION_JUMP`/`ACTION_MOVEUP`, and
///   `ACTION_CROUCH`/`ACTION_MOVEDOWN` overrides to `forward_move`, `right_move`, and `up_move`.
pub fn bot_input_to_usercmd(input: &BotInput, server_time: i32, delta_angles: [i16; 3]) -> UserCmd {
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
        let relative = view_short.wrapping_sub(delta_angles[axis]);
        ucmd.angles[axis] = i32::from(relative);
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
// BotLib Lifecycle Interface (`code/botlib/be_interface.c`)
// =========================================================================

/// Top-level lifecycle state of [`BotLibInterface`] (`code/botlib/be_interface.c`).
#[derive(Clone, Debug, PartialEq)]
pub enum BotLibLifecycleState {
    /// Library has not been initialized yet or has been shut down.
    Uninitialized,
    /// [`BotLibInterface::setup`] succeeded and the library is ready to load a map.
    Ready,
    /// An AAS map is loaded and active.
    MapLoaded {
        /// Map name supplied to [`BotLibInterface::load_map_bytes`].
        map_name: String,
        /// Most recent simulation frame timestamp in seconds.
        frame_time: f32,
    },
}

/// BFS reachability connectivity audit summary for a loaded [`AasWorld`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConnectivityReport {
    /// Whether an [`AasWorld`] map was loaded when the audit ran.
    pub map_loaded: bool,
    /// Number of non-dummy areas (`1..world.num_areas()`).
    pub total_areas: usize,
    /// Number of non-dummy areas with at least one outgoing reachability link.
    pub areas_with_reachability: usize,
    /// Total number of outgoing reachability links across all areas.
    pub total_reachabilities: usize,
    /// Number of weakly connected components among areas participating in reachability.
    pub connected_components: usize,
    /// Area count of the largest connected component discovered via BFS.
    pub largest_component_areas: usize,
    /// Number of non-dummy areas with neither outgoing nor incoming reachability links.
    pub isolated_areas: usize,
    /// Number of reachability links pointing to an invalid or out-of-range area index.
    pub dangling_reachabilities: usize,
    /// Fraction of reachable areas belonging to the largest connected component (`0.0..=1.0`).
    pub largest_component_ratio: f32,
    /// Seed area used for directed BFS traversal over outgoing reachabilities.
    pub seed_area: Option<AreaId>,
    /// Number of distinct areas reachable via directed BFS starting from [`Self::seed_area`].
    pub directed_reachable_from_seed: usize,
}

impl ConnectivityReport {
    /// Return `true` when a map is loaded with at least one reachable area and zero dangling links.
    pub const fn is_healthy(&self) -> bool {
        self.map_loaded
            && self.total_areas > 0
            && self.largest_component_areas > 0
            && self.dangling_reachabilities == 0
    }
}

/// Top-level Quake III Arena `BotLib` lifecycle interface (`code/botlib/be_interface.c`).
///
/// Wraps [`BotlibExport`], [`ElementaryActions`], and [`LibVarSystem`], enforcing
/// Quake III Arena's `BLERR_*` lifecycle contract (`setup` -> `start_frame` /
/// `load_map_bytes` / `update_entity` -> `shutdown`).
#[derive(Debug)]
pub struct BotLibInterface {
    state: BotLibLifecycleState,
    export: BotlibExport,
    ea: ElementaryActions,
    libvars: LibVarSystem,
    frame_time: f32,
}

impl Default for BotLibInterface {
    fn default() -> Self {
        Self::new()
    }
}

impl BotLibInterface {
    /// Create an uninitialized [`BotLibInterface`] (`botlibsetup == qfalse`).
    pub fn new() -> Self {
        Self {
            state: BotLibLifecycleState::Uninitialized,
            export: BotlibExport::new(),
            ea: ElementaryActions::new(),
            libvars: LibVarSystem::new(),
            frame_time: 0.0,
        }
    }

    /// Return the current [`BotLibLifecycleState`].
    pub const fn lifecycle_state(&self) -> &BotLibLifecycleState {
        &self.state
    }

    /// Return `true` when [`Self::setup`] has completed and [`Self::shutdown`] has not been called.
    pub const fn is_setup(&self) -> bool {
        !matches!(self.state, BotLibLifecycleState::Uninitialized)
    }

    /// Initialize all `BotLib` subsystems (`Export_BotLibSetup` in `be_interface.c`).
    ///
    /// Reads `maxclients` (default `64`, clamped to `1..=MAX_CLIENTS`), initializes
    /// [`BotlibExport`] and [`ElementaryActions`], and transitions to
    /// [`BotLibLifecycleState::Ready`].
    pub fn setup(&mut self) -> i32 {
        let max_clients = f32_to_usize_clamped(
            self.libvars.lib_var_value(b"maxclients", b"64"),
            1,
            MAX_CLIENTS,
        );
        if let Err(err) = self.export.setup() {
            return err.blerr_code();
        }
        self.ea = ElementaryActions::with_max_clients(max_clients);
        self.frame_time = 0.0;
        self.state = BotLibLifecycleState::Ready;
        BLERR_NOERROR
    }

    /// Shut down all `BotLib` subsystems, clear libvars and EA buffers, and return
    /// to [`BotLibLifecycleState::Uninitialized`] (`Export_BotLibShutdown`).
    ///
    /// Returns [`BLERR_LIBRARYNOTSETUP`] if [`Self::setup`] has not been called.
    pub fn shutdown(&mut self) -> i32 {
        if !self.is_setup() {
            return BLERR_LIBRARYNOTSETUP;
        }
        if let Err(err) = self.export.shutdown() {
            return err.blerr_code();
        }
        self.ea.clear_all();
        self.libvars.clear();
        self.frame_time = 0.0;
        self.state = BotLibLifecycleState::Uninitialized;
        BLERR_NOERROR
    }

    /// Set a library variable in both [`LibVarSystem`] and [`BotlibExport`]
    /// (`Export_BotLibVarSet`).
    ///
    /// May be called before [`Self::setup`] just like in `be_interface.c`.
    pub fn var_set(&mut self, name: &str, value: &str) -> i32 {
        self.libvars.set(name.as_bytes(), value.as_bytes());
        self.export.var_set(name, value);
        BLERR_NOERROR
    }

    /// Read a library variable's string value (`Export_BotLibVarGet`).
    pub fn var_get(&self, name: &str) -> String {
        String::from_utf8_lossy(&self.libvars.get_string(name.as_bytes())).into_owned()
    }

    /// Read a library variable's parsed numeric value (`LibVarGetValue`).
    pub fn var_get_value(&self, name: &str) -> f32 {
        self.libvars.get_value(name.as_bytes())
    }

    /// Advance the `BotLib` simulation clock to `time` seconds (`Export_BotLibStartFrame`).
    ///
    /// Returns [`BLERR_LIBRARYNOTSETUP`] if [`Self::setup`] has not been called.
    pub fn start_frame(&mut self, time: f32) -> i32 {
        if !self.is_setup() {
            return BLERR_LIBRARYNOTSETUP;
        }
        if let Err(err) = self.export.start_frame(time) {
            return err.blerr_code();
        }
        self.frame_time = time;
        if let BotLibLifecycleState::MapLoaded { frame_time, .. } = &mut self.state {
            *frame_time = time;
        }
        BLERR_NOERROR
    }

    /// Parse, validate, and install an AAS map from raw `.aas` bytes (`Export_BotLibLoadMap`).
    ///
    /// Returns [`BLERR_LIBRARYNOTSETUP`] before [`Self::setup`], [`BLERR_NOAASFILE`] on
    /// an empty byte slice, or the matching `BLERR_*` error code on malformed AAS input.
    pub fn load_map_bytes(&mut self, map_name: &str, aas_bytes: &[u8]) -> i32 {
        if !self.is_setup() {
            return BLERR_LIBRARYNOTSETUP;
        }
        if aas_bytes.is_empty() {
            return BLERR_NOAASFILE;
        }
        let world = match AasWorld::from_bytes(aas_bytes, BspChecksumCheck::Ignore) {
            Ok(world) => world,
            Err(err) => return map_aas_world_error(&err),
        };
        if let Err(err) = self.export.load_world(world, None) {
            return err.blerr_code();
        }
        self.state = BotLibLifecycleState::MapLoaded {
            map_name: map_name.to_string(),
            frame_time: self.frame_time,
        };
        BLERR_NOERROR
    }

    /// Update an AAS entity snapshot in the active world (`Export_BotLibUpdateEntity`).
    ///
    /// Returns [`BLERR_LIBRARYNOTSETUP`] before setup, [`BLERR_INVALIDENTITYNUMBER`] if
    /// `ent_num` exceeds `maxentities`, or [`BLERR_NOAASFILE`] if no map is loaded.
    pub fn update_entity(&mut self, ent_num: usize, state: &BotEntityState) -> i32 {
        if !self.is_setup() {
            return BLERR_LIBRARYNOTSETUP;
        }
        match self.export.update_entity(ent_num, state) {
            Ok(()) => BLERR_NOERROR,
            Err(err) => err.blerr_code(),
        }
    }

    /// Borrow the [`ElementaryActions`] controller.
    pub const fn ea(&self) -> &ElementaryActions {
        &self.ea
    }

    /// Mutably borrow the [`ElementaryActions`] controller.
    pub const fn ea_mut(&mut self) -> &mut ElementaryActions {
        &mut self.ea
    }

    /// Borrow the [`LibVarSystem`] store.
    pub const fn libvars(&self) -> &LibVarSystem {
        &self.libvars
    }

    /// Mutably borrow the [`LibVarSystem`] store.
    pub const fn libvars_mut(&mut self) -> &mut LibVarSystem {
        &mut self.libvars
    }

    /// Borrow the wrapped [`BotlibExport`] engine.
    pub const fn export(&self) -> &BotlibExport {
        &self.export
    }

    /// Mutably borrow the wrapped [`BotlibExport`] engine.
    pub const fn export_mut(&mut self) -> &mut BotlibExport {
        &mut self.export
    }

    /// Run a BFS reachability connectivity audit over the currently loaded [`AasWorld`].
    ///
    /// Returns a default [`ConnectivityReport`] with `map_loaded == false` when no map is loaded.
    pub fn verify_map_reachability_connectivity(&self) -> ConnectivityReport {
        let Some(world) = self.export.aas_world() else {
            return ConnectivityReport::default();
        };
        audit_world_reachability_connectivity(world)
    }
}

/// Perform a BFS reachability connectivity audit over an [`AasWorld`].
///
/// Inspects every non-dummy area's outgoing [`crate::aas_data::AasReachability`] edges,
/// checks target validity, partitions participating areas into connected components via
/// undirected BFS, and measures directed BFS reachability from the primary component seed.
pub fn audit_world_reachability_connectivity(world: &AasWorld) -> ConnectivityReport {
    let num_slots = world.num_areas();
    let total_areas = num_slots.saturating_sub(1);
    if total_areas == 0 {
        return ConnectivityReport {
            map_loaded: true,
            ..ConnectivityReport::default()
        };
    }

    let graph = build_reachability_graph(world, num_slots);
    let isolated_areas = graph
        .has_incident_edge
        .iter()
        .skip(1)
        .filter(|&&connected| !connected)
        .count();

    let (connected_components, largest_component_members) =
        discover_connected_components(&graph.undirected, &graph.has_incident_edge);
    let largest_component_areas = largest_component_members.len();

    let seed_idx = largest_component_members
        .iter()
        .copied()
        .find(|&idx| {
            !graph.outgoing[idx].is_empty()
                && AreaId::from_usize(idx).is_some_and(|id| world.area_grounded(id))
        })
        .or_else(|| {
            largest_component_members
                .iter()
                .copied()
                .find(|&idx| !graph.outgoing[idx].is_empty())
        });

    let seed_area = seed_idx.and_then(AreaId::from_usize);
    let directed_reachable_from_seed = seed_idx.map_or(0, |seed| {
        directed_bfs_reachable_count(&graph.outgoing, seed)
    });

    let participating_areas = total_areas.saturating_sub(isolated_areas);
    let largest_component_ratio = if participating_areas == 0 {
        0.0
    } else {
        ratio_usize(largest_component_areas, participating_areas)
    };

    ConnectivityReport {
        map_loaded: true,
        total_areas,
        areas_with_reachability: graph.areas_with_reachability,
        total_reachabilities: graph.total_reachabilities,
        connected_components,
        largest_component_areas,
        isolated_areas,
        dangling_reachabilities: graph.dangling_reachabilities,
        largest_component_ratio,
        seed_area,
        directed_reachable_from_seed,
    }
}

struct ReachabilityGraph {
    outgoing: Vec<Vec<usize>>,
    undirected: Vec<Vec<usize>>,
    has_incident_edge: Vec<bool>,
    areas_with_reachability: usize,
    total_reachabilities: usize,
    dangling_reachabilities: usize,
}

fn build_reachability_graph(world: &AasWorld, num_slots: usize) -> ReachabilityGraph {
    let mut outgoing = vec![Vec::new(); num_slots];
    let mut undirected = vec![Vec::new(); num_slots];
    let mut has_incident_edge = vec![false; num_slots];
    let mut areas_with_reachability = 0_usize;
    let mut total_reachabilities = 0_usize;
    let mut dangling_reachabilities = 0_usize;

    for area_idx in 1..num_slots {
        let Some(area_id) = AreaId::from_usize(area_idx) else {
            continue;
        };
        let reaches = world.area_reachabilities(area_id);
        if !reaches.is_empty() {
            areas_with_reachability += 1;
        }
        total_reachabilities += reaches.len();

        for reach in reaches {
            let Some(target_id) = world.area_id(reach.area_num) else {
                dangling_reachabilities += 1;
                continue;
            };
            let target_idx = target_id.index();
            outgoing[area_idx].push(target_idx);
            undirected[area_idx].push(target_idx);
            undirected[target_idx].push(area_idx);
            has_incident_edge[area_idx] = true;
            has_incident_edge[target_idx] = true;
        }
    }

    ReachabilityGraph {
        outgoing,
        undirected,
        has_incident_edge,
        areas_with_reachability,
        total_reachabilities,
        dangling_reachabilities,
    }
}

fn discover_connected_components(
    undirected: &[Vec<usize>],
    has_incident_edge: &[bool],
) -> (usize, Vec<usize>) {
    let num_slots = undirected.len();
    let mut visited = vec![false; num_slots];
    let mut queue = VecDeque::new();
    let mut connected_components = 0_usize;
    let mut largest_component = Vec::new();

    for start in 1..num_slots {
        if !has_incident_edge[start] || visited[start] {
            continue;
        }
        connected_components += 1;
        visited[start] = true;
        queue.push_back(start);

        let mut component = Vec::new();
        while let Some(current) = queue.pop_front() {
            component.push(current);
            for &neighbor in &undirected[current] {
                if !visited[neighbor] {
                    visited[neighbor] = true;
                    queue.push_back(neighbor);
                }
            }
        }

        if component.len() > largest_component.len() {
            largest_component = component;
        }
    }

    (connected_components, largest_component)
}

fn directed_bfs_reachable_count(outgoing: &[Vec<usize>], seed: usize) -> usize {
    let mut visited = vec![false; outgoing.len()];
    let mut queue = VecDeque::new();
    visited[seed] = true;
    queue.push_back(seed);

    let mut count = 0_usize;
    while let Some(current) = queue.pop_front() {
        count += 1;
        for &next in &outgoing[current] {
            if !visited[next] {
                visited[next] = true;
                queue.push_back(next);
            }
        }
    }
    count
}

fn map_aas_world_error(err: &AasWorldError) -> i32 {
    match err {
        AasWorldError::File(AasFileError::WrongIdent(_)) => BLERR_WRONGAASFILEID,
        AasWorldError::File(AasFileError::UnsupportedVersion(_)) => BLERR_WRONGAASFILEVERSION,
        AasWorldError::File(AasFileError::TruncatedHeader { .. })
        | AasWorldError::MissingAas { .. } => BLERR_CANNOTOPENAASFILE,
        AasWorldError::File(_)
        | AasWorldError::Validation(_)
        | AasWorldError::Asset(_)
        | AasWorldError::MissingBsp { .. }
        | AasWorldError::BspChecksumMismatch { .. } => BLERR_CANNOTREADAASLUMP,
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "connectivity ratio is a diagnostic f32 fraction in [0.0, 1.0]"
)]
fn ratio_usize(numerator: usize, denominator: usize) -> f32 {
    (numerator as f32) / (denominator as f32)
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
