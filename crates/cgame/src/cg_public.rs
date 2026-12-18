//! Public `cgame` QVM API constants, syscall enums, and snapshot/gamestate types
//! (`code/cgame/cg_public.h`).

use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::types::MAX_MAP_AREA_BYTES;

/// `CGAME_IMPORT_API_VERSION`.
pub const CGAME_IMPORT_API_VERSION: i32 = 4;

/// `MAX_ENTITIES_IN_SNAPSHOT`.
pub const MAX_ENTITIES_IN_SNAPSHOT: usize = 256;

/// `CMD_BACKUP` — number of buffered `usercmd_t` entries.
pub const CMD_BACKUP: usize = 64;

/// `CMD_MASK` — ring-buffer mask for `usercmd_t` lookup.
pub const CMD_MASK: usize = CMD_BACKUP - 1;

/// `MAX_CONFIGSTRINGS`.
pub const MAX_CONFIGSTRINGS: usize = 1024;

/// `MAX_GAMESTATE_CHARS`.
pub const MAX_GAMESTATE_CHARS: usize = 16000;

/// Event types passed to `CG_EVENT_HANDLING`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum CgameEvent {
    #[default]
    None = 0,
    TeamMenu = 1,
    Scoreboard = 2,
    EditHud = 3,
}

impl CgameEvent {
    /// Convert to the QVM integer representation.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::None => 0,
            Self::TeamMenu => 1,
            Self::Scoreboard => 2,
            Self::EditHud => 3,
        }
    }
}

impl TryFrom<i32> for CgameEvent {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::TeamMenu),
            2 => Ok(Self::Scoreboard),
            3 => Ok(Self::EditHud),
            other => Err(other),
        }
    }
}

/// Functions exported by the `cgame` QVM (`cgameExport_t`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum CgameExport {
    CgInit = 0,
    CgShutdown = 1,
    CgConsoleCommand = 2,
    CgDrawActiveFrame = 3,
    CgCrosshairPlayer = 4,
    CgLastAttacker = 5,
    CgKeyEvent = 6,
    CgMouseEvent = 7,
    CgEventHandling = 8,
}

impl CgameExport {
    /// Convert to the QVM `vmMain` command integer.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::CgInit => 0,
            Self::CgShutdown => 1,
            Self::CgConsoleCommand => 2,
            Self::CgDrawActiveFrame => 3,
            Self::CgCrosshairPlayer => 4,
            Self::CgLastAttacker => 5,
            Self::CgKeyEvent => 6,
            Self::CgMouseEvent => 7,
            Self::CgEventHandling => 8,
        }
    }
}

impl TryFrom<i32> for CgameExport {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::CgInit),
            1 => Ok(Self::CgShutdown),
            2 => Ok(Self::CgConsoleCommand),
            3 => Ok(Self::CgDrawActiveFrame),
            4 => Ok(Self::CgCrosshairPlayer),
            5 => Ok(Self::CgLastAttacker),
            6 => Ok(Self::CgKeyEvent),
            7 => Ok(Self::CgMouseEvent),
            8 => Ok(Self::CgEventHandling),
            other => Err(other),
        }
    }
}

/// Syscalls imported by the `cgame` QVM (`cgameImport_t`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum CgameImport {
    CgPrint = 0,
    CgError = 1,
    CgMilliseconds = 2,
    CgCvarRegister = 3,
    CgCvarUpdate = 4,
    CgCvarSet = 5,
    CgCvarVariableStringBuffer = 6,
    CgArgc = 7,
    CgArgv = 8,
    CgArgs = 9,
    CgFsFopenFile = 10,
    CgFsRead = 11,
    CgFsWrite = 12,
    CgFsFcloseFile = 13,
    CgSendConsoleCommand = 14,
    CgAddCommand = 15,
    CgSendClientCommand = 16,
    CgUpdateScreen = 17,
    CgCmLoadMap = 18,
    CgCmNumInlineModels = 19,
    CgCmInlineModel = 20,
    CgCmLoadModel = 21,
    CgCmTempBoxModel = 22,
    CgCmPointContents = 23,
    CgCmTransformedPointContents = 24,
    CgCmBoxTrace = 25,
    CgCmTransformedBoxTrace = 26,
    CgCmMarkFragments = 27,
    CgSStartSound = 28,
    CgSStartLocalSound = 29,
    CgSClearLoopingSounds = 30,
    CgSAddLoopingSound = 31,
    CgSUpdateEntityPosition = 32,
    CgSRespatialize = 33,
    CgSRegisterSound = 34,
    CgSStartBackgroundTrack = 35,
    CgRLoadWorldMap = 36,
    CgRRegisterModel = 37,
    CgRRegisterSkin = 38,
    CgRRegisterShader = 39,
    CgRClearScene = 40,
    CgRAddRefEntityToScene = 41,
    CgRAddPolyToScene = 42,
    CgRAddLightToScene = 43,
    CgRRenderScene = 44,
    CgRSetColor = 45,
    CgRDrawStretchPic = 46,
    CgRModelBounds = 47,
    CgRLerpTag = 48,
    CgGetGlconfig = 49,
    CgGetGameState = 50,
    CgGetCurrentSnapshotNumber = 51,
    CgGetSnapshot = 52,
    CgGetServerCommand = 53,
    CgGetCurrentCmdNumber = 54,
    CgGetUserCmd = 55,
    CgSetUserCmdValue = 56,
    CgRRegisterShaderNoMip = 57,
    CgMemoryRemaining = 58,
    CgRRegisterFont = 59,
    CgKeyIsDown = 60,
    CgKeyGetCatcher = 61,
    CgKeySetCatcher = 62,
    CgKeyGetKey = 63,
    CgPcAddGlobalDefine = 64,
    CgPcLoadSource = 65,
    CgPcFreeSource = 66,
    CgPcReadToken = 67,
    CgPcSourceFileAndLine = 68,
    CgSStopBackgroundTrack = 69,
    CgRealTime = 70,
    CgSnapVector = 71,
    CgRemoveCommand = 72,
    CgRLightForPoint = 73,
    CgCinPlayCinematic = 74,
    CgCinStopCinematic = 75,
    CgCinRunCinematic = 76,
    CgCinDrawCinematic = 77,
    CgCinSetExtents = 78,
    CgRRemapShader = 79,
    CgSAddRealLoopingSound = 80,
    CgSStopLoopingSound = 81,
    CgCmTempCapsuleModel = 82,
    CgCmCapsuleTrace = 83,
    CgCmTransformedCapsuleTrace = 84,
    CgRAddAdditiveLightToScene = 85,
    CgGetEntityToken = 86,
    CgRAddPolysToScene = 87,
    CgRInPvs = 88,
    CgFsSeek = 89,
    CgMemset = 100,
    CgMemcpy = 101,
    CgStrncpy = 102,
    CgSin = 103,
    CgCos = 104,
    CgAtan2 = 105,
    CgSqrt = 106,
    CgFloor = 107,
    CgCeil = 108,
    CgTestPrintInt = 109,
    CgTestPrintFloat = 110,
    CgAcos = 111,
}

impl CgameImport {
    /// Convert to the QVM syscall integer.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "1:1 mapping of all 102 cgameImport_t variants"
    )]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::CgPrint => 0,
            Self::CgError => 1,
            Self::CgMilliseconds => 2,
            Self::CgCvarRegister => 3,
            Self::CgCvarUpdate => 4,
            Self::CgCvarSet => 5,
            Self::CgCvarVariableStringBuffer => 6,
            Self::CgArgc => 7,
            Self::CgArgv => 8,
            Self::CgArgs => 9,
            Self::CgFsFopenFile => 10,
            Self::CgFsRead => 11,
            Self::CgFsWrite => 12,
            Self::CgFsFcloseFile => 13,
            Self::CgSendConsoleCommand => 14,
            Self::CgAddCommand => 15,
            Self::CgSendClientCommand => 16,
            Self::CgUpdateScreen => 17,
            Self::CgCmLoadMap => 18,
            Self::CgCmNumInlineModels => 19,
            Self::CgCmInlineModel => 20,
            Self::CgCmLoadModel => 21,
            Self::CgCmTempBoxModel => 22,
            Self::CgCmPointContents => 23,
            Self::CgCmTransformedPointContents => 24,
            Self::CgCmBoxTrace => 25,
            Self::CgCmTransformedBoxTrace => 26,
            Self::CgCmMarkFragments => 27,
            Self::CgSStartSound => 28,
            Self::CgSStartLocalSound => 29,
            Self::CgSClearLoopingSounds => 30,
            Self::CgSAddLoopingSound => 31,
            Self::CgSUpdateEntityPosition => 32,
            Self::CgSRespatialize => 33,
            Self::CgSRegisterSound => 34,
            Self::CgSStartBackgroundTrack => 35,
            Self::CgRLoadWorldMap => 36,
            Self::CgRRegisterModel => 37,
            Self::CgRRegisterSkin => 38,
            Self::CgRRegisterShader => 39,
            Self::CgRClearScene => 40,
            Self::CgRAddRefEntityToScene => 41,
            Self::CgRAddPolyToScene => 42,
            Self::CgRAddLightToScene => 43,
            Self::CgRRenderScene => 44,
            Self::CgRSetColor => 45,
            Self::CgRDrawStretchPic => 46,
            Self::CgRModelBounds => 47,
            Self::CgRLerpTag => 48,
            Self::CgGetGlconfig => 49,
            Self::CgGetGameState => 50,
            Self::CgGetCurrentSnapshotNumber => 51,
            Self::CgGetSnapshot => 52,
            Self::CgGetServerCommand => 53,
            Self::CgGetCurrentCmdNumber => 54,
            Self::CgGetUserCmd => 55,
            Self::CgSetUserCmdValue => 56,
            Self::CgRRegisterShaderNoMip => 57,
            Self::CgMemoryRemaining => 58,
            Self::CgRRegisterFont => 59,
            Self::CgKeyIsDown => 60,
            Self::CgKeyGetCatcher => 61,
            Self::CgKeySetCatcher => 62,
            Self::CgKeyGetKey => 63,
            Self::CgPcAddGlobalDefine => 64,
            Self::CgPcLoadSource => 65,
            Self::CgPcFreeSource => 66,
            Self::CgPcReadToken => 67,
            Self::CgPcSourceFileAndLine => 68,
            Self::CgSStopBackgroundTrack => 69,
            Self::CgRealTime => 70,
            Self::CgSnapVector => 71,
            Self::CgRemoveCommand => 72,
            Self::CgRLightForPoint => 73,
            Self::CgCinPlayCinematic => 74,
            Self::CgCinStopCinematic => 75,
            Self::CgCinRunCinematic => 76,
            Self::CgCinDrawCinematic => 77,
            Self::CgCinSetExtents => 78,
            Self::CgRRemapShader => 79,
            Self::CgSAddRealLoopingSound => 80,
            Self::CgSStopLoopingSound => 81,
            Self::CgCmTempCapsuleModel => 82,
            Self::CgCmCapsuleTrace => 83,
            Self::CgCmTransformedCapsuleTrace => 84,
            Self::CgRAddAdditiveLightToScene => 85,
            Self::CgGetEntityToken => 86,
            Self::CgRAddPolysToScene => 87,
            Self::CgRInPvs => 88,
            Self::CgFsSeek => 89,
            Self::CgMemset => 100,
            Self::CgMemcpy => 101,
            Self::CgStrncpy => 102,
            Self::CgSin => 103,
            Self::CgCos => 104,
            Self::CgAtan2 => 105,
            Self::CgSqrt => 106,
            Self::CgFloor => 107,
            Self::CgCeil => 108,
            Self::CgTestPrintInt => 109,
            Self::CgTestPrintFloat => 110,
            Self::CgAcos => 111,
        }
    }
}

impl TryFrom<i32> for CgameImport {
    type Error = i32;

    #[expect(
        clippy::too_many_lines,
        reason = "1:1 mapping of all 102 cgameImport_t variants"
    )]
    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::CgPrint),
            1 => Ok(Self::CgError),
            2 => Ok(Self::CgMilliseconds),
            3 => Ok(Self::CgCvarRegister),
            4 => Ok(Self::CgCvarUpdate),
            5 => Ok(Self::CgCvarSet),
            6 => Ok(Self::CgCvarVariableStringBuffer),
            7 => Ok(Self::CgArgc),
            8 => Ok(Self::CgArgv),
            9 => Ok(Self::CgArgs),
            10 => Ok(Self::CgFsFopenFile),
            11 => Ok(Self::CgFsRead),
            12 => Ok(Self::CgFsWrite),
            13 => Ok(Self::CgFsFcloseFile),
            14 => Ok(Self::CgSendConsoleCommand),
            15 => Ok(Self::CgAddCommand),
            16 => Ok(Self::CgSendClientCommand),
            17 => Ok(Self::CgUpdateScreen),
            18 => Ok(Self::CgCmLoadMap),
            19 => Ok(Self::CgCmNumInlineModels),
            20 => Ok(Self::CgCmInlineModel),
            21 => Ok(Self::CgCmLoadModel),
            22 => Ok(Self::CgCmTempBoxModel),
            23 => Ok(Self::CgCmPointContents),
            24 => Ok(Self::CgCmTransformedPointContents),
            25 => Ok(Self::CgCmBoxTrace),
            26 => Ok(Self::CgCmTransformedBoxTrace),
            27 => Ok(Self::CgCmMarkFragments),
            28 => Ok(Self::CgSStartSound),
            29 => Ok(Self::CgSStartLocalSound),
            30 => Ok(Self::CgSClearLoopingSounds),
            31 => Ok(Self::CgSAddLoopingSound),
            32 => Ok(Self::CgSUpdateEntityPosition),
            33 => Ok(Self::CgSRespatialize),
            34 => Ok(Self::CgSRegisterSound),
            35 => Ok(Self::CgSStartBackgroundTrack),
            36 => Ok(Self::CgRLoadWorldMap),
            37 => Ok(Self::CgRRegisterModel),
            38 => Ok(Self::CgRRegisterSkin),
            39 => Ok(Self::CgRRegisterShader),
            40 => Ok(Self::CgRClearScene),
            41 => Ok(Self::CgRAddRefEntityToScene),
            42 => Ok(Self::CgRAddPolyToScene),
            43 => Ok(Self::CgRAddLightToScene),
            44 => Ok(Self::CgRRenderScene),
            45 => Ok(Self::CgRSetColor),
            46 => Ok(Self::CgRDrawStretchPic),
            47 => Ok(Self::CgRModelBounds),
            48 => Ok(Self::CgRLerpTag),
            49 => Ok(Self::CgGetGlconfig),
            50 => Ok(Self::CgGetGameState),
            51 => Ok(Self::CgGetCurrentSnapshotNumber),
            52 => Ok(Self::CgGetSnapshot),
            53 => Ok(Self::CgGetServerCommand),
            54 => Ok(Self::CgGetCurrentCmdNumber),
            55 => Ok(Self::CgGetUserCmd),
            56 => Ok(Self::CgSetUserCmdValue),
            57 => Ok(Self::CgRRegisterShaderNoMip),
            58 => Ok(Self::CgMemoryRemaining),
            59 => Ok(Self::CgRRegisterFont),
            60 => Ok(Self::CgKeyIsDown),
            61 => Ok(Self::CgKeyGetCatcher),
            62 => Ok(Self::CgKeySetCatcher),
            63 => Ok(Self::CgKeyGetKey),
            64 => Ok(Self::CgPcAddGlobalDefine),
            65 => Ok(Self::CgPcLoadSource),
            66 => Ok(Self::CgPcFreeSource),
            67 => Ok(Self::CgPcReadToken),
            68 => Ok(Self::CgPcSourceFileAndLine),
            69 => Ok(Self::CgSStopBackgroundTrack),
            70 => Ok(Self::CgRealTime),
            71 => Ok(Self::CgSnapVector),
            72 => Ok(Self::CgRemoveCommand),
            73 => Ok(Self::CgRLightForPoint),
            74 => Ok(Self::CgCinPlayCinematic),
            75 => Ok(Self::CgCinStopCinematic),
            76 => Ok(Self::CgCinRunCinematic),
            77 => Ok(Self::CgCinDrawCinematic),
            78 => Ok(Self::CgCinSetExtents),
            79 => Ok(Self::CgRRemapShader),
            80 => Ok(Self::CgSAddRealLoopingSound),
            81 => Ok(Self::CgSStopLoopingSound),
            82 => Ok(Self::CgCmTempCapsuleModel),
            83 => Ok(Self::CgCmCapsuleTrace),
            84 => Ok(Self::CgCmTransformedCapsuleTrace),
            85 => Ok(Self::CgRAddAdditiveLightToScene),
            86 => Ok(Self::CgGetEntityToken),
            87 => Ok(Self::CgRAddPolysToScene),
            88 => Ok(Self::CgRInPvs),
            89 => Ok(Self::CgFsSeek),
            100 => Ok(Self::CgMemset),
            101 => Ok(Self::CgMemcpy),
            102 => Ok(Self::CgStrncpy),
            103 => Ok(Self::CgSin),
            104 => Ok(Self::CgCos),
            105 => Ok(Self::CgAtan2),
            106 => Ok(Self::CgSqrt),
            107 => Ok(Self::CgFloor),
            108 => Ok(Self::CgCeil),
            109 => Ok(Self::CgTestPrintInt),
            110 => Ok(Self::CgTestPrintFloat),
            111 => Ok(Self::CgAcos),
            other => Err(other),
        }
    }
}

/// Client-game view of a server snapshot (`snapshot_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct CgameSnapshot {
    pub snap_flags: i32,
    pub ping: i32,
    pub server_time: i32,
    pub areamask: [u8; MAX_MAP_AREA_BYTES],
    pub ps: PlayerState,
    pub entities: Vec<EntityState>,
    pub num_server_commands: i32,
    pub server_command_sequence: i32,
}

impl Default for CgameSnapshot {
    fn default() -> Self {
        Self {
            snap_flags: 0,
            ping: 0,
            server_time: 0,
            areamask: [0; MAX_MAP_AREA_BYTES],
            ps: PlayerState::default(),
            entities: Vec::new(),
            num_server_commands: 0,
            server_command_sequence: 0,
        }
    }
}

/// Client-game configstring table (`gameState_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CgameGameState {
    pub string_offsets: [i32; MAX_CONFIGSTRINGS],
    pub string_data: Vec<u8>,
    pub data_count: i32,
}

impl Default for CgameGameState {
    fn default() -> Self {
        Self::new()
    }
}

impl CgameGameState {
    /// Create an empty game state with `string_data[0] = 0` and `data_count = 1`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            string_offsets: [0; MAX_CONFIGSTRINGS],
            string_data: vec![0],
            data_count: 1,
        }
    }

    /// Read a configstring by index, returning `None` if out of range or unset.
    #[must_use]
    pub fn configstring(&self, index: usize) -> Option<&str> {
        let offset = *self.string_offsets.get(index)?;
        let start = usize::try_from(offset).ok()?;
        let tail = self.string_data.get(start..)?;
        let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
        std::str::from_utf8(&tail[..end]).ok()
    }

    /// Set a configstring at `index`, rebuilding the packed `string_data` buffer
    /// just like `CL_ConfigstringModified` in `cl_cgame.c`.
    ///
    /// Returns `false` if `index >= MAX_CONFIGSTRINGS` or `MAX_GAMESTATE_CHARS` is exceeded.
    pub fn set_configstring(&mut self, index: usize, value: &str) -> bool {
        if index >= MAX_CONFIGSTRINGS {
            return false;
        }
        let mut new_offsets = [0_i32; MAX_CONFIGSTRINGS];
        let mut new_data = Vec::with_capacity(MAX_GAMESTATE_CHARS);
        new_data.push(0);

        for (i, slot) in new_offsets.iter_mut().enumerate() {
            let entry = if i == index {
                value
            } else {
                self.configstring(i).unwrap_or("")
            };
            if entry.is_empty() {
                continue;
            }
            let bytes = entry.as_bytes();
            if new_data.len().saturating_add(bytes.len()).saturating_add(1) > MAX_GAMESTATE_CHARS {
                return false;
            }
            let Ok(offset_i32) = i32::try_from(new_data.len()) else {
                return false;
            };
            *slot = offset_i32;
            new_data.extend_from_slice(bytes);
            new_data.push(0);
        }

        let Ok(count_i32) = i32::try_from(new_data.len()) else {
            return false;
        };
        self.string_offsets = new_offsets;
        self.string_data = new_data;
        self.data_count = count_i32;
        true
    }
}
