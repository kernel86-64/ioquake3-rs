//! Server game (`qagame`) QVM host runtime and syscall bridge
//! (`code/game/g_public.h`, `code/server/sv_game.c`).

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_test::{adjust_area_portal_state, areas_connected, cluster_pvs};
use ioq3_qcommon::cm_trace::{TraceResult, transformed_box_trace};
use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_math::{
    angle_vectors, bounds_intersect, matrix_multiply, perpendicular_vector,
};
use ioq3_qcommon::q_shared::Parser;
use ioq3_qcommon::vm::{Vm, VmError};

use crate::sv_world::{ServerWorld, SvEntity};

/// Game module API version (`GAME_API_VERSION`).
pub const GAME_API_VERSION: i32 = 8;

/// Don't send entity to clients, even if it has effects (`SVF_NOCLIENT`).
pub const SVF_NOCLIENT: i32 = 0x0000_0001;
/// Use `single_client` as a 32-bit client mask (`SVF_CLIENTMASK`).
pub const SVF_CLIENTMASK: i32 = 0x0000_0002;
/// Set if the entity is a bot (`SVF_BOT`).
pub const SVF_BOT: i32 = 0x0000_0008;
/// Send to all connected clients (`SVF_BROADCAST`).
pub const SVF_BROADCAST: i32 = 0x0000_0020;
/// Merge a second PVS at `origin2` into snapshots (`SVF_PORTAL`).
pub const SVF_PORTAL: i32 = 0x0000_0040;
/// Use `r.currentOrigin` instead of `s.origin` for link position (`SVF_USE_CURRENT_ORIGIN`).
pub const SVF_USE_CURRENT_ORIGIN: i32 = 0x0000_0080;
/// Only send to a single client (`SVF_SINGLECLIENT`).
pub const SVF_SINGLECLIENT: i32 = 0x0000_0100;
/// Don't send `CS_SERVERINFO` updates to this client (`SVF_NOSERVERINFO`).
pub const SVF_NOSERVERINFO: i32 = 0x0000_0200;
/// Use capsule for collision detection instead of bbox (`SVF_CAPSULE`).
pub const SVF_CAPSULE: i32 = 0x0000_0400;
/// Send entity to everyone except `single_client` (`SVF_NOTSINGLECLIENT`).
pub const SVF_NOTSINGLECLIENT: i32 = 0x0000_0800;

/// Execute console text immediately (`EXEC_NOW`).
pub const EXEC_NOW: i32 = 0;
/// Insert console text at current command buffer position (`EXEC_INSERT`).
pub const EXEC_INSERT: i32 = 1;
/// Append console text to the end of the command buffer (`EXEC_APPEND`).
pub const EXEC_APPEND: i32 = 2;

/// Byte size of `sharedEntity_t` in 32-bit QVM memory (`entityState_t` + `entityShared_t`).
pub const SHARED_ENTITY_SIZE: usize = 516;

const ENTITY_STATE_WORDS: usize = 52;
const ENTITY_STATE_SIZE: usize = ENTITY_STATE_WORDS * 4;
const PLAYER_STATE_WORDS: usize = 117;
const PLAYER_STATE_SIZE: usize = PLAYER_STATE_WORDS * 4;
const VMCVAR_SIZE: usize = 272;
const TRACE_SIZE: usize = 56;
const USERCMD_SIZE: usize = 24;
const QTIME_SIZE: usize = 36;

// Byte offsets inside `sharedEntity_t` (QVM 32-bit ABI):
//   0..208   entityState_t s
//   208..416 entityState_t r.unused (ABI compatibility pad)
//   416..516 remaining entityShared_t fields
const OFF_S_MODELINDEX: usize = 160;
const OFF_S_SOLID: usize = 176;
const OFF_R_LINKED: usize = 416;
const OFF_R_LINKCOUNT: usize = 420;
const OFF_R_SVFLAGS: usize = 424;
const OFF_R_SINGLECLIENT: usize = 428;
const OFF_R_BMODEL: usize = 432;
const OFF_R_MINS: usize = 436;
const OFF_R_MAXS: usize = 448;
const OFF_R_CONTENTS: usize = 460;
const OFF_R_ABSMIN: usize = 464;
const OFF_R_ABSMAX: usize = 476;
const OFF_R_CURRENT_ORIGIN: usize = 488;
const OFF_R_CURRENT_ANGLES: usize = 500;
const OFF_R_OWNERNUM: usize = 512;

/// Functions exported by the `qagame` QVM (`gameExport_t`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum GameExport {
    GameInit = 0,
    GameShutdown = 1,
    GameClientConnect = 2,
    GameClientBegin = 3,
    GameClientUserinfoChanged = 4,
    GameClientDisconnect = 5,
    GameClientCommand = 6,
    GameClientThink = 7,
    GameRunFrame = 8,
    GameConsoleCommand = 9,
    BotaiStartFrame = 10,
}

impl GameExport {
    /// Convert to the QVM `vmMain` command integer.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::GameInit => 0,
            Self::GameShutdown => 1,
            Self::GameClientConnect => 2,
            Self::GameClientBegin => 3,
            Self::GameClientUserinfoChanged => 4,
            Self::GameClientDisconnect => 5,
            Self::GameClientCommand => 6,
            Self::GameClientThink => 7,
            Self::GameRunFrame => 8,
            Self::GameConsoleCommand => 9,
            Self::BotaiStartFrame => 10,
        }
    }
}

impl TryFrom<i32> for GameExport {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::GameInit),
            1 => Ok(Self::GameShutdown),
            2 => Ok(Self::GameClientConnect),
            3 => Ok(Self::GameClientBegin),
            4 => Ok(Self::GameClientUserinfoChanged),
            5 => Ok(Self::GameClientDisconnect),
            6 => Ok(Self::GameClientCommand),
            7 => Ok(Self::GameClientThink),
            8 => Ok(Self::GameRunFrame),
            9 => Ok(Self::GameConsoleCommand),
            10 => Ok(Self::BotaiStartFrame),
            other => Err(other),
        }
    }
}

/// System traps imported by the `qagame` QVM (`gameImport_t` and `sharedTraps_t`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum GameImport {
    GPrint = 0,
    GError = 1,
    GMilliseconds = 2,
    GCvarRegister = 3,
    GCvarUpdate = 4,
    GCvarSet = 5,
    GCvarVariableIntegerValue = 6,
    GCvarVariableStringBuffer = 7,
    GArgc = 8,
    GArgv = 9,
    GFsFopenFile = 10,
    GFsRead = 11,
    GFsWrite = 12,
    GFsFcloseFile = 13,
    GSendConsoleCommand = 14,
    GLocateGameData = 15,
    GDropClient = 16,
    GSendServerCommand = 17,
    GSetConfigstring = 18,
    GGetConfigstring = 19,
    GGetUserinfo = 20,
    GSetUserinfo = 21,
    GGetServerinfo = 22,
    GSetBrushModel = 23,
    GTrace = 24,
    GPointContents = 25,
    GInPvs = 26,
    GInPvsIgnorePortals = 27,
    GAdjustAreaPortalState = 28,
    GAreasConnected = 29,
    GLinkEntity = 30,
    GUnlinkEntity = 31,
    GEntitiesInBox = 32,
    GEntityContact = 33,
    GBotAllocateClient = 34,
    GBotFreeClient = 35,
    GGetUsercmd = 36,
    GGetEntityToken = 37,
    GFsGetFileList = 38,
    GDebugPolygonCreate = 39,
    GDebugPolygonDelete = 40,
    GRealTime = 41,
    GSnapVector = 42,
    GTraceCapsule = 43,
    GEntityContactCapsule = 44,
    GFsSeek = 45,
    GMemset = 100,
    GMemcpy = 101,
    GStrncpy = 102,
    GSin = 103,
    GCos = 104,
    GAtan2 = 105,
    GSqrt = 106,
    GMatrixMultiply = 107,
    GAngleVectors = 108,
    GPerpendicularVector = 109,
    GFloor = 110,
    GCeil = 111,
    GTestPrintInt = 112,
    GTestPrintFloat = 113,
}

impl GameImport {
    /// Convert to the QVM syscall integer.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::GPrint => 0,
            Self::GError => 1,
            Self::GMilliseconds => 2,
            Self::GCvarRegister => 3,
            Self::GCvarUpdate => 4,
            Self::GCvarSet => 5,
            Self::GCvarVariableIntegerValue => 6,
            Self::GCvarVariableStringBuffer => 7,
            Self::GArgc => 8,
            Self::GArgv => 9,
            Self::GFsFopenFile => 10,
            Self::GFsRead => 11,
            Self::GFsWrite => 12,
            Self::GFsFcloseFile => 13,
            Self::GSendConsoleCommand => 14,
            Self::GLocateGameData => 15,
            Self::GDropClient => 16,
            Self::GSendServerCommand => 17,
            Self::GSetConfigstring => 18,
            Self::GGetConfigstring => 19,
            Self::GGetUserinfo => 20,
            Self::GSetUserinfo => 21,
            Self::GGetServerinfo => 22,
            Self::GSetBrushModel => 23,
            Self::GTrace => 24,
            Self::GPointContents => 25,
            Self::GInPvs => 26,
            Self::GInPvsIgnorePortals => 27,
            Self::GAdjustAreaPortalState => 28,
            Self::GAreasConnected => 29,
            Self::GLinkEntity => 30,
            Self::GUnlinkEntity => 31,
            Self::GEntitiesInBox => 32,
            Self::GEntityContact => 33,
            Self::GBotAllocateClient => 34,
            Self::GBotFreeClient => 35,
            Self::GGetUsercmd => 36,
            Self::GGetEntityToken => 37,
            Self::GFsGetFileList => 38,
            Self::GDebugPolygonCreate => 39,
            Self::GDebugPolygonDelete => 40,
            Self::GRealTime => 41,
            Self::GSnapVector => 42,
            Self::GTraceCapsule => 43,
            Self::GEntityContactCapsule => 44,
            Self::GFsSeek => 45,
            Self::GMemset => 100,
            Self::GMemcpy => 101,
            Self::GStrncpy => 102,
            Self::GSin => 103,
            Self::GCos => 104,
            Self::GAtan2 => 105,
            Self::GSqrt => 106,
            Self::GMatrixMultiply => 107,
            Self::GAngleVectors => 108,
            Self::GPerpendicularVector => 109,
            Self::GFloor => 110,
            Self::GCeil => 111,
            Self::GTestPrintInt => 112,
            Self::GTestPrintFloat => 113,
        }
    }
}

impl TryFrom<i32> for GameImport {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::GPrint),
            1 => Ok(Self::GError),
            2 => Ok(Self::GMilliseconds),
            3 => Ok(Self::GCvarRegister),
            4 => Ok(Self::GCvarUpdate),
            5 => Ok(Self::GCvarSet),
            6 => Ok(Self::GCvarVariableIntegerValue),
            7 => Ok(Self::GCvarVariableStringBuffer),
            8 => Ok(Self::GArgc),
            9 => Ok(Self::GArgv),
            10 => Ok(Self::GFsFopenFile),
            11 => Ok(Self::GFsRead),
            12 => Ok(Self::GFsWrite),
            13 => Ok(Self::GFsFcloseFile),
            14 => Ok(Self::GSendConsoleCommand),
            15 => Ok(Self::GLocateGameData),
            16 => Ok(Self::GDropClient),
            17 => Ok(Self::GSendServerCommand),
            18 => Ok(Self::GSetConfigstring),
            19 => Ok(Self::GGetConfigstring),
            20 => Ok(Self::GGetUserinfo),
            21 => Ok(Self::GSetUserinfo),
            22 => Ok(Self::GGetServerinfo),
            23 => Ok(Self::GSetBrushModel),
            24 => Ok(Self::GTrace),
            25 => Ok(Self::GPointContents),
            26 => Ok(Self::GInPvs),
            27 => Ok(Self::GInPvsIgnorePortals),
            28 => Ok(Self::GAdjustAreaPortalState),
            29 => Ok(Self::GAreasConnected),
            30 => Ok(Self::GLinkEntity),
            31 => Ok(Self::GUnlinkEntity),
            32 => Ok(Self::GEntitiesInBox),
            33 => Ok(Self::GEntityContact),
            34 => Ok(Self::GBotAllocateClient),
            35 => Ok(Self::GBotFreeClient),
            36 => Ok(Self::GGetUsercmd),
            37 => Ok(Self::GGetEntityToken),
            38 => Ok(Self::GFsGetFileList),
            39 => Ok(Self::GDebugPolygonCreate),
            40 => Ok(Self::GDebugPolygonDelete),
            41 => Ok(Self::GRealTime),
            42 => Ok(Self::GSnapVector),
            43 => Ok(Self::GTraceCapsule),
            44 => Ok(Self::GEntityContactCapsule),
            45 => Ok(Self::GFsSeek),
            100 => Ok(Self::GMemset),
            101 => Ok(Self::GMemcpy),
            102 => Ok(Self::GStrncpy),
            103 => Ok(Self::GSin),
            104 => Ok(Self::GCos),
            105 => Ok(Self::GAtan2),
            106 => Ok(Self::GSqrt),
            107 => Ok(Self::GMatrixMultiply),
            108 => Ok(Self::GAngleVectors),
            109 => Ok(Self::GPerpendicularVector),
            110 => Ok(Self::GFloor),
            111 => Ok(Self::GCeil),
            112 => Ok(Self::GTestPrintInt),
            113 => Ok(Self::GTestPrintFloat),
            other => Err(other),
        }
    }
}

/// Whether `GAME_INIT` / `GAME_SHUTDOWN` is a full level transition or a `map_restart`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum RestartMode {
    /// Fresh level load or full shutdown (`qfalse`).
    #[default]
    Full = 0,
    /// Warm `map_restart` keeping persistent client session state (`qtrue`).
    MapRestart = 1,
}

impl RestartMode {
    /// Convert to the QVM `qboolean` integer representation.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Full => 0,
            Self::MapRestart => 1,
        }
    }
}

impl TryFrom<i32> for RestartMode {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Full),
            1 => Ok(Self::MapRestart),
            other => Err(other),
        }
    }
}

/// Whether `GAME_CLIENT_CONNECT` is an initial join or a reconnect across level change.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum ConnectTiming {
    /// Existing client carried over from a previous level (`firstTime = qfalse`).
    Reconnect = 0,
    /// Newly connecting client (`firstTime = qtrue`).
    #[default]
    FirstTime = 1,
}

impl ConnectTiming {
    /// Convert to the QVM `qboolean` integer representation.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Reconnect => 0,
            Self::FirstTime => 1,
        }
    }
}

/// Whether a connecting client is human or a bot (`isBot`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum ClientType {
    #[default]
    Human = 0,
    Bot = 1,
}

impl ClientType {
    /// Convert to the QVM `qboolean` integer representation.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Human => 0,
            Self::Bot => 1,
        }
    }
}

/// Collision shape selector for `G_TRACE`/`G_TRACECAPSULE` and
/// `G_ENTITY_CONTACT`/`G_ENTITY_CONTACTCAPSULE`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum TraceShape {
    #[default]
    Box,
    Capsule,
}

/// Portal open/closed state for `G_ADJUST_AREA_PORTAL_STATE`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum AreaPortalState {
    #[default]
    Closed = 0,
    Open = 1,
}

impl AreaPortalState {
    /// Convert from a QVM `qboolean` integer (non-zero is [`Self::Open`]).
    #[must_use]
    pub const fn from_qboolean(value: i32) -> Self {
        if value == 0 { Self::Closed } else { Self::Open }
    }

    /// Convert to the QVM `qboolean` integer representation.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Closed => 0,
            Self::Open => 1,
        }
    }
}

/// Mirrored `vmCvar_t` state exchanged across `G_CVAR_REGISTER` / `G_CVAR_UPDATE`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VmCvarState {
    pub handle: i32,
    pub modification_count: i32,
    pub value: f32,
    pub integer: i32,
    pub string: String,
}

/// Calendar time structure (`qtime_t`) for `G_REAL_TIME`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QTime {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
}

/// Server-visible portion of a game entity (`entityShared_t` in `g_public.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EntityShared {
    pub linked: bool,
    pub link_count: i32,
    pub sv_flags: i32,
    pub single_client: i32,
    pub bmodel: bool,
    pub mins: [f32; 3],
    pub maxs: [f32; 3],
    pub contents: i32,
    pub absmin: [f32; 3],
    pub absmax: [f32; 3],
    pub current_origin: [f32; 3],
    pub current_angles: [f32; 3],
    pub owner_num: i32,
}

/// Shared prefix of every `gentity_t` (`sharedEntity_t` in `g_public.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SharedEntity {
    pub s: EntityState,
    pub r: EntityShared,
}

/// Shared entity and client table layout registered by `G_LOCATE_GAME_DATA`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GameDataLayout {
    /// VM data offset of `g_entities[0]`.
    pub gentities_ptr: u32,
    /// Number of allocated game entities (`level.num_entities`).
    pub num_entities: i32,
    /// Byte stride of each `gentity_t` element in QVM memory.
    pub gentity_size: usize,
    /// VM data offset of `&level.clients[0].ps`.
    pub game_clients_ptr: u32,
    /// Byte stride of each `gclient_t` element in QVM memory.
    pub game_client_size: usize,
}

/// Stateful token cursor over a BSP `entity_string` lump for `G_GET_ENTITY_TOKEN`
/// (`COM_Parse(&sv.entityParsePoint)`).
#[derive(Clone, Debug, Default)]
pub struct EntityTokenStream {
    bytes: Vec<u8>,
    offset: Option<usize>,
    parser: Parser,
}

impl EntityTokenStream {
    /// Create a token stream positioned at the beginning of `entity_string`.
    #[must_use]
    pub fn new(entity_string: &str) -> Self {
        let mut parser = Parser::new();
        parser.begin_parse_session(b"entity_string");
        Self {
            bytes: entity_string.as_bytes().to_vec(),
            offset: Some(0),
            parser,
        }
    }

    /// Rewind the token stream back to the first token.
    pub fn reset(&mut self) {
        self.offset = Some(0);
        self.parser.begin_parse_session(b"entity_string");
    }

    /// Parse the next token, returning `None` when the entity string is exhausted.
    pub fn next_token(&mut self) -> Option<String> {
        let start = self.offset?;
        let slice = self.bytes.get(start..)?;
        let mut cursor = Some(slice);
        let token = self.parser.parse(&mut cursor);
        self.offset = cursor.map(|remaining| self.bytes.len().saturating_sub(remaining.len()));
        if self.offset.is_none() && token.is_empty() {
            None
        } else {
            Some(String::from_utf8_lossy(&token).into_owned())
        }
    }
}

/// Host interface implemented by the server engine to service `qagame` QVM syscalls.
pub trait GameVmHost {
    // Console & diagnostics
    fn print(&mut self, text: &str);
    fn error(&mut self, text: &str);
    fn milliseconds(&self) -> i32;
    fn real_time(&self) -> (i32, QTime) {
        (0, QTime::default())
    }

    // Cvars
    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState;
    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState>;
    fn cvar_set(&mut self, name: &str, value: &str);
    fn cvar_variable_integer_value(&self, name: &str) -> i32;
    fn cvar_variable_string(&self, name: &str) -> String;

    // Commands & arguments
    fn argc(&self) -> i32;
    fn argv(&self, index: i32) -> String;
    fn send_console_command(&mut self, exec_when: i32, text: &str);

    // Filesystem
    fn fs_fopen_file(&mut self, _path: &str, _mode: i32) -> (i32, i32) {
        (-1, 0)
    }
    fn fs_read(&mut self, _handle: i32, _len: usize) -> Vec<u8> {
        Vec::new()
    }
    fn fs_write(&mut self, _handle: i32, _data: &[u8]) -> i32 {
        0
    }
    fn fs_fclose_file(&mut self, _handle: i32) {}
    fn fs_get_file_list(&self, _path: &str, _extension: &str) -> Vec<String> {
        Vec::new()
    }
    fn fs_seek(&mut self, _handle: i32, _offset: i32, _origin: i32) -> i32 {
        -1
    }

    // Server / game state
    fn locate_game_data(&mut self, _layout: GameDataLayout) {}
    fn drop_client(&mut self, client_num: i32, reason: &str);
    fn send_server_command(&mut self, client_num: i32, text: &str);
    fn set_configstring(&mut self, index: i32, value: &str);
    fn get_configstring(&self, index: i32) -> String;
    fn get_userinfo(&self, client_num: i32) -> String;
    fn set_userinfo(&mut self, client_num: i32, value: &str);
    fn get_serverinfo(&self) -> String;

    // World linking & collision
    fn set_brush_model(&mut self, ent: &mut SharedEntity, name: &str);
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors SV_Trace 8-argument C signature"
    )]
    fn trace(
        &self,
        start: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        end: [f32; 3],
        pass_entity_num: i32,
        content_mask: i32,
        shape: TraceShape,
    ) -> (TraceResult, i32);
    fn point_contents(&self, point: [f32; 3], pass_entity_num: i32) -> i32;
    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool;
    fn in_pvs_ignore_portals(&self, p1: [f32; 3], p2: [f32; 3]) -> bool;
    fn adjust_area_portal_state(&mut self, ent: &SharedEntity, state: AreaPortalState);
    fn areas_connected(&self, area1: i32, area2: i32) -> bool;
    fn link_entity(&mut self, ent: &mut SharedEntity);
    fn unlink_entity(&mut self, ent: &mut SharedEntity);
    fn entities_in_box(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<i32>;
    fn entity_contact(
        &self,
        mins: [f32; 3],
        maxs: [f32; 3],
        ent: &SharedEntity,
        shape: TraceShape,
    ) -> bool;

    // Bots, clients & spawn tokens
    fn bot_allocate_client(&mut self) -> i32 {
        -1
    }
    fn bot_free_client(&mut self, _client_num: i32) {}
    fn get_usercmd(&self, client_num: i32) -> Option<UserCmd>;
    fn get_entity_token(&mut self) -> Option<String>;

    // Debug polygons
    fn debug_polygon_create(&mut self, _color: i32, _points: &[[f32; 3]]) -> i32 {
        0
    }
    fn debug_polygon_delete(&mut self, _id: i32) {}

    // Fallback for unimplemented syscalls (e.g. BOTLIB_* traps)
    fn unknown_syscall(&mut self, _syscall_num: i32, _parms: &[i32; 16]) -> i32 {
        0
    }
}

/// Owns the `qagame` QVM interpreter, tracks `G_LOCATE_GAME_DATA`, and
/// dispatches `G_*` syscalls to a [`GameVmHost`].
#[derive(Debug)]
pub struct GameVmRuntime {
    vm: Vm,
    game_data: Option<GameDataLayout>,
}

impl GameVmRuntime {
    /// Load a `qagame` QVM image (`vm/qagame.qvm`) into the interpreter.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] if the QVM header or bytecode is invalid.
    pub fn from_qvm_bytes(bytes: &[u8]) -> Result<Self, VmError> {
        let vm = Vm::from_qvm(bytes)?;
        Ok(Self {
            vm,
            game_data: None,
        })
    }

    /// Borrow the underlying QVM interpreter.
    #[must_use]
    pub fn vm(&self) -> &Vm {
        &self.vm
    }

    /// Mutably borrow the underlying QVM interpreter.
    pub fn vm_mut(&mut self) -> &mut Vm {
        &mut self.vm
    }

    /// Return the most recent [`GameDataLayout`] registered by `G_LOCATE_GAME_DATA`.
    #[must_use]
    pub const fn game_data(&self) -> Option<GameDataLayout> {
        self.game_data
    }

    /// Manually update the tracked [`GameDataLayout`] (`SV_LocateGameData`).
    pub fn locate_game_data(&mut self, layout: GameDataLayout) {
        self.game_data = Some(layout);
    }

    /// Return the active entity count reported by the game module, or `0` if
    /// `G_LOCATE_GAME_DATA` has not been called yet.
    #[must_use]
    pub fn num_entities(&self) -> usize {
        self.game_data
            .and_then(|layout| usize::try_from(layout.num_entities).ok())
            .unwrap_or(0)
    }

    /// Compute the QVM byte offset of entity `ent_num` (`SV_GentityNum`),
    /// validated against `MAX_GENTITIES` and the VM data image size.
    #[must_use]
    pub fn entity_offset(&self, ent_num: usize) -> Option<usize> {
        let max_ents = usize::try_from(MAX_GENTITIES).ok()?;
        if ent_num >= max_ents {
            return None;
        }
        let layout = self.game_data?;
        if layout.gentities_ptr == 0 || layout.gentity_size < SHARED_ENTITY_SIZE {
            return None;
        }
        let base = usize::try_from(layout.gentities_ptr).ok()?;
        let offset = base.checked_add(ent_num.checked_mul(layout.gentity_size)?)?;
        let end = offset.checked_add(SHARED_ENTITY_SIZE)?;
        (end <= self.vm.data_base.len()).then_some(offset)
    }

    /// Convert a QVM entity pointer back into an entity index (`SV_NumForGentity`).
    #[must_use]
    pub fn entity_num_for_ptr(&self, ent_ptr: i32) -> Option<usize> {
        if ent_ptr == 0 {
            return None;
        }
        let layout = self.game_data?;
        if layout.gentities_ptr == 0 || layout.gentity_size == 0 {
            return None;
        }
        let ptr_off = masked(ent_ptr, self.vm.data_mask);
        let base = usize::try_from(layout.gentities_ptr).ok()?;
        let delta = ptr_off.checked_sub(base)?;
        if !delta.is_multiple_of(layout.gentity_size) {
            return None;
        }
        let index = delta / layout.gentity_size;
        let max_ents = usize::try_from(MAX_GENTITIES).ok()?;
        (index < max_ents).then_some(index)
    }

    /// Read `sharedEntity_t` for `ent_num` from QVM memory (`SV_GentityNum`).
    #[must_use]
    pub fn shared_entity(&self, ent_num: usize) -> Option<SharedEntity> {
        let offset = self.entity_offset(ent_num)?;
        read_shared_entity_at(&self.vm.data_base, offset)
    }

    /// Read `playerState_t` for `client_num` from QVM memory (`SV_GameClientNum`).
    #[must_use]
    pub fn player_state(&self, client_num: usize) -> Option<PlayerState> {
        let layout = self.game_data?;
        if layout.game_clients_ptr == 0 || layout.game_client_size < PLAYER_STATE_SIZE {
            return None;
        }
        let base = usize::try_from(layout.game_clients_ptr).ok()?;
        let offset = base.checked_add(client_num.checked_mul(layout.game_client_size)?)?;
        read_player_state_at(&self.vm.data_base, offset)
    }

    /// Invoke a `qagame` QVM export (`vmMain(command, args...)`).
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn call(
        &mut self,
        host: &mut dyn GameVmHost,
        command: GameExport,
        args: &[i32; 12],
    ) -> Result<i32, VmError> {
        let mask = self.vm.data_mask;
        let game_data = &mut self.game_data;
        self.vm.call_mem(command.to_i32(), args, |parms, image| {
            dispatch_syscall(host, game_data, parms, image, mask)
        })
    }

    /// `GAME_INIT(levelTime, randomSeed, restart)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn init(
        &mut self,
        host: &mut dyn GameVmHost,
        level_time: i32,
        random_seed: i32,
        restart_mode: RestartMode,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = level_time;
        args[1] = random_seed;
        args[2] = restart_mode.to_i32();
        self.call(host, GameExport::GameInit, &args)
    }

    /// `GAME_SHUTDOWN(restart)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn shutdown(
        &mut self,
        host: &mut dyn GameVmHost,
        restart_mode: RestartMode,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = restart_mode.to_i32();
        self.call(host, GameExport::GameShutdown, &args)
    }

    /// `GAME_CLIENT_CONNECT(clientNum, firstTime, isBot)`.
    ///
    /// Returns `Ok(None)` when the client is allowed to connect, or
    /// `Ok(Some(reason))` containing the denial string from QVM memory.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn client_connect(
        &mut self,
        host: &mut dyn GameVmHost,
        client_num: i32,
        timing: ConnectTiming,
        client_type: ClientType,
    ) -> Result<Option<String>, VmError> {
        let mut args = [0_i32; 12];
        args[0] = client_num;
        args[1] = timing.to_i32();
        args[2] = client_type.to_i32();
        let denial_ptr = self.call(host, GameExport::GameClientConnect, &args)?;
        if denial_ptr == 0 {
            Ok(None)
        } else {
            Ok(Some(read_cstr(
                &self.vm.data_base,
                denial_ptr,
                self.vm.data_mask,
            )))
        }
    }

    /// `GAME_CLIENT_BEGIN(clientNum)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn client_begin(
        &mut self,
        host: &mut dyn GameVmHost,
        client_num: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = client_num;
        self.call(host, GameExport::GameClientBegin, &args)
    }

    /// `GAME_CLIENT_USERINFO_CHANGED(clientNum)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn client_userinfo_changed(
        &mut self,
        host: &mut dyn GameVmHost,
        client_num: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = client_num;
        self.call(host, GameExport::GameClientUserinfoChanged, &args)
    }

    /// `GAME_CLIENT_DISCONNECT(clientNum)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn client_disconnect(
        &mut self,
        host: &mut dyn GameVmHost,
        client_num: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = client_num;
        self.call(host, GameExport::GameClientDisconnect, &args)
    }

    /// `GAME_CLIENT_COMMAND(clientNum)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn client_command(
        &mut self,
        host: &mut dyn GameVmHost,
        client_num: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = client_num;
        self.call(host, GameExport::GameClientCommand, &args)
    }

    /// `GAME_CLIENT_THINK(clientNum)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn client_think(
        &mut self,
        host: &mut dyn GameVmHost,
        client_num: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = client_num;
        self.call(host, GameExport::GameClientThink, &args)
    }

    /// `GAME_RUN_FRAME(levelTime)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn run_frame(
        &mut self,
        host: &mut dyn GameVmHost,
        level_time: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = level_time;
        self.call(host, GameExport::GameRunFrame, &args)
    }

    /// `GAME_CONSOLE_COMMAND()`.
    ///
    /// Returns `Ok(true)` if the game module recognized and handled the command.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn console_command(&mut self, host: &mut dyn GameVmHost) -> Result<bool, VmError> {
        let handled = self.call(host, GameExport::GameConsoleCommand, &[0; 12])?;
        Ok(handled != 0)
    }

    /// `BOTAI_START_FRAME(time)`.
    ///
    /// # Errors
    ///
    /// Returns [`VmError`] from QVM execution.
    pub fn botai_start_frame(
        &mut self,
        host: &mut dyn GameVmHost,
        time: i32,
    ) -> Result<i32, VmError> {
        let mut args = [0_i32; 12];
        args[0] = time;
        self.call(host, GameExport::BotaiStartFrame, &args)
    }
}

// ============================================================================
// Server-side world/ClipMap helpers ported from `code/server/sv_game.c`
// ============================================================================

/// Synchronize a [`SharedEntity`] into `world`, link it into the sector tree,
/// and write the updated `s.solid`, `r.absmin`, `r.absmax`, `r.link_count`,
/// and `r.linked` fields back to `ent` (`SV_LinkEntity`).
pub fn sv_link_entity(world: &mut ServerWorld, cm: &ClipMap, ent: &mut SharedEntity) {
    let Ok(ent_num) = usize::try_from(ent.s.number) else {
        return;
    };
    let Some(sv_ent) = world.entities.get_mut(ent_num) else {
        return;
    };
    sync_shared_to_sv_entity(ent, sv_ent);
    world.link_entity(cm, ent_num);
    if let Some(updated) = world.entities.get(ent_num) {
        apply_sv_entity_to_shared(updated, ent);
    }
}

/// Unlink `ent` from `world` and clear `ent.r.linked` (`SV_UnlinkEntity`).
pub fn sv_unlink_entity(world: &mut ServerWorld, ent: &mut SharedEntity) {
    ent.r.linked = false;
    if let Ok(ent_num) = usize::try_from(ent.s.number) {
        world.unlink_entity(ent_num);
    }
}

/// Set inline brush model bounds and flags on `ent` from `cm`, then link it
/// into `world` (`SV_SetBrushModel`).
///
/// # Errors
///
/// Returns an error description when `name` does not start with `'*'` or
/// references an inline submodel outside `cm.models`.
pub fn sv_set_brush_model(
    world: &mut ServerWorld,
    cm: &ClipMap,
    ent: &mut SharedEntity,
    name: &str,
) -> Result<(), String> {
    let Some(rest) = name.strip_prefix('*') else {
        return Err(format!("SV_SetBrushModel: {name} isn't a brush model"));
    };
    let model_index = parse_c_atoi(rest);
    let Ok(idx) = usize::try_from(model_index) else {
        return Err(format!(
            "SV_SetBrushModel: bad inline model index {model_index}"
        ));
    };
    let Some(cmod) = cm.models.get(idx) else {
        return Err(format!(
            "SV_SetBrushModel: inline model {idx} out of range (count {})",
            cm.models.len()
        ));
    };
    ent.s.modelindex = model_index;
    ent.r.mins = cmod.mins;
    ent.r.maxs = cmod.maxs;
    ent.r.bmodel = true;
    ent.r.contents = -1;
    sv_link_entity(world, cm, ent);
    Ok(())
}

/// Check whether `p1` and `p2` are potentially visible to each other,
/// respecting area portal connectivity (`SV_inPVS`).
#[must_use]
pub fn sv_in_pvs(cm: &ClipMap, p1: [f32; 3], p2: [f32; 3]) -> bool {
    let Some(leaf1) = cm.point_leaf(p1, 0) else {
        return false;
    };
    let cluster1 = cm.leaf_cluster(leaf1).unwrap_or(-1);
    let area1 = cm.leafs.get(leaf1).map_or(-1, |leaf| leaf.area);
    let mask = cluster_pvs(cm, cluster1);

    let Some(leaf2) = cm.point_leaf(p2, 0) else {
        return false;
    };
    let cluster2 = cm.leaf_cluster(leaf2).unwrap_or(-1);
    let area2 = cm.leafs.get(leaf2).map_or(-1, |leaf| leaf.area);

    if !mask.is_empty() && !is_cluster_visible(mask, cluster2) {
        return false;
    }
    areas_connected(cm, area1, area2)
}

/// Check whether `p1` and `p2` are potentially visible to each other without
/// checking area portals (`SV_inPVSIgnorePortals`).
#[must_use]
pub fn sv_in_pvs_ignore_portals(cm: &ClipMap, p1: [f32; 3], p2: [f32; 3]) -> bool {
    let Some(leaf1) = cm.point_leaf(p1, 0) else {
        return false;
    };
    let cluster1 = cm.leaf_cluster(leaf1).unwrap_or(-1);
    let mask = cluster_pvs(cm, cluster1);

    let Some(leaf2) = cm.point_leaf(p2, 0) else {
        return false;
    };
    let cluster2 = cm.leaf_cluster(leaf2).unwrap_or(-1);

    mask.is_empty() || is_cluster_visible(mask, cluster2)
}

/// Open or close the area portal straddled by `ent` (`SV_AdjustAreaPortalState`).
pub fn sv_adjust_area_portal_state(
    world: &ServerWorld,
    cm: &mut ClipMap,
    ent: &SharedEntity,
    state: AreaPortalState,
) {
    let Ok(ent_num) = usize::try_from(ent.s.number) else {
        return;
    };
    let Some(sv_ent) = world.entities.get(ent_num) else {
        return;
    };
    if sv_ent.areanum2 == -1 {
        return;
    }
    let _ = adjust_area_portal_state(
        cm,
        sv_ent.areanum,
        sv_ent.areanum2,
        matches!(state, AreaPortalState::Open),
    );
}

/// Perform an exact intersection check between `mins..maxs` and `ent`
/// (`SV_EntityContact`).
#[must_use]
pub fn sv_entity_contact(
    cm: &ClipMap,
    mins: [f32; 3],
    maxs: [f32; 3],
    ent: &SharedEntity,
    shape: TraceShape,
) -> bool {
    if ent.r.bmodel {
        let Ok(model) = usize::try_from(ent.s.modelindex) else {
            return false;
        };
        let trace = transformed_box_trace(
            cm,
            [0.0; 3],
            [0.0; 3],
            mins,
            maxs,
            model,
            -1,
            ent.r.current_origin,
            ent.r.current_angles,
            matches!(shape, TraceShape::Capsule),
        );
        trace.startsolid
    } else {
        let ent_mins = [
            ent.r.current_origin[0] + ent.r.mins[0],
            ent.r.current_origin[1] + ent.r.mins[1],
            ent.r.current_origin[2] + ent.r.mins[2],
        ];
        let ent_maxs = [
            ent.r.current_origin[0] + ent.r.maxs[0],
            ent.r.current_origin[1] + ent.r.maxs[1],
            ent.r.current_origin[2] + ent.r.maxs[2],
        ];
        bounds_intersect(&mins, &maxs, &ent_mins, &ent_maxs)
    }
}

fn sync_shared_to_sv_entity(shared: &SharedEntity, sv_ent: &mut SvEntity) {
    sv_ent.mins = shared.r.mins;
    sv_ent.maxs = shared.r.maxs;
    sv_ent.origin = shared.r.current_origin;
    sv_ent.angles = shared.r.current_angles;
    sv_ent.contents = shared.r.contents;
    sv_ent.bmodel = shared.r.bmodel;
    sv_ent.model_index = shared.s.modelindex;
    sv_ent.sv_flags = shared.r.sv_flags;
    sv_ent.owner_num = shared.r.owner_num;
    sv_ent.link_count = shared.r.link_count;
    sv_ent.solid = shared.r.contents != 0;
}

fn apply_sv_entity_to_shared(sv_ent: &SvEntity, shared: &mut SharedEntity) {
    shared.s.solid = sv_ent.encoded_solid;
    shared.r.absmin = sv_ent.absmin;
    shared.r.absmax = sv_ent.absmax;
    shared.r.link_count = sv_ent.link_count;
    shared.r.linked = sv_ent.linked;
}

fn is_cluster_visible(pvs: &[u8], cluster: i32) -> bool {
    let Ok(cluster_usize) = usize::try_from(cluster) else {
        return false;
    };
    let byte_idx = cluster_usize >> 3;
    let bit_idx = cluster_usize & 7;
    pvs.get(byte_idx)
        .is_some_and(|&byte| (byte & (1_u8 << bit_idx)) != 0)
}

fn parse_c_atoi(input: &str) -> i32 {
    let trimmed = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, rest) = if let Some(s) = trimmed.strip_prefix('-') {
        (true, s)
    } else if let Some(s) = trimmed.strip_prefix('+') {
        (false, s)
    } else {
        (false, trimmed)
    };
    let mut acc = 0_i32;
    for byte in rest.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        let digit = i32::from(byte - b'0');
        acc = acc.wrapping_mul(10).wrapping_add(digit);
    }
    if negative { acc.wrapping_neg() } else { acc }
}

// ============================================================================
// Safe QVM memory marshaling helpers
// ============================================================================

fn bits_f32(v: i32) -> f32 {
    f32::from_ne_bytes(v.to_ne_bytes())
}

fn f32_bits(v: f32) -> i32 {
    i32::from_ne_bytes(v.to_ne_bytes())
}

fn masked_u32(ptr: i32, mask: u32) -> u32 {
    u32::from_ne_bytes(ptr.to_ne_bytes()) & mask
}

fn masked(ptr: i32, mask: u32) -> usize {
    usize::try_from(masked_u32(ptr, mask)).unwrap_or(0)
}

fn read_i32(image: &[u8], offset: usize) -> Option<i32> {
    let end = offset.checked_add(4)?;
    let bytes = image.get(offset..end)?;
    Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_f32(image: &[u8], offset: usize) -> Option<f32> {
    let end = offset.checked_add(4)?;
    let bytes = image.get(offset..end)?;
    Some(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_vec3_at(image: &[u8], offset: usize) -> Option<[f32; 3]> {
    Some([
        read_f32(image, offset)?,
        read_f32(image, offset.checked_add(4)?)?,
        read_f32(image, offset.checked_add(8)?)?,
    ])
}

fn read_vec3(image: &[u8], ptr: i32, mask: u32) -> Option<[f32; 3]> {
    if ptr == 0 {
        return None;
    }
    read_vec3_at(image, masked(ptr, mask))
}

fn read_mat3(image: &[u8], ptr: i32, mask: u32) -> Option<[[f32; 3]; 3]> {
    if ptr == 0 {
        return None;
    }
    let base = masked(ptr, mask);
    let mut mat = [[0.0_f32; 3]; 3];
    for (row_idx, row) in mat.iter_mut().enumerate() {
        for (col_idx, slot) in row.iter_mut().enumerate() {
            let off = base.checked_add((row_idx * 3 + col_idx) * 4)?;
            *slot = read_f32(image, off)?;
        }
    }
    Some(mat)
}

fn read_vec3_array(image: &[u8], ptr: i32, mask: u32, count: usize) -> Vec<[f32; 3]> {
    if ptr == 0 || count == 0 {
        return Vec::new();
    }
    let base = masked(ptr, mask);
    let mut points = Vec::with_capacity(count.min(4096));
    for i in 0..count {
        let Some(off) = base.checked_add(i.saturating_mul(12)) else {
            break;
        };
        let Some(pt) = read_vec3_at(image, off) else {
            break;
        };
        points.push(pt);
    }
    points
}

fn read_cstr(image: &[u8], ptr: i32, mask: u32) -> String {
    if ptr == 0 {
        return String::new();
    }
    let start = masked(ptr, mask);
    let mut out = Vec::new();
    if let Some(bytes) = image.get(start..) {
        for &byte in bytes {
            if byte == 0 {
                break;
            }
            out.push(byte);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_entity_state_at(image: &[u8], base: usize) -> Option<EntityState> {
    let end = base.checked_add(ENTITY_STATE_SIZE)?;
    image.get(base..end)?;
    let mut words = [0_i32; ENTITY_STATE_WORDS];
    for (i, slot) in words.iter_mut().enumerate() {
        *slot = read_i32(image, base + i * 4)?;
    }
    Some(EntityState::from_words(&words))
}

fn read_player_state_at(image: &[u8], base: usize) -> Option<PlayerState> {
    let end = base.checked_add(PLAYER_STATE_SIZE)?;
    image.get(base..end)?;
    let mut words = [0_i32; PLAYER_STATE_WORDS];
    for (i, slot) in words.iter_mut().enumerate() {
        *slot = read_i32(image, base + i * 4)?;
    }
    Some(PlayerState::from_words(&words))
}

fn read_shared_entity_at(image: &[u8], base: usize) -> Option<SharedEntity> {
    let end = base.checked_add(SHARED_ENTITY_SIZE)?;
    image.get(base..end)?;
    let s = read_entity_state_at(image, base)?;
    let r = EntityShared {
        linked: read_i32(image, base + OFF_R_LINKED)? != 0,
        link_count: read_i32(image, base + OFF_R_LINKCOUNT)?,
        sv_flags: read_i32(image, base + OFF_R_SVFLAGS)?,
        single_client: read_i32(image, base + OFF_R_SINGLECLIENT)?,
        bmodel: read_i32(image, base + OFF_R_BMODEL)? != 0,
        mins: read_vec3_at(image, base + OFF_R_MINS)?,
        maxs: read_vec3_at(image, base + OFF_R_MAXS)?,
        contents: read_i32(image, base + OFF_R_CONTENTS)?,
        absmin: read_vec3_at(image, base + OFF_R_ABSMIN)?,
        absmax: read_vec3_at(image, base + OFF_R_ABSMAX)?,
        current_origin: read_vec3_at(image, base + OFF_R_CURRENT_ORIGIN)?,
        current_angles: read_vec3_at(image, base + OFF_R_CURRENT_ANGLES)?,
        owner_num: read_i32(image, base + OFF_R_OWNERNUM)?,
    };
    Some(SharedEntity { s, r })
}

fn read_shared_entity(image: &[u8], ptr: i32, mask: u32) -> Option<SharedEntity> {
    if ptr == 0 {
        return None;
    }
    read_shared_entity_at(image, masked(ptr, mask))
}

fn write_bytes(image: &mut [u8], ptr: i32, mask: u32, data: &[u8]) {
    if ptr == 0 {
        return;
    }
    let start = masked(ptr, mask);
    let Some(slice) = image.get_mut(start..) else {
        return;
    };
    let n = data.len().min(slice.len());
    slice[..n].copy_from_slice(&data[..n]);
}

fn write_i32_at(image: &mut [u8], offset: usize, value: i32) {
    if let Some(end) = offset.checked_add(4)
        && let Some(dst) = image.get_mut(offset..end)
    {
        dst.copy_from_slice(&value.to_le_bytes());
    }
}

fn write_f32_at(image: &mut [u8], offset: usize, value: f32) {
    if let Some(end) = offset.checked_add(4)
        && let Some(dst) = image.get_mut(offset..end)
    {
        dst.copy_from_slice(&value.to_le_bytes());
    }
}

fn write_i32(image: &mut [u8], ptr: i32, mask: u32, value: i32) {
    write_bytes(image, ptr, mask, &value.to_le_bytes());
}

fn write_str(image: &mut [u8], ptr: i32, mask: u32, cap: i32, text: &str) {
    let cap = usize::try_from(cap.max(0)).unwrap_or(0);
    if cap == 0 || ptr == 0 {
        return;
    }
    let start = masked(ptr, mask);
    let Some(slice) = image.get_mut(start..) else {
        return;
    };
    let cap = cap.min(slice.len());
    if cap == 0 {
        return;
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap - 1);
    slice[..n].copy_from_slice(&bytes[..n]);
    slice[n] = 0;
}

fn write_str_at(image: &mut [u8], offset: usize, cap: usize, text: &str) {
    if cap == 0 {
        return;
    }
    let Some(end) = offset.checked_add(cap) else {
        return;
    };
    let Some(dst) = image.get_mut(offset..end) else {
        return;
    };
    dst.fill(0);
    let n = text.len().min(cap - 1);
    dst[..n].copy_from_slice(&text.as_bytes()[..n]);
}

fn write_vec3_at(image: &mut [u8], offset: usize, vec: [f32; 3]) {
    write_f32_at(image, offset, vec[0]);
    write_f32_at(image, offset.saturating_add(4), vec[1]);
    write_f32_at(image, offset.saturating_add(8), vec[2]);
}

fn write_mat3(image: &mut [u8], ptr: i32, mask: u32, mat: &[[f32; 3]; 3]) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    for (row_idx, row) in mat.iter().enumerate() {
        write_vec3_at(image, base.saturating_add(row_idx * 12), *row);
    }
}

fn write_vmcvar(image: &mut [u8], ptr: i32, mask: u32, cvar: &VmCvarState) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(end) = base.checked_add(VMCVAR_SIZE) else {
        return;
    };
    let Some(slice) = image.get_mut(base..end) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, cvar.handle);
    write_i32_at(image, base + 4, cvar.modification_count);
    write_f32_at(image, base + 8, cvar.value);
    write_i32_at(image, base + 12, cvar.integer);
    write_str_at(image, base + 16, 256, &cvar.string);
}

fn write_trace(image: &mut [u8], ptr: i32, mask: u32, tr: &TraceResult, entity_num: i32) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(end) = base.checked_add(TRACE_SIZE) else {
        return;
    };
    let Some(slice) = image.get_mut(base..end) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, i32::from(tr.allsolid));
    write_i32_at(image, base + 4, i32::from(tr.startsolid));
    write_f32_at(image, base + 8, tr.fraction);
    write_vec3_at(image, base + 12, tr.endpos);
    write_vec3_at(image, base + 24, tr.plane.normal);
    write_f32_at(image, base + 36, tr.plane.dist);
    if let Some(plane_meta) = image.get_mut(base + 40..base + 42) {
        let plane_type = if (tr.plane.normal[0] - 1.0).abs() < f32::EPSILON {
            0
        } else if (tr.plane.normal[1] - 1.0).abs() < f32::EPSILON {
            1
        } else if (tr.plane.normal[2] - 1.0).abs() < f32::EPSILON {
            2
        } else {
            3
        };
        plane_meta[0] = plane_type;
        plane_meta[1] = tr.plane.signbits;
    }
    write_i32_at(image, base + 44, tr.surface_flags);
    write_i32_at(image, base + 48, tr.contents);
    write_i32_at(image, base + 52, entity_num);
}

fn write_usercmd(image: &mut [u8], ptr: i32, mask: u32, cmd: &UserCmd) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(end) = base.checked_add(USERCMD_SIZE) else {
        return;
    };
    let Some(slice) = image.get_mut(base..end) else {
        return;
    };
    slice.fill(0);
    write_i32_at(image, base, cmd.server_time);
    write_i32_at(image, base + 4, cmd.angles[0]);
    write_i32_at(image, base + 8, cmd.angles[1]);
    write_i32_at(image, base + 12, cmd.angles[2]);
    write_i32_at(image, base + 16, cmd.buttons);
    if let Some(tail) = image.get_mut(base + 20..base + 24) {
        tail[0] = cmd.weapon;
        tail[1] = cmd.forward_move.to_ne_bytes()[0];
        tail[2] = cmd.right_move.to_ne_bytes()[0];
        tail[3] = cmd.up_move.to_ne_bytes()[0];
    }
}

fn write_qtime(image: &mut [u8], ptr: i32, mask: u32, t: &QTime) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    let Some(end) = base.checked_add(QTIME_SIZE) else {
        return;
    };
    if image.get(base..end).is_none() {
        return;
    }
    write_i32_at(image, base, t.tm_sec);
    write_i32_at(image, base + 4, t.tm_min);
    write_i32_at(image, base + 8, t.tm_hour);
    write_i32_at(image, base + 12, t.tm_mday);
    write_i32_at(image, base + 16, t.tm_mon);
    write_i32_at(image, base + 20, t.tm_year);
    write_i32_at(image, base + 24, t.tm_wday);
    write_i32_at(image, base + 28, t.tm_yday);
    write_i32_at(image, base + 32, t.tm_isdst);
}

fn write_link_fields(image: &mut [u8], ptr: i32, mask: u32, ent: &SharedEntity) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    if base
        .checked_add(SHARED_ENTITY_SIZE)
        .is_none_or(|end| end > image.len())
    {
        return;
    }
    write_i32_at(image, base + OFF_S_SOLID, ent.s.solid);
    write_i32_at(image, base + OFF_R_LINKED, i32::from(ent.r.linked));
    write_i32_at(image, base + OFF_R_LINKCOUNT, ent.r.link_count);
    write_vec3_at(image, base + OFF_R_ABSMIN, ent.r.absmin);
    write_vec3_at(image, base + OFF_R_ABSMAX, ent.r.absmax);
}

fn write_brush_model_fields(image: &mut [u8], ptr: i32, mask: u32, ent: &SharedEntity) {
    if ptr == 0 {
        return;
    }
    let base = masked(ptr, mask);
    if base
        .checked_add(SHARED_ENTITY_SIZE)
        .is_none_or(|end| end > image.len())
    {
        return;
    }
    write_i32_at(image, base + OFF_S_MODELINDEX, ent.s.modelindex);
    write_i32_at(image, base + OFF_R_BMODEL, i32::from(ent.r.bmodel));
    write_vec3_at(image, base + OFF_R_MINS, ent.r.mins);
    write_vec3_at(image, base + OFF_R_MAXS, ent.r.maxs);
    write_i32_at(image, base + OFF_R_CONTENTS, ent.r.contents);
    write_link_fields(image, ptr, mask, ent);
}

fn write_file_list(image: &mut [u8], ptr: i32, mask: u32, cap: i32, files: &[String]) -> i32 {
    let bufsize = usize::try_from(cap.max(0)).unwrap_or(0);
    if ptr == 0 || bufsize == 0 {
        return 0;
    }
    let base = masked(ptr, mask);
    if base >= image.len() {
        return 0;
    }
    let max_len = bufsize.min(image.len() - base);
    image[base] = 0;
    let mut total = 0_usize;
    let mut count = 0_i32;
    for name in files {
        let bytes = name.as_bytes();
        let entry_len = bytes.len().saturating_add(1);
        if total.saturating_add(entry_len).saturating_add(1) >= max_len {
            break;
        }
        let dst_start = base + total;
        image[dst_start..dst_start + bytes.len()].copy_from_slice(bytes);
        image[dst_start + bytes.len()] = 0;
        total += entry_len;
        count += 1;
    }
    if total < max_len {
        image[base + total] = 0;
    }
    count
}

// ============================================================================
// Syscall dispatcher (`SV_GameSystemCalls`)
// ============================================================================

#[expect(
    clippy::too_many_lines,
    reason = "central game syscall dispatcher mirrors SV_GameSystemCalls"
)]
fn dispatch_syscall(
    host: &mut dyn GameVmHost,
    game_data: &mut Option<GameDataLayout>,
    parms: &mut [i32; 16],
    image: &mut [u8],
    mask: u32,
) -> i32 {
    let Ok(import) = GameImport::try_from(parms[0]) else {
        return host.unknown_syscall(parms[0], parms);
    };
    match import {
        GameImport::GPrint => {
            host.print(&read_cstr(image, parms[1], mask));
            0
        }
        GameImport::GError => {
            host.error(&read_cstr(image, parms[1], mask));
            0
        }
        GameImport::GMilliseconds => host.milliseconds(),
        GameImport::GCvarRegister => {
            let name = read_cstr(image, parms[2], mask);
            let default_value = read_cstr(image, parms[3], mask);
            let state = host.cvar_register(&name, &default_value, parms[4]);
            write_vmcvar(image, parms[1], mask, &state);
            0
        }
        GameImport::GCvarUpdate => {
            if parms[1] != 0
                && let Some(handle) = read_i32(image, masked(parms[1], mask))
                && let Some(state) = host.cvar_update(handle)
            {
                write_vmcvar(image, parms[1], mask, &state);
            }
            0
        }
        GameImport::GCvarSet => {
            let name = read_cstr(image, parms[1], mask);
            let value = read_cstr(image, parms[2], mask);
            host.cvar_set(&name, &value);
            0
        }
        GameImport::GCvarVariableIntegerValue => {
            let name = read_cstr(image, parms[1], mask);
            host.cvar_variable_integer_value(&name)
        }
        GameImport::GCvarVariableStringBuffer => {
            let name = read_cstr(image, parms[1], mask);
            let value = host.cvar_variable_string(&name);
            write_str(image, parms[2], mask, parms[3], &value);
            0
        }
        GameImport::GArgc => host.argc(),
        GameImport::GArgv => {
            let text = host.argv(parms[1]);
            write_str(image, parms[2], mask, parms[3], &text);
            0
        }
        GameImport::GFsFopenFile => {
            let path = read_cstr(image, parms[1], mask);
            let (len, handle) = host.fs_fopen_file(&path, parms[3]);
            if parms[2] != 0 {
                write_i32(image, parms[2], mask, handle);
            } else if handle != 0 {
                host.fs_fclose_file(handle);
            }
            len
        }
        GameImport::GFsRead => {
            let cap = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let data = host.fs_read(parms[3], cap);
            write_bytes(image, parms[1], mask, &data);
            0
        }
        GameImport::GFsWrite => {
            let len = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let start = masked(parms[1], mask);
            let slice = image
                .get(start..start.saturating_add(len))
                .unwrap_or(&[][..]);
            let _ = host.fs_write(parms[3], slice);
            0
        }
        GameImport::GFsFcloseFile => {
            host.fs_fclose_file(parms[1]);
            0
        }
        GameImport::GFsGetFileList => {
            let path = read_cstr(image, parms[1], mask);
            let ext = read_cstr(image, parms[2], mask);
            let files = host.fs_get_file_list(&path, &ext);
            write_file_list(image, parms[3], mask, parms[4], &files)
        }
        GameImport::GFsSeek => host.fs_seek(parms[1], parms[2], parms[3]),
        GameImport::GSendConsoleCommand => {
            let text = read_cstr(image, parms[2], mask);
            host.send_console_command(parms[1], &text);
            0
        }
        GameImport::GLocateGameData => {
            let layout = GameDataLayout {
                gentities_ptr: masked_u32(parms[1], mask),
                num_entities: parms[2].max(0),
                gentity_size: usize::try_from(parms[3].max(0)).unwrap_or(0),
                game_clients_ptr: masked_u32(parms[4], mask),
                game_client_size: usize::try_from(parms[5].max(0)).unwrap_or(0),
            };
            *game_data = Some(layout);
            host.locate_game_data(layout);
            0
        }
        GameImport::GDropClient => {
            let reason = read_cstr(image, parms[2], mask);
            host.drop_client(parms[1], &reason);
            0
        }
        GameImport::GSendServerCommand => {
            let text = read_cstr(image, parms[2], mask);
            host.send_server_command(parms[1], &text);
            0
        }
        GameImport::GSetConfigstring => {
            let value = read_cstr(image, parms[2], mask);
            host.set_configstring(parms[1], &value);
            0
        }
        GameImport::GGetConfigstring => {
            let value = host.get_configstring(parms[1]);
            write_str(image, parms[2], mask, parms[3], &value);
            0
        }
        GameImport::GGetUserinfo => {
            let value = host.get_userinfo(parms[1]);
            write_str(image, parms[2], mask, parms[3], &value);
            0
        }
        GameImport::GSetUserinfo => {
            let value = read_cstr(image, parms[2], mask);
            host.set_userinfo(parms[1], &value);
            0
        }
        GameImport::GGetServerinfo => {
            let value = host.get_serverinfo();
            write_str(image, parms[1], mask, parms[2], &value);
            0
        }
        GameImport::GSetBrushModel => {
            if let Some(mut ent) = read_shared_entity(image, parms[1], mask) {
                let name = read_cstr(image, parms[2], mask);
                host.set_brush_model(&mut ent, &name);
                write_brush_model_fields(image, parms[1], mask, &ent);
            }
            0
        }
        GameImport::GTrace | GameImport::GTraceCapsule => {
            let shape = if import == GameImport::GTraceCapsule {
                TraceShape::Capsule
            } else {
                TraceShape::Box
            };
            let start = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let mins = read_vec3(image, parms[3], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[4], mask).unwrap_or([0.0; 3]);
            let end = read_vec3(image, parms[5], mask).unwrap_or([0.0; 3]);
            let (tr, ent_num) = host.trace(start, mins, maxs, end, parms[6], parms[7], shape);
            write_trace(image, parms[1], mask, &tr, ent_num);
            0
        }
        GameImport::GPointContents => {
            let point = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            host.point_contents(point, parms[2])
        }
        GameImport::GInPvs => {
            let p1 = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let p2 = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            i32::from(host.in_pvs(p1, p2))
        }
        GameImport::GInPvsIgnorePortals => {
            let p1 = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let p2 = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            i32::from(host.in_pvs_ignore_portals(p1, p2))
        }
        GameImport::GAdjustAreaPortalState => {
            if let Some(ent) = read_shared_entity(image, parms[1], mask) {
                host.adjust_area_portal_state(&ent, AreaPortalState::from_qboolean(parms[2]));
            }
            0
        }
        GameImport::GAreasConnected => i32::from(host.areas_connected(parms[1], parms[2])),
        GameImport::GLinkEntity => {
            if let Some(mut ent) = read_shared_entity(image, parms[1], mask) {
                host.link_entity(&mut ent);
                write_link_fields(image, parms[1], mask, &ent);
            }
            0
        }
        GameImport::GUnlinkEntity => {
            if let Some(mut ent) = read_shared_entity(image, parms[1], mask) {
                ent.r.linked = false;
                host.unlink_entity(&mut ent);
                let base = masked(parms[1], mask);
                if base
                    .checked_add(SHARED_ENTITY_SIZE)
                    .is_some_and(|end| end <= image.len())
                {
                    write_i32_at(image, base + OFF_R_LINKED, i32::from(ent.r.linked));
                }
            }
            0
        }
        GameImport::GEntitiesInBox => {
            let mins = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let max_count = usize::try_from(parms[4].max(0)).unwrap_or(0);
            let ents = host.entities_in_box(mins, maxs, max_count);
            let mut written = 0_usize;
            if parms[3] != 0 {
                let list_base = masked(parms[3], mask);
                for (i, &ent_num) in ents.iter().take(max_count).enumerate() {
                    let Some(off) = list_base.checked_add(i.saturating_mul(4)) else {
                        break;
                    };
                    if off.checked_add(4).is_none_or(|end| end > image.len()) {
                        break;
                    }
                    write_i32_at(image, off, ent_num);
                    written += 1;
                }
            }
            i32::try_from(written).unwrap_or(0)
        }
        GameImport::GEntityContact | GameImport::GEntityContactCapsule => {
            let shape = if import == GameImport::GEntityContactCapsule {
                TraceShape::Capsule
            } else {
                TraceShape::Box
            };
            let mins = read_vec3(image, parms[1], mask).unwrap_or([0.0; 3]);
            let maxs = read_vec3(image, parms[2], mask).unwrap_or([0.0; 3]);
            let Some(ent) = read_shared_entity(image, parms[3], mask) else {
                return 0;
            };
            i32::from(host.entity_contact(mins, maxs, &ent, shape))
        }
        GameImport::GBotAllocateClient => host.bot_allocate_client(),
        GameImport::GBotFreeClient => {
            host.bot_free_client(parms[1]);
            0
        }
        GameImport::GGetUsercmd => {
            let cmd = host.get_usercmd(parms[1]).unwrap_or_default();
            write_usercmd(image, parms[2], mask, &cmd);
            0
        }
        GameImport::GGetEntityToken => {
            if let Some(token) = host.get_entity_token() {
                write_str(image, parms[1], mask, parms[2], &token);
                1
            } else {
                write_str(image, parms[1], mask, parms[2], "");
                0
            }
        }
        GameImport::GDebugPolygonCreate => {
            let num_points = usize::try_from(parms[2].max(0)).unwrap_or(0);
            let points = read_vec3_array(image, parms[3], mask, num_points);
            host.debug_polygon_create(parms[1], &points)
        }
        GameImport::GDebugPolygonDelete => {
            host.debug_polygon_delete(parms[1]);
            0
        }
        GameImport::GRealTime => {
            let (timestamp, qtime) = host.real_time();
            write_qtime(image, parms[1], mask, &qtime);
            timestamp
        }
        GameImport::GSnapVector => {
            if let Some(v) = read_vec3(image, parms[1], mask) {
                write_vec3_at(
                    image,
                    masked(parms[1], mask),
                    [
                        v[0].round_ties_even(),
                        v[1].round_ties_even(),
                        v[2].round_ties_even(),
                    ],
                );
            }
            0
        }
        GameImport::GMemset => {
            if parms[1] != 0 {
                let base = masked(parms[1], mask);
                let value = u8::try_from(parms[2] & 0xff).unwrap_or(0);
                let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
                if let Some(end) = base.checked_add(len)
                    && let Some(slice) = image.get_mut(base..end)
                {
                    slice.fill(value);
                }
            }
            0
        }
        GameImport::GMemcpy => {
            if parms[1] != 0 && parms[2] != 0 {
                let dst = masked(parms[1], mask);
                let src = masked(parms[2], mask);
                let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
                if let (Some(dst_end), Some(src_end)) = (dst.checked_add(len), src.checked_add(len))
                    && dst_end <= image.len()
                    && src_end <= image.len()
                {
                    image.copy_within(src..src_end, dst);
                }
            }
            0
        }
        GameImport::GStrncpy => {
            if parms[1] != 0 && parms[2] != 0 {
                let dst = masked(parms[1], mask);
                let src = masked(parms[2], mask);
                let len = usize::try_from(parms[3].max(0)).unwrap_or(0);
                if dst.checked_add(len).is_some_and(|end| end <= image.len()) {
                    for i in 0..len {
                        let byte = image.get(src.saturating_add(i)).copied().unwrap_or(0);
                        image[dst + i] = byte;
                        if byte == 0 {
                            if let Some(tail) = image.get_mut(dst + i + 1..dst + len) {
                                tail.fill(0);
                            }
                            break;
                        }
                    }
                }
            }
            parms[1]
        }
        GameImport::GSin => f32_bits(bits_f32(parms[1]).sin()),
        GameImport::GCos => f32_bits(bits_f32(parms[1]).cos()),
        GameImport::GAtan2 => f32_bits(bits_f32(parms[1]).atan2(bits_f32(parms[2]))),
        GameImport::GSqrt => f32_bits(bits_f32(parms[1]).sqrt()),
        GameImport::GMatrixMultiply => {
            if let (Some(in1), Some(in2)) = (
                read_mat3(image, parms[1], mask),
                read_mat3(image, parms[2], mask),
            ) {
                let out = matrix_multiply(&in1, &in2);
                write_mat3(image, parms[3], mask, &out);
            }
            0
        }
        GameImport::GAngleVectors => {
            if let Some(angles) = read_vec3(image, parms[1], mask) {
                let (forward, right, up) = angle_vectors(&angles);
                if parms[2] != 0 {
                    write_vec3_at(image, masked(parms[2], mask), forward);
                }
                if parms[3] != 0 {
                    write_vec3_at(image, masked(parms[3], mask), right);
                }
                if parms[4] != 0 {
                    write_vec3_at(image, masked(parms[4], mask), up);
                }
            }
            0
        }
        GameImport::GPerpendicularVector => {
            if parms[1] != 0
                && let Some(src) = read_vec3(image, parms[2], mask)
            {
                let dst = perpendicular_vector(&src);
                write_vec3_at(image, masked(parms[1], mask), dst);
            }
            0
        }
        GameImport::GFloor => f32_bits(bits_f32(parms[1]).floor()),
        GameImport::GCeil => f32_bits(bits_f32(parms[1]).ceil()),
        GameImport::GTestPrintInt => {
            let label = read_cstr(image, parms[1], mask);
            host.print(&format!("{label}{}", parms[2]));
            0
        }
        GameImport::GTestPrintFloat => {
            let label = read_cstr(image, parms[1], mask);
            host.print(&format!("{label}{}", bits_f32(parms[2])));
            0
        }
    }
}
