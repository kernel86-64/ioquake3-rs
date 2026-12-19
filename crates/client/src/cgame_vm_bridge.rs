//! Live `vm/cgame.qvm` execution bridge (`code/client/cl_cgame.c`).
//!
//! Enables custom Quake III Arena mods shipping their own `vm/cgame.qvm` (or
//! users enabling `cl_vm_cgame 1`) to execute real QVM `cgame` bytecode directly
//! against our live [`Q3Renderer`], [`ClipMap`], [`PakSet`], [`ClientAudio`],
//! [`ConsoleState`], and [`MpWorldClient`](crate::mp_world::MpWorldClient)
//! snapshots and `UserCmd` ring buffers.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use ioq3_cgame::cg_public::{CMD_BACKUP, CMD_MASK, CgameGameState, CgameSnapshot};
use ioq3_cgame::cg_vm::{
    CgameVmHost, CgameVmRuntime, DemoPlaybackMode, QTime, TraceShape, VmCvarState,
};
use ioq3_cgame::cl_parse::{
    ClientMessageParser, MAX_RELIABLE_COMMANDS, PACKET_BACKUP, PACKET_MASK,
};
use ioq3_game::bg_public::CONTENTS_BODY;
use ioq3_qcommon::cm_load::{CONTENTS_SOLID, CPlane, ClipMap};
use ioq3_qcommon::cm_test::transformed_point_contents;
use ioq3_qcommon::cm_trace::{TraceResult, box_trace, transformed_box_trace};
use ioq3_qcommon::cvar::CVAR_VM_CREATED;
use ioq3_qcommon::entity_state::ENTITYNUM_NONE;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::vm::VmError;
use ioq3_renderer::gl_state::GlApi;
use ioq3_renderer::renderer::Q3Renderer;
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RefDef, RefEntity,
    RefExport, StereoFrame,
};
use ioq3_server::sv_game::EntityTokenStream;
use ioq3_sound::dma::{LoopClearMode, SoundChannelKind, WaterState};
use ioq3_sound::mixer::SfxHandle;

use crate::audio::ClientAudio;
use crate::console::ConsoleState;

/// Virtual path to the compiled `cgame` QVM inside `.pk3` archives or loose mod folders.
pub(crate) const CGAME_QVM_PATH: &str = "vm/cgame.qvm";

const BOX_MODEL_HANDLE: i32 = 255;
const CAPSULE_MODEL_HANDLE: i32 = 254;
const ENTITYNUM_WORLD: i32 = 1022;
const HUNK_MEMORY_REMAINING_BYTES: i32 = 64 * 1024 * 1024;
const SURFACE_CLIP_EPSILON: f32 = 0.125;
const FS_READ_MODE: i32 = 0;
const FS_SEEK_CUR: i32 = 0;
const FS_SEEK_END: i32 = 1;
const FS_SEEK_SET: i32 = 2;

/// Policy selected by the `cl_vm_cgame` cvar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum CgameVmMode {
    /// `0` — default native Rust [`ioq3_cgame::cg_runtime::CgRuntime`] for `baseq3`.
    #[default]
    Native,
    /// `1` — execute `vm/cgame.qvm` for all sessions where a `cgame.qvm` exists.
    ForceQvm,
    /// `2` — auto-enable `vm/cgame.qvm` whenever a non-`baseq3` `fs_game` mod supplies one.
    AutoModQvm,
}

impl CgameVmMode {
    /// Parse `cl_vm_cgame` integer value into a typed execution mode.
    #[must_use]
    pub(crate) const fn from_cvar_int(value: i32) -> Self {
        match value {
            1 => Self::ForceQvm,
            2 => Self::AutoModQvm,
            _ => Self::Native,
        }
    }

    /// Whether a session running under `fs_game` and `paks` should execute `vm/cgame.qvm`.
    #[must_use]
    pub(crate) fn should_use_qvm(self, fs_game: &str, paks: &PakSet) -> bool {
        match self {
            Self::Native => false,
            Self::ForceQvm => read_cgame_qvm_bytes(fs_game, paks).is_ok(),
            Self::AutoModQvm => {
                is_custom_mod_name(fs_game) && mod_provides_cgame_qvm(fs_game, paks)
            }
        }
    }
}

/// Key press transition state passed to [`LiveCgameVmBridge::set_key_state`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "key-state feeder exposed for live input routing and unit tests"
    )
)]
pub(crate) enum KeyPressState {
    Up,
    Down,
}

/// Errors produced when loading `vm/cgame.qvm` into [`LiveCgameVmBridge`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CgameVmBridgeError {
    /// `vm/cgame.qvm` was not present in the active mod directory or `PakSet`.
    MissingQvm,
    /// Filesystem or archive read error while loading `vm/cgame.qvm`.
    Asset(String),
    /// QVM header/bytecode verification failed.
    Vm(VmError),
}

impl fmt::Display for CgameVmBridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingQvm => f.write_str("vm/cgame.qvm not found in active pak search path"),
            Self::Asset(msg) => write!(f, "failed to read vm/cgame.qvm: {msg}"),
            Self::Vm(err) => write!(f, "failed to load vm/cgame.qvm: {err}"),
        }
    }
}

impl std::error::Error for CgameVmBridgeError {}

impl From<VmError> for CgameVmBridgeError {
    fn from(err: VmError) -> Self {
        Self::Vm(err)
    }
}

/// Sound syscall event emitted by `cgame.qvm`, queued for translation to [`ClientAudio`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CgameSoundEvent {
    StartSound {
        origin: Option<[f32; 3]>,
        entity_num: i32,
        channel: SoundChannelKind,
        sfx: i32,
    },
    StartLocalSound {
        sfx: i32,
        channel: SoundChannelKind,
    },
    ClearLoopingSounds {
        mode: LoopClearMode,
    },
    AddLoopingSound {
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: i32,
    },
    AddRealLoopingSound {
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: i32,
    },
    StopLoopingSound {
        entity_num: i32,
    },
    UpdateEntityPosition {
        entity_num: i32,
        origin: [f32; 3],
    },
    Respatialize {
        entity_num: i32,
        origin: [f32; 3],
        axis: [[f32; 3]; 3],
        water: WaterState,
    },
    StartBackgroundTrack {
        intro: String,
        loop_track: String,
    },
    StopBackgroundTrack,
}

/// Per-frame syscall telemetry recorded during `CG_DRAW_ACTIVE_FRAME`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct CgameVmFrameStats {
    pub(crate) render_scene_calls: usize,
    pub(crate) draw_stretch_pic_calls: usize,
    pub(crate) set_color_calls: usize,
    pub(crate) ref_entities_submitted: usize,
    pub(crate) polys_submitted: usize,
    pub(crate) dlights_submitted: usize,
    pub(crate) sound_events_queued: usize,
    pub(crate) update_screen_calls: usize,
}

/// Fixed-size `PACKET_BACKUP` (32) snapshot ring buffer mirroring `cl.snapshots[]`.
#[derive(Clone, Debug)]
pub(crate) struct SnapshotRing {
    slots: Vec<Option<(i32, CgameSnapshot)>>,
    latest_number: i32,
    latest_time: i32,
    has_snapshot: bool,
}

impl Default for SnapshotRing {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotRing {
    /// Allocate an empty 32-slot snapshot ring buffer.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            slots: vec![None; PACKET_BACKUP],
            latest_number: 0,
            latest_time: 0,
            has_snapshot: false,
        }
    }

    /// Insert or replace a snapshot keyed by `message_num`.
    pub(crate) fn push(&mut self, message_num: i32, snap: CgameSnapshot) {
        let idx = ring_index(message_num, PACKET_MASK);
        if !self.has_snapshot || message_num.wrapping_sub(self.latest_number) >= 0 {
            self.latest_number = message_num;
            self.latest_time = snap.server_time;
            self.has_snapshot = true;
        }
        if let Some(slot) = self.slots.get_mut(idx) {
            *slot = Some((message_num, snap));
        }
    }

    /// Fetch a snapshot matching exact `message_num`.
    #[must_use]
    pub(crate) fn get(&self, message_num: i32) -> Option<CgameSnapshot> {
        let idx = ring_index(message_num, PACKET_MASK);
        self.slots
            .get(idx)
            .and_then(|entry| entry.as_ref())
            .and_then(|(num, snap)| (*num == message_num).then(|| snap.clone()))
    }

    /// Return `(latestSnapshotNumber, latestSnapshotTime)` for `CG_GETCURRENTSNAPSHOTNUMBER`.
    #[must_use]
    pub(crate) const fn latest_number_and_time(&self) -> (i32, i32) {
        if self.has_snapshot {
            (self.latest_number, self.latest_time)
        } else {
            (0, 0)
        }
    }

    /// Populate all currently valid snapshots from [`ClientMessageParser`].
    pub(crate) fn sync_from_parser(&mut self, parser: &ClientMessageParser) {
        for parsed in &parser.snapshots {
            if parsed.valid {
                let cg_snap = parsed.to_cgame_snapshot(parser.server_command_sequence);
                self.push(parsed.message_num, cg_snap);
            }
        }
        if let Some(latest) = parser.latest_snapshot() {
            self.latest_number = latest.message_num;
            self.latest_time = latest.server_time;
            self.has_snapshot = true;
        }
    }
}

/// Fixed-size `CMD_BACKUP` (64) `UserCmd` ring buffer mirroring `cl.cmds[]`.
#[derive(Clone, Debug)]
pub(crate) struct UserCmdRing {
    slots: Vec<Option<(i32, UserCmd)>>,
    current_cmd_number: i32,
}

impl Default for UserCmdRing {
    fn default() -> Self {
        Self::new()
    }
}

impl UserCmdRing {
    /// Allocate an empty 64-slot `UserCmd` ring buffer.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            slots: vec![None; CMD_BACKUP],
            current_cmd_number: 0,
        }
    }

    /// Insert a `UserCmd` at sequence `cmd_number`.
    pub(crate) fn push(&mut self, cmd_number: i32, cmd: UserCmd) {
        let idx = ring_index(cmd_number, CMD_MASK);
        if cmd_number.wrapping_sub(self.current_cmd_number) >= 0 {
            self.current_cmd_number = cmd_number;
        }
        if let Some(slot) = self.slots.get_mut(idx) {
            *slot = Some((cmd_number, cmd));
        }
    }

    /// Retrieve the `UserCmd` for `cmd_number`, returning `None` if overwritten or absent.
    #[must_use]
    pub(crate) fn get(&self, cmd_number: i32) -> Option<UserCmd> {
        let idx = ring_index(cmd_number, CMD_MASK);
        self.slots
            .get(idx)
            .and_then(|entry| entry.as_ref())
            .and_then(|(num, cmd)| (*num == cmd_number).then_some(*cmd))
    }

    /// Highest `UserCmd` sequence number recorded (`cl.cmdNumber`).
    #[must_use]
    pub(crate) const fn current_cmd_number(&self) -> i32 {
        self.current_cmd_number
    }

    /// Synchronize from `MpWorldClient`'s chronological command slice and parallel sequence numbers.
    pub(crate) fn sync_from_history(&mut self, cmds: &[UserCmd], nums: &[i32]) {
        for (&cmd, &num) in cmds.iter().zip(nums.iter()) {
            self.push(num, cmd);
        }
    }
}

#[derive(Clone, Debug)]
struct ServerCommandRing {
    slots: Vec<Option<(i32, String)>>,
    last_executed_sequence: i32,
}

impl Default for ServerCommandRing {
    fn default() -> Self {
        Self {
            slots: vec![None; MAX_RELIABLE_COMMANDS],
            last_executed_sequence: 0,
        }
    }
}

impl ServerCommandRing {
    fn push(&mut self, sequence: i32, text: String) {
        let idx = ring_index(sequence, MAX_RELIABLE_COMMANDS - 1);
        if let Some(slot) = self.slots.get_mut(idx) {
            *slot = Some((sequence, text));
        }
    }

    fn get(&self, sequence: i32) -> Option<&str> {
        let idx = ring_index(sequence, MAX_RELIABLE_COMMANDS - 1);
        self.slots
            .get(idx)
            .and_then(|entry| entry.as_ref())
            .and_then(|(seq, text)| (*seq == sequence).then_some(text.as_str()))
    }
}

#[derive(Clone, Copy, Debug)]
struct TempBoxModel {
    mins: [f32; 3],
    maxs: [f32; 3],
    shape: TraceShape,
}

impl Default for TempBoxModel {
    fn default() -> Self {
        Self {
            mins: [0.0; 3],
            maxs: [0.0; 3],
            shape: TraceShape::Box,
        }
    }
}

#[derive(Clone, Debug)]
struct OpenFile {
    data: Vec<u8>,
    pos: usize,
}

/// Short-lived borrow bundle supplying live engine subsystems for a single QVM call.
pub(crate) struct CgameVmResources<'a, G: GlApi> {
    pub(crate) renderer: &'a mut Q3Renderer<G>,
    pub(crate) clip: &'a ClipMap,
    pub(crate) paks: &'a PakSet,
    pub(crate) console: &'a mut ConsoleState,
}

impl<G: GlApi> fmt::Debug for CgameVmResources<'_, G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CgameVmResources")
            .field("gl_config", self.renderer.gl_config())
            .field("inline_models", &self.clip.inline_model_count())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct CgameBridgeState {
    game_state: CgameGameState,
    snapshots: SnapshotRing,
    user_cmds: UserCmdRing,
    server_commands: ServerCommandRing,
    cvar_handles: HashMap<i32, String>,
    cvar_name_to_handle: HashMap<String, i32>,
    next_cvar_handle: i32,
    open_files: HashMap<i32, OpenFile>,
    next_file_handle: i32,
    sound_paths: Vec<String>,
    sound_by_name: HashMap<String, i32>,
    sfx_cache: HashMap<i32, SfxHandle>,
    sound_queue: Vec<CgameSoundEvent>,
    registered_commands: Vec<String>,
    pending_console_commands: Vec<String>,
    pending_client_commands: Vec<String>,
    cmd_args: Vec<String>,
    temp_box: TempBoxModel,
    entity_tokens: EntityTokenStream,
    key_catcher: i32,
    down_keys: HashSet<i32>,
    selected_weapon: i32,
    sensitivity_scale: f32,
    now_ms: i32,
    frame_stats: CgameVmFrameStats,
    errors: Vec<String>,
    loaded_cm_map: Option<String>,
    loaded_world_map: Option<String>,
}

impl Default for CgameBridgeState {
    fn default() -> Self {
        Self {
            game_state: CgameGameState::new(),
            snapshots: SnapshotRing::new(),
            user_cmds: UserCmdRing::new(),
            server_commands: ServerCommandRing::default(),
            cvar_handles: HashMap::new(),
            cvar_name_to_handle: HashMap::new(),
            next_cvar_handle: 1,
            open_files: HashMap::new(),
            next_file_handle: 1,
            sound_paths: Vec::new(),
            sound_by_name: HashMap::new(),
            sfx_cache: HashMap::new(),
            sound_queue: Vec::new(),
            registered_commands: Vec::new(),
            pending_console_commands: Vec::new(),
            pending_client_commands: Vec::new(),
            cmd_args: Vec::new(),
            temp_box: TempBoxModel::default(),
            entity_tokens: EntityTokenStream::default(),
            key_catcher: 0,
            down_keys: HashSet::new(),
            selected_weapon: 0,
            sensitivity_scale: 1.0,
            now_ms: 0,
            frame_stats: CgameVmFrameStats::default(),
            errors: Vec::new(),
            loaded_cm_map: None,
            loaded_world_map: None,
        }
    }
}

/// Persistent bridge owning a live [`CgameVmRuntime`] and its host state across frames.
#[derive(Debug)]
pub(crate) struct LiveCgameVmBridge {
    runtime: CgameVmRuntime,
    state: CgameBridgeState,
}

impl LiveCgameVmBridge {
    /// Load `vm/cgame.qvm` from `paks` and construct an uninitialized bridge.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "direct PakSet constructor used by tests and standalone loaders"
        )
    )]
    pub(crate) fn from_pak_set(paks: &PakSet) -> Result<Self, CgameVmBridgeError> {
        let bytes = read_cgame_qvm_bytes("", paks)?;
        Self::from_qvm_bytes(&bytes)
    }

    /// Load `vm/cgame.qvm` preferring a non-`baseq3` `fs_game` mod directory before `paks`.
    pub(crate) fn from_mod_or_pak_set(
        fs_game: &str,
        paks: &PakSet,
    ) -> Result<Self, CgameVmBridgeError> {
        let bytes = read_cgame_qvm_bytes(fs_game, paks)?;
        Self::from_qvm_bytes(&bytes)
    }

    /// Construct a bridge directly from raw `vm/cgame.qvm` bytecode bytes.
    pub(crate) fn from_qvm_bytes(bytes: &[u8]) -> Result<Self, CgameVmBridgeError> {
        let runtime = CgameVmRuntime::from_qvm_bytes(bytes)?;
        Ok(Self {
            runtime,
            state: CgameBridgeState::default(),
        })
    }

    /// Replace the active [`CgameGameState`] exposed via `CG_GETGAMESTATE`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "direct gamestate setter used by tests and standalone harnesses"
        )
    )]
    pub(crate) fn set_game_state(&mut self, game_state: CgameGameState) {
        self.state.game_state = game_state;
    }

    /// Push a [`CgameSnapshot`] into the `PACKET_BACKUP` ring buffer.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "direct snapshot feeder used by tests and standalone harnesses"
        )
    )]
    pub(crate) fn push_snapshot(&mut self, message_num: i32, snap: CgameSnapshot) {
        self.state.snapshots.push(message_num, snap);
    }

    /// Push a [`UserCmd`] into the `CMD_BACKUP` ring buffer.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "direct usercmd feeder used by tests and standalone harnesses"
        )
    )]
    pub(crate) fn push_user_cmd(&mut self, cmd_number: i32, cmd: UserCmd) {
        self.state.user_cmds.push(cmd_number, cmd);
    }

    /// Record a reliable server command `(sequence, text)` for `CG_GETSERVERCOMMAND`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "direct server command feeder used by tests and standalone harnesses"
        )
    )]
    pub(crate) fn push_server_command(&mut self, sequence: i32, text: String) {
        self.state.server_commands.push(sequence, text);
    }

    /// Synchronize live gamestate, snapshots, and server commands from [`ClientMessageParser`].
    pub(crate) fn sync_from_parser(&mut self, parser: &ClientMessageParser) {
        self.state.game_state = parser.game_state.clone();
        self.state.snapshots.sync_from_parser(parser);
        for (seq, text) in &parser.server_commands {
            self.state.server_commands.push(*seq, text.clone());
        }
    }

    /// Synchronize the `CMD_BACKUP` `UserCmd` ring from `MpWorldClient`'s command history.
    pub(crate) fn sync_user_cmds(&mut self, cmds: &[UserCmd], nums: &[i32]) {
        self.state.user_cmds.sync_from_history(cmds, nums);
    }

    /// Update the client wall-clock millisecond counter returned by `CG_MILLISECONDS`.
    pub(crate) const fn set_time_ms(&mut self, now_ms: i32) {
        self.state.now_ms = now_ms;
    }

    /// Update key catcher bits returned by `CG_KEY_GETCATCHER`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "input bridge helper exposed for live key routing and tests"
        )
    )]
    pub(crate) const fn set_key_catcher(&mut self, catcher: i32) {
        self.state.key_catcher = catcher;
    }

    /// Update a key's down/up state returned by `CG_KEY_ISDOWN`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "input bridge helper exposed for live key routing and tests"
        )
    )]
    pub(crate) fn set_key_state(&mut self, key: i32, press: KeyPressState) {
        match press {
            KeyPressState::Down => {
                let _ = self.state.down_keys.insert(key);
            }
            KeyPressState::Up => {
                let _ = self.state.down_keys.remove(&key);
            }
        }
    }

    /// Execute `CG_INIT(serverMessageNum, serverCommandSequence, clientNum)`.
    pub(crate) fn init<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
        server_message_num: i32,
        server_command_sequence: i32,
        client_num: i32,
    ) -> Result<i32, VmError> {
        self.state.entity_tokens = EntityTokenStream::new(&res.clip.entity_string);
        self.state.server_commands.last_executed_sequence = server_command_sequence;
        let mut host = CgameHostCtx {
            state: &mut self.state,
            renderer: res.renderer,
            clip: res.clip,
            paks: res.paks,
            console: res.console,
        };
        self.runtime.init(
            &mut host,
            server_message_num,
            server_command_sequence,
            client_num,
        )
    }

    /// Execute `CG_DRAW_ACTIVE_FRAME(serverTime, stereoView, DemoPlaybackMode::Normal)`.
    pub(crate) fn draw_active_frame<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
        server_time_ms: i32,
        stereo_frame: StereoFrame,
    ) -> Result<CgameVmFrameStats, VmError> {
        self.draw_active_frame_with_mode(
            res,
            server_time_ms,
            stereo_frame,
            DemoPlaybackMode::Normal,
        )
    }

    /// Execute `CG_DRAW_ACTIVE_FRAME` with an explicit [`DemoPlaybackMode`].
    pub(crate) fn draw_active_frame_with_mode<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
        server_time_ms: i32,
        stereo_frame: StereoFrame,
        demo_mode: DemoPlaybackMode,
    ) -> Result<CgameVmFrameStats, VmError> {
        self.state.frame_stats = CgameVmFrameStats::default();
        let mut host = CgameHostCtx {
            state: &mut self.state,
            renderer: res.renderer,
            clip: res.clip,
            paks: res.paks,
            console: res.console,
        };
        let _ =
            self.runtime
                .draw_active_frame(&mut host, server_time_ms, stereo_frame, demo_mode)?;
        Ok(self.state.frame_stats)
    }

    /// Tokenize `command_line` and invoke `CG_CONSOLE_COMMAND()`.
    ///
    /// Returns `Ok(true)` if `cgame.qvm` handled the command.
    pub(crate) fn console_command<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
        command_line: &str,
    ) -> Result<bool, VmError> {
        self.state.cmd_args = tokenize_q3_command(command_line);
        let mut host = CgameHostCtx {
            state: &mut self.state,
            renderer: res.renderer,
            clip: res.clip,
            paks: res.paks,
            console: res.console,
        };
        let handled = self.runtime.console_command(&mut host)?;
        Ok(handled != 0)
    }

    /// Execute `CG_SHUTDOWN()`.
    pub(crate) fn shutdown<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
    ) -> Result<i32, VmError> {
        let mut host = CgameHostCtx {
            state: &mut self.state,
            renderer: res.renderer,
            clip: res.clip,
            paks: res.paks,
            console: res.console,
        };
        self.runtime.shutdown(&mut host)
    }

    /// Translate all queued [`CgameSoundEvent`] items into [`ClientAudio`] calls.
    ///
    /// Returns the number of events processed.
    pub(crate) fn flush_sounds(&mut self, audio: &mut ClientAudio, paks: &PakSet) -> usize {
        let events = std::mem::take(&mut self.state.sound_queue);
        let count = events.len();
        for event in events {
            self.apply_sound_event(event, audio, paks);
        }
        count
    }

    fn resolve_sfx_handle(
        &mut self,
        qvm_sfx: i32,
        audio: &mut ClientAudio,
        paks: &PakSet,
    ) -> Option<SfxHandle> {
        if qvm_sfx <= 0 {
            return None;
        }
        if let Some(&cached) = self.state.sfx_cache.get(&qvm_sfx) {
            return Some(cached);
        }
        let idx = usize::try_from(qvm_sfx.checked_sub(1)?).ok()?;
        let path = self.state.sound_paths.get(idx)?;
        let handle = audio.register_sound(paks, path);
        self.state.sfx_cache.insert(qvm_sfx, handle);
        Some(handle)
    }

    fn apply_sound_event(
        &mut self,
        event: CgameSoundEvent,
        audio: &mut ClientAudio,
        paks: &PakSet,
    ) {
        match event {
            CgameSoundEvent::StartSound {
                origin,
                entity_num,
                channel,
                sfx,
            } => {
                if let Some(handle) = self.resolve_sfx_handle(sfx, audio, paks) {
                    audio
                        .sound_mut()
                        .start_sound(origin, entity_num, channel, handle);
                }
            }
            CgameSoundEvent::StartLocalSound { sfx, channel } => {
                if let Some(handle) = self.resolve_sfx_handle(sfx, audio, paks) {
                    audio.sound_mut().start_local_sound(handle, channel);
                }
            }
            CgameSoundEvent::ClearLoopingSounds { mode } => {
                audio.sound_mut().clear_looping_sounds(mode);
            }
            CgameSoundEvent::AddLoopingSound {
                entity_num,
                origin,
                velocity,
                sfx,
            } => {
                if let Some(handle) = self.resolve_sfx_handle(sfx, audio, paks) {
                    audio
                        .sound_mut()
                        .add_looping_sound(entity_num, origin, velocity, handle);
                }
            }
            CgameSoundEvent::AddRealLoopingSound {
                entity_num,
                origin,
                velocity,
                sfx,
            } => {
                if let Some(handle) = self.resolve_sfx_handle(sfx, audio, paks) {
                    audio
                        .sound_mut()
                        .add_real_looping_sound(entity_num, origin, velocity, handle);
                }
            }
            CgameSoundEvent::StopLoopingSound { entity_num } => {
                audio.sound_mut().stop_looping_sound(entity_num);
            }
            CgameSoundEvent::UpdateEntityPosition { entity_num, origin } => {
                audio.sound_mut().update_entity_position(entity_num, origin);
            }
            CgameSoundEvent::Respatialize {
                entity_num,
                origin,
                axis,
                water,
            } => {
                audio
                    .sound_mut()
                    .respatialize(entity_num, origin, axis, water);
            }
            CgameSoundEvent::StartBackgroundTrack { intro, loop_track } => {
                let _ = audio.start_background_track(paks, &intro, &loop_track);
            }
            CgameSoundEvent::StopBackgroundTrack => {
                audio.stop_background_track();
            }
        }
    }

    /// Drain reliable client commands queued via `CG_SENDCLIENTCOMMAND`.
    pub(crate) fn drain_client_commands(&mut self) -> Vec<String> {
        std::mem::take(&mut self.state.pending_client_commands)
    }

    /// Drain console commands queued via `CG_SENDCONSOLECOMMAND`.
    pub(crate) fn drain_console_commands(&mut self) -> Vec<String> {
        std::mem::take(&mut self.state.pending_console_commands)
    }

    /// Whether `cgame.qvm` registered `cmd_name` via `CG_ADDCOMMAND`.
    #[must_use]
    pub(crate) fn handles_console_command(&self, cmd_name: &str) -> bool {
        self.state
            .registered_commands
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(cmd_name))
    }

    /// Weapon index last published by `cgame.qvm` via `CG_SETUSERCMDVALUE`.
    #[must_use]
    pub(crate) const fn selected_weapon(&self) -> i32 {
        self.state.selected_weapon
    }

    /// Mouse sensitivity scale last published by `cgame.qvm` via `CG_SETUSERCMDVALUE`.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "zoom sensitivity scale accessor used by tests and future zoom hooks"
        )
    )]
    pub(crate) const fn sensitivity_scale(&self) -> f32 {
        self.state.sensitivity_scale
    }

    /// Errors reported by `cgame.qvm` via `CG_ERROR`.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "error log inspection accessor used by tests and diagnostics"
        )
    )]
    pub(crate) fn errors(&self) -> &[String] {
        &self.state.errors
    }

    /// Telemetry from the most recent `CG_DRAW_ACTIVE_FRAME` call.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "frame stats inspection accessor used by tests and diagnostics"
        )
    )]
    pub(crate) const fn last_frame_stats(&self) -> CgameVmFrameStats {
        self.state.frame_stats
    }

    /// Commands registered by `cgame.qvm` via `CG_ADDCOMMAND`.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "registered command list used by tests and diagnostics"
        )
    )]
    pub(crate) fn registered_commands(&self) -> &[String] {
        &self.state.registered_commands
    }

    /// Number of distinct cvars registered via `CG_CVAR_REGISTER`.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "cvar registration count used by tests and diagnostics"
        )
    )]
    pub(crate) fn registered_cvar_count(&self) -> usize {
        self.state.cvar_handles.len()
    }

    /// World map path most recently passed to `CG_R_LOADWORLDMAP`.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "loaded world map accessor used by tests and diagnostics"
        )
    )]
    pub(crate) fn loaded_world_map(&self) -> Option<&str> {
        self.state.loaded_world_map.as_deref()
    }

    /// Collision map path most recently passed to `CG_CM_LOADMAP`.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "loaded collision map accessor used by tests and diagnostics"
        )
    )]
    pub(crate) fn loaded_cm_map(&self) -> Option<&str> {
        self.state.loaded_cm_map.as_deref()
    }
}

struct CgameHostCtx<'a, G: GlApi> {
    state: &'a mut CgameBridgeState,
    renderer: &'a mut Q3Renderer<G>,
    clip: &'a ClipMap,
    paks: &'a PakSet,
    console: &'a mut ConsoleState,
}

impl<G: GlApi> CgameHostCtx<'_, G> {
    fn snapshot_vm_cvar(&self, handle: i32, name: &str) -> VmCvarState {
        let key = name.as_bytes();
        let cvars = self.console.cvars();
        let raw = cvars.variable_string(key);
        VmCvarState {
            handle,
            modification_count: cvars.modification_count(key),
            value: cvars.variable_value(key),
            integer: cvars.variable_integer_value(key),
            string: String::from_utf8_lossy(&raw).into_owned(),
        }
    }

    fn apply_configstring_command(&mut self) {
        let Some(cmd) = self.state.cmd_args.first() else {
            return;
        };
        if !cmd.eq_ignore_ascii_case("cs") {
            return;
        }
        let Some(idx) = self
            .state
            .cmd_args
            .get(1)
            .and_then(|s| s.parse::<usize>().ok())
        else {
            return;
        };
        let value = self.state.cmd_args.get(2).map_or("", String::as_str);
        let _ = self.state.game_state.set_configstring(idx, value);
    }

    fn queue_sound(&mut self, event: CgameSoundEvent) {
        self.state.frame_stats.sound_events_queued =
            self.state.frame_stats.sound_events_queued.saturating_add(1);
        self.state.sound_queue.push(event);
    }
}

impl<G: GlApi> CgameVmHost for CgameHostCtx<'_, G> {
    fn print(&mut self, text: &str) {
        self.console.print(text);
    }

    fn error(&mut self, text: &str) {
        self.state.errors.push(text.to_owned());
        self.console.print(&format!("^1CG_ERROR: {text}\n"));
    }

    fn milliseconds(&self) -> i32 {
        self.state.now_ms
    }

    fn real_time(&self) -> QTime {
        current_utc_qtime()
    }

    fn memory_remaining(&self) -> i32 {
        HUNK_MEMORY_REMAINING_BYTES
    }

    fn update_screen(&mut self) {
        self.state.frame_stats.update_screen_calls =
            self.state.frame_stats.update_screen_calls.saturating_add(1);
    }

    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState {
        if !name.is_empty() {
            let _ = self.console.cvars_mut().get(
                Some(name.as_bytes()),
                Some(default_value.as_bytes()),
                flags | CVAR_VM_CREATED,
            );
        }
        let lower = name.to_ascii_lowercase();
        let handle = if let Some(&existing) = self.state.cvar_name_to_handle.get(&lower) {
            existing
        } else {
            let h = self.state.next_cvar_handle;
            self.state.next_cvar_handle = h.saturating_add(1);
            self.state.cvar_name_to_handle.insert(lower, h);
            self.state.cvar_handles.insert(h, name.to_owned());
            h
        };
        self.snapshot_vm_cvar(handle, name)
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        let name = self.state.cvar_handles.get(&handle)?.clone();
        Some(self.snapshot_vm_cvar(handle, &name))
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        self.console.set_cvar_external(name, value);
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        self.console.cvar_string(name)
    }

    fn argc(&self) -> i32 {
        i32::try_from(self.state.cmd_args.len()).unwrap_or(0)
    }

    fn argv(&self, index: i32) -> String {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.state.cmd_args.get(i))
            .cloned()
            .unwrap_or_default()
    }

    fn args(&self) -> String {
        if self.state.cmd_args.len() <= 1 {
            String::new()
        } else {
            self.state.cmd_args[1..].join(" ")
        }
    }

    fn send_console_command(&mut self, text: &str) {
        if !text.is_empty() {
            self.state.pending_console_commands.push(text.to_owned());
        }
    }

    fn add_command(&mut self, cmd_name: &str) {
        if !cmd_name.is_empty()
            && !self
                .state
                .registered_commands
                .iter()
                .any(|c| c.eq_ignore_ascii_case(cmd_name))
        {
            self.state.registered_commands.push(cmd_name.to_owned());
        }
    }

    fn remove_command(&mut self, cmd_name: &str) {
        self.state
            .registered_commands
            .retain(|c| !c.eq_ignore_ascii_case(cmd_name));
    }

    fn send_client_command(&mut self, text: &str) {
        if !text.is_empty() {
            self.state.pending_client_commands.push(text.to_owned());
        }
    }

    fn fs_fopen_file(&mut self, path: &str, mode: i32) -> (i32, i32) {
        if mode != FS_READ_MODE {
            return (-1, 0);
        }
        let Ok(Some(data)) = self.paks.read_file_with_loose(path) else {
            return (-1, 0);
        };
        let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
        let handle = self.state.next_file_handle;
        self.state.next_file_handle = handle.saturating_add(1);
        self.state
            .open_files
            .insert(handle, OpenFile { data, pos: 0 });
        (len, handle)
    }

    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8> {
        let Some(file) = self.state.open_files.get_mut(&handle) else {
            return Vec::new();
        };
        let avail = file.data.len().saturating_sub(file.pos);
        let take = len.min(avail);
        let slice = file.data[file.pos..file.pos + take].to_vec();
        file.pos = file.pos.saturating_add(take);
        slice
    }

    fn fs_fclose_file(&mut self, handle: i32) {
        let _ = self.state.open_files.remove(&handle);
    }

    fn fs_seek(&mut self, handle: i32, offset: i32, origin: i32) -> i32 {
        let Some(file) = self.state.open_files.get_mut(&handle) else {
            return -1;
        };
        let len_i64 = i64::try_from(file.data.len()).unwrap_or(i64::MAX);
        let pos_i64 = i64::try_from(file.pos).unwrap_or(0);
        let target = match origin {
            FS_SEEK_CUR => pos_i64.saturating_add(i64::from(offset)),
            FS_SEEK_END => len_i64.saturating_add(i64::from(offset)),
            FS_SEEK_SET => i64::from(offset),
            _ => return -1,
        };
        if target < 0 || target > len_i64 {
            return -1;
        }
        let Ok(new_pos) = usize::try_from(target) else {
            return -1;
        };
        file.pos = new_pos;
        0
    }

    fn cm_load_map(&mut self, name: &str) {
        self.state.loaded_cm_map = Some(name.to_owned());
        self.state.entity_tokens = EntityTokenStream::new(&self.clip.entity_string);
    }

    fn cm_num_inline_models(&self) -> i32 {
        i32::try_from(self.clip.inline_model_count()).unwrap_or(0)
    }

    fn cm_inline_model(&self, index: i32) -> i32 {
        let count = self.cm_num_inline_models();
        if index >= 0 && index < count {
            index
        } else {
            0
        }
    }

    fn cm_temp_box_model(&mut self, mins: [f32; 3], maxs: [f32; 3], shape: TraceShape) -> i32 {
        self.state.temp_box = TempBoxModel { mins, maxs, shape };
        match shape {
            TraceShape::Box => BOX_MODEL_HANDLE,
            TraceShape::Capsule => CAPSULE_MODEL_HANDLE,
        }
    }

    fn cm_point_contents(&self, point: [f32; 3], model: i32) -> i32 {
        if model == BOX_MODEL_HANDLE || model == CAPSULE_MODEL_HANDLE {
            return point_in_temp_box(point, [0.0; 3], self.state.temp_box);
        }
        let Ok(model_idx) = usize::try_from(model) else {
            return 0;
        };
        self.clip.point_contents(point, model_idx)
    }

    fn cm_transformed_point_contents(
        &self,
        point: [f32; 3],
        model: i32,
        origin: [f32; 3],
        angles: [f32; 3],
    ) -> i32 {
        if model == BOX_MODEL_HANDLE || model == CAPSULE_MODEL_HANDLE {
            return point_in_temp_box(point, origin, self.state.temp_box);
        }
        let Ok(model_idx) = usize::try_from(model) else {
            return 0;
        };
        transformed_point_contents(self.clip, point, model_idx, origin, angles)
    }

    fn cm_box_trace(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        model: i32,
        brushmask: i32,
        shape: TraceShape,
    ) -> (TraceResult, i32) {
        if model == BOX_MODEL_HANDLE || model == CAPSULE_MODEL_HANDLE {
            let tr = trace_against_temp_box(
                start,
                end,
                mins,
                maxs,
                [0.0; 3],
                self.state.temp_box,
                brushmask,
            );
            let ent = if tr.fraction < 1.0 { 0 } else { ENTITYNUM_NONE };
            return (tr, ent);
        }
        let Ok(model_idx) = usize::try_from(model) else {
            return (
                TraceResult {
                    endpos: end,
                    ..TraceResult::default()
                },
                ENTITYNUM_NONE,
            );
        };
        let tr = box_trace(
            self.clip,
            start,
            end,
            mins,
            maxs,
            model_idx,
            brushmask,
            shape == TraceShape::Capsule,
        );
        let ent = if tr.fraction < 1.0 {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        (tr, ent)
    }

    fn cm_transformed_box_trace(
        &self,
        start: [f32; 3],
        end: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        model: i32,
        brushmask: i32,
        origin: [f32; 3],
        angles: [f32; 3],
        shape: TraceShape,
    ) -> (TraceResult, i32) {
        if model == BOX_MODEL_HANDLE || model == CAPSULE_MODEL_HANDLE {
            let tr = trace_against_temp_box(
                start,
                end,
                mins,
                maxs,
                origin,
                self.state.temp_box,
                brushmask,
            );
            let ent = if tr.fraction < 1.0 { 0 } else { ENTITYNUM_NONE };
            return (tr, ent);
        }
        let Ok(model_idx) = usize::try_from(model) else {
            return (
                TraceResult {
                    endpos: end,
                    ..TraceResult::default()
                },
                ENTITYNUM_NONE,
            );
        };
        let tr = transformed_box_trace(
            self.clip,
            start,
            end,
            mins,
            maxs,
            model_idx,
            brushmask,
            origin,
            angles,
            shape == TraceShape::Capsule,
        );
        let ent = if tr.fraction < 1.0 {
            ENTITYNUM_WORLD
        } else {
            ENTITYNUM_NONE
        };
        (tr, ent)
    }

    fn cm_mark_fragments(
        &self,
        points: &[[f32; 3]],
        projection: [f32; 3],
        max_points: usize,
        max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        self.renderer
            .mark_fragments(points, projection, max_points, max_fragments)
    }

    fn s_start_sound(
        &mut self,
        origin: Option<[f32; 3]>,
        entity_num: i32,
        ent_channel: i32,
        sfx: i32,
    ) {
        self.queue_sound(CgameSoundEvent::StartSound {
            origin,
            entity_num,
            channel: sound_channel_from_i32(ent_channel),
            sfx,
        });
    }

    fn s_start_local_sound(&mut self, sfx: i32, channel_num: i32) {
        self.queue_sound(CgameSoundEvent::StartLocalSound {
            sfx,
            channel: sound_channel_from_i32(channel_num),
        });
    }

    fn s_clear_looping_sounds(&mut self, kill_all: i32) {
        let mode = if kill_all != 0 {
            LoopClearMode::KillAll
        } else {
            LoopClearMode::TransientOnly
        };
        self.queue_sound(CgameSoundEvent::ClearLoopingSounds { mode });
    }

    fn s_add_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: i32,
    ) {
        self.queue_sound(CgameSoundEvent::AddLoopingSound {
            entity_num,
            origin,
            velocity,
            sfx,
        });
    }

    fn s_add_real_looping_sound(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        velocity: [f32; 3],
        sfx: i32,
    ) {
        self.queue_sound(CgameSoundEvent::AddRealLoopingSound {
            entity_num,
            origin,
            velocity,
            sfx,
        });
    }

    fn s_stop_looping_sound(&mut self, entity_num: i32) {
        self.queue_sound(CgameSoundEvent::StopLoopingSound { entity_num });
    }

    fn s_update_entity_position(&mut self, entity_num: i32, origin: [f32; 3]) {
        self.queue_sound(CgameSoundEvent::UpdateEntityPosition { entity_num, origin });
    }

    fn s_respatialize(
        &mut self,
        entity_num: i32,
        origin: [f32; 3],
        axis: [[f32; 3]; 3],
        inwater: i32,
    ) {
        let water = if inwater != 0 {
            WaterState::Underwater
        } else {
            WaterState::Dry
        };
        self.queue_sound(CgameSoundEvent::Respatialize {
            entity_num,
            origin,
            axis,
            water,
        });
    }

    fn s_register_sound(&mut self, sample: &str, _compressed: i32) -> i32 {
        if sample.is_empty() {
            return 0;
        }
        let key = sample.to_ascii_lowercase();
        if let Some(&existing) = self.state.sound_by_name.get(&key) {
            return existing;
        }
        self.state.sound_paths.push(sample.to_owned());
        let handle = i32::try_from(self.state.sound_paths.len()).unwrap_or(0);
        if handle > 0 {
            self.state.sound_by_name.insert(key, handle);
        }
        handle
    }

    fn s_start_background_track(&mut self, intro: &str, loop_track: &str) {
        self.queue_sound(CgameSoundEvent::StartBackgroundTrack {
            intro: intro.to_owned(),
            loop_track: loop_track.to_owned(),
        });
    }

    fn s_stop_background_track(&mut self) {
        self.queue_sound(CgameSoundEvent::StopBackgroundTrack);
    }

    fn r_load_world_map(&mut self, mapname: &str) {
        let changed = self
            .state
            .loaded_world_map
            .as_deref()
            .is_none_or(|prev| !prev.eq_ignore_ascii_case(mapname));
        self.state.loaded_world_map = Some(mapname.to_owned());
        if !changed && self.renderer.world().is_some() {
            return;
        }
        if let Some(bytes) = load_bsp_bytes(self.paks, mapname) {
            let _ = self.renderer.load_world_bytes(&bytes);
        } else {
            self.renderer.load_world(mapname);
        }
    }

    fn r_register_model(&mut self, name: &str) -> QHandle {
        self.renderer.register_model(name)
    }

    fn r_register_skin(&mut self, name: &str) -> QHandle {
        self.renderer.register_skin(name)
    }

    fn r_register_shader(&mut self, name: &str) -> QHandle {
        self.renderer.register_shader(name)
    }

    fn r_register_shader_no_mip(&mut self, name: &str) -> QHandle {
        self.renderer.register_shader_no_mip(name)
    }

    fn r_clear_scene(&mut self) {
        self.renderer.clear_scene();
    }

    fn r_add_ref_entity_to_scene(&mut self, entity: &RefEntity) {
        self.state.frame_stats.ref_entities_submitted = self
            .state
            .frame_stats
            .ref_entities_submitted
            .saturating_add(1);
        self.renderer.add_ref_entity_to_scene(entity);
    }

    fn r_add_poly_to_scene(&mut self, shader: QHandle, verts: &[PolyVert], num_polys: i32) {
        if verts.is_empty() {
            return;
        }
        let count = usize::try_from(num_polys.max(1)).unwrap_or(1);
        if count > 1 && verts.len() >= count {
            let stride = verts.len() / count;
            if stride > 0 {
                for poly in verts.chunks_exact(stride).take(count) {
                    self.renderer.add_poly_to_scene(shader, poly);
                    self.state.frame_stats.polys_submitted =
                        self.state.frame_stats.polys_submitted.saturating_add(1);
                }
                return;
            }
        }
        self.renderer.add_poly_to_scene(shader, verts);
        self.state.frame_stats.polys_submitted =
            self.state.frame_stats.polys_submitted.saturating_add(1);
    }

    fn r_light_for_point(&self, point: [f32; 3]) -> Option<EntityLight> {
        self.renderer.light_for_point(point)
    }

    fn r_add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.state.frame_stats.dlights_submitted =
            self.state.frame_stats.dlights_submitted.saturating_add(1);
        self.renderer.add_light_to_scene(org, intensity, rgb);
    }

    fn r_add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
        self.state.frame_stats.dlights_submitted =
            self.state.frame_stats.dlights_submitted.saturating_add(1);
        self.renderer
            .add_additive_light_to_scene(org, intensity, rgb);
    }

    fn r_render_scene(&mut self, refdef: &RefDef) {
        self.state.frame_stats.render_scene_calls =
            self.state.frame_stats.render_scene_calls.saturating_add(1);
        self.renderer.render_scene(refdef);
    }

    fn r_set_color(&mut self, rgba: Option<[f32; 4]>) {
        self.state.frame_stats.set_color_calls =
            self.state.frame_stats.set_color_calls.saturating_add(1);
        self.renderer.set_color(rgba);
    }

    fn r_draw_stretch_pic(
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
        self.state.frame_stats.draw_stretch_pic_calls = self
            .state
            .frame_stats
            .draw_stretch_pic_calls
            .saturating_add(1);
        self.renderer
            .draw_stretch_pic(x, y, w, h, s1, t1, s2, t2, shader);
    }

    fn r_model_bounds(&self, model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        self.renderer.model_bounds(model)
    }

    fn r_lerp_tag(
        &self,
        model: QHandle,
        start_frame: i32,
        end_frame: i32,
        frac: f32,
        tag_name: &str,
    ) -> Option<Orientation> {
        self.renderer
            .lerp_tag(model, start_frame, end_frame, frac, tag_name)
    }

    fn r_remap_shader(&mut self, old_shader: &str, new_shader: &str, time_offset: &str) {
        self.renderer
            .remap_shader(old_shader, new_shader, time_offset);
    }

    fn r_in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        self.renderer.in_pvs(p1, p2)
    }

    fn get_entity_token(&mut self) -> Option<String> {
        self.state.entity_tokens.next_token()
    }

    fn get_glconfig(&self) -> GlConfig {
        self.renderer.gl_config().clone()
    }

    fn get_game_state(&self) -> CgameGameState {
        self.state.game_state.clone()
    }

    fn get_current_snapshot_number(&self) -> (i32, i32) {
        self.state.snapshots.latest_number_and_time()
    }

    fn get_snapshot(&self, snapshot_number: i32) -> Option<CgameSnapshot> {
        self.state.snapshots.get(snapshot_number)
    }

    fn get_server_command(&mut self, server_command_number: i32) -> bool {
        let Some(text) = self
            .state
            .server_commands
            .get(server_command_number)
            .map(str::to_owned)
        else {
            return false;
        };
        self.state.server_commands.last_executed_sequence = server_command_number;
        self.state.cmd_args = tokenize_q3_command(&text);
        self.apply_configstring_command();
        true
    }

    fn get_current_cmd_number(&self) -> i32 {
        self.state.user_cmds.current_cmd_number()
    }

    fn get_user_cmd(&self, cmd_number: i32) -> Option<UserCmd> {
        self.state.user_cmds.get(cmd_number)
    }

    fn set_user_cmd_value(&mut self, user_cmd_value: i32, sensitivity_scale: f32) {
        self.state.selected_weapon = user_cmd_value;
        if sensitivity_scale.is_finite() && sensitivity_scale > 0.0 {
            self.state.sensitivity_scale = sensitivity_scale;
        }
    }

    fn key_is_down(&self, key: i32) -> bool {
        self.state.down_keys.contains(&key)
    }

    fn key_get_catcher(&self) -> i32 {
        self.state.key_catcher
    }

    fn key_set_catcher(&mut self, catcher: i32) {
        self.state.key_catcher = catcher;
    }
}

fn ring_index(sequence: i32, mask: usize) -> usize {
    let raw = u32::from_ne_bytes(sequence.to_ne_bytes());
    usize::try_from(raw).unwrap_or(0) & mask
}

fn is_custom_mod_name(fs_game: &str) -> bool {
    let trimmed = fs_game.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("baseq3")
}

fn candidate_mod_dir(fs_game: &str, paks: &PakSet) -> Option<PathBuf> {
    if !is_custom_mod_name(fs_game) {
        return None;
    }
    let basedir = paks.basedir()?;
    if basedir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(fs_game.trim()))
    {
        return Some(basedir.to_path_buf());
    }
    let parent = basedir.parent()?;
    let sibling = parent.join(fs_game.trim());
    sibling.is_dir().then_some(sibling)
}

fn mod_provides_cgame_qvm(fs_game: &str, paks: &PakSet) -> bool {
    let Some(mod_dir) = candidate_mod_dir(fs_game, paks) else {
        return false;
    };
    if mod_dir.join(CGAME_QVM_PATH).is_file() {
        return true;
    }
    PakSet::open(&mod_dir).is_ok_and(|mod_paks| mod_paks.contains_file(CGAME_QVM_PATH))
}

fn read_cgame_qvm_bytes(fs_game: &str, paks: &PakSet) -> Result<Vec<u8>, CgameVmBridgeError> {
    if let Some(mod_dir) = candidate_mod_dir(fs_game, paks) {
        let loose_qvm = mod_dir.join(CGAME_QVM_PATH);
        if loose_qvm.is_file() {
            return std::fs::read(&loose_qvm)
                .map_err(|err| CgameVmBridgeError::Asset(err.to_string()));
        }
        if let Ok(mod_paks) = PakSet::open(&mod_dir)
            && let Ok(Some(bytes)) = mod_paks.read_file(CGAME_QVM_PATH)
        {
            return Ok(bytes);
        }
    }
    match paks.read_file_with_loose(CGAME_QVM_PATH) {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Err(CgameVmBridgeError::MissingQvm),
        Err(err) => Err(CgameVmBridgeError::Asset(err.to_string())),
    }
}

fn load_bsp_bytes(paks: &PakSet, mapname: &str) -> Option<Vec<u8>> {
    if let Ok(Some(bytes)) = paks.read_file_with_loose(mapname) {
        return Some(bytes);
    }
    let normalized = mapname.trim().trim_start_matches("maps/");
    let stem = normalized.strip_suffix(".bsp").unwrap_or(normalized);
    paks.load_bsp(stem).ok()
}

const fn sound_channel_from_i32(raw: i32) -> SoundChannelKind {
    match raw {
        1 => SoundChannelKind::Local,
        2 => SoundChannelKind::Weapon,
        3 => SoundChannelKind::Voice,
        4 => SoundChannelKind::Item,
        5 => SoundChannelKind::Body,
        6 => SoundChannelKind::LocalSound,
        _ => SoundChannelKind::Auto,
    }
}

/// Tokenize a Quake III command line following `Cmd_TokenizeString` quoting and comment rules.
#[must_use]
pub(crate) fn tokenize_q3_command(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut i = 0_usize;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] <= b' ' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            break;
        }
        if bytes[i] == b'"' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            tokens.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
            if i < bytes.len() && bytes[i] == b'"' {
                i += 1;
            }
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] > b' ' {
                if bytes[i] == b'"'
                    || (i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/')
                {
                    break;
                }
                i += 1;
            }
            tokens.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
        }
    }
    tokens
}

fn point_in_temp_box(point: [f32; 3], origin: [f32; 3], temp: TempBoxModel) -> i32 {
    let local = [
        point[0] - origin[0],
        point[1] - origin[1],
        point[2] - origin[2],
    ];
    let inside = local[0] >= temp.mins[0]
        && local[0] <= temp.maxs[0]
        && local[1] >= temp.mins[1]
        && local[1] <= temp.maxs[1]
        && local[2] >= temp.mins[2]
        && local[2] <= temp.maxs[2];
    if inside {
        CONTENTS_SOLID | CONTENTS_BODY
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug)]
struct SlabClipState {
    enter_frac: f32,
    leave_frac: f32,
    start_out: bool,
    get_out: bool,
    hit_plane: CPlane,
}

impl Default for SlabClipState {
    fn default() -> Self {
        Self {
            enter_frac: -1.0,
            leave_frac: 1.0,
            start_out: false,
            get_out: false,
            hit_plane: CPlane::default(),
        }
    }
}

fn clip_temp_box_face(
    slab: &mut SlabClipState,
    axis: usize,
    sign: f32,
    bound: f32,
    start_coord: f32,
    end_coord: f32,
) -> Option<()> {
    let (d1, d2) = if sign < 0.0 {
        (bound - start_coord, bound - end_coord)
    } else {
        (start_coord - bound, end_coord - bound)
    };
    if d1 > 0.0 {
        slab.start_out = true;
    }
    if d2 > 0.0 {
        slab.get_out = true;
    }
    if d1 > 0.0 && (d2 >= SURFACE_CLIP_EPSILON || d2 >= d1) {
        return None;
    }
    if d1 <= 0.0 && d2 <= 0.0 {
        return Some(());
    }
    if d1 > d2 {
        let f = ((d1 - SURFACE_CLIP_EPSILON) / (d1 - d2)).max(0.0);
        if f > slab.enter_frac {
            slab.enter_frac = f;
            let mut normal = [0.0_f32; 3];
            normal[axis] = sign;
            slab.hit_plane = CPlane {
                normal,
                dist: if sign < 0.0 { -bound } else { bound },
                signbits: if sign < 0.0 { 1 << axis } else { 0 },
            };
        }
    } else {
        let f = ((d1 + SURFACE_CLIP_EPSILON) / (d1 - d2)).min(1.0);
        if f < slab.leave_frac {
            slab.leave_frac = f;
        }
    }
    Some(())
}

fn trace_against_temp_box(
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
    origin: [f32; 3],
    temp: TempBoxModel,
    brushmask: i32,
) -> TraceResult {
    let _ = temp.shape;
    let box_contents = CONTENTS_SOLID | CONTENTS_BODY;
    let no_hit = TraceResult {
        endpos: end,
        ..TraceResult::default()
    };
    if (brushmask & box_contents) == 0 {
        return no_hit;
    }

    let expanded_min = [
        origin[0] + temp.mins[0] - maxs[0],
        origin[1] + temp.mins[1] - maxs[1],
        origin[2] + temp.mins[2] - maxs[2],
    ];
    let expanded_max = [
        origin[0] + temp.maxs[0] - mins[0],
        origin[1] + temp.maxs[1] - mins[1],
        origin[2] + temp.maxs[2] - mins[2],
    ];

    let mut slab = SlabClipState::default();
    for axis in 0..3 {
        for &(sign, bound) in &[
            (-1.0_f32, expanded_min[axis]),
            (1.0_f32, expanded_max[axis]),
        ] {
            if clip_temp_box_face(&mut slab, axis, sign, bound, start[axis], end[axis]).is_none() {
                return no_hit;
            }
        }
    }

    if !slab.start_out {
        return TraceResult {
            allsolid: !slab.get_out,
            startsolid: true,
            fraction: 0.0,
            endpos: start,
            plane: CPlane::default(),
            surface_flags: 0,
            contents: box_contents,
        };
    }

    if slab.enter_frac < slab.leave_frac && (0.0..1.0).contains(&slab.enter_frac) {
        let f = slab.enter_frac;
        let endpos = [
            start[0] + f * (end[0] - start[0]),
            start[1] + f * (end[1] - start[1]),
            start[2] + f * (end[2] - start[2]),
        ];
        return TraceResult {
            allsolid: false,
            startsolid: false,
            fraction: f,
            endpos,
            plane: slab.hit_plane,
            surface_flags: 0,
            contents: box_contents,
        };
    }

    no_hit
}

fn current_utc_qtime() -> QTime {
    let Ok(dur) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return QTime::default();
    };
    let secs = i64::try_from(dur.as_secs()).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let tm_hour = i32::try_from(rem / 3_600).unwrap_or(0);
    let tm_min = i32::try_from((rem % 3_600) / 60).unwrap_or(0);
    let tm_sec = i32::try_from(rem % 60).unwrap_or(0);
    let tm_wday = i32::try_from((days + 4).rem_euclid(7)).unwrap_or(0);

    // Civil date from Unix days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    QTime {
        tm_sec,
        tm_min,
        tm_hour,
        tm_mday: i32::try_from(d).unwrap_or(1),
        tm_mon: i32::try_from(m - 1).unwrap_or(0),
        tm_year: i32::try_from(year - 1900).unwrap_or(70),
        tm_wday,
        tm_yday: i32::try_from(doy).unwrap_or(0),
        tm_isdst: 0,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use ioq3_cgame::cg_public::{CgameGameState, CgameSnapshot};
    use ioq3_cgame::cg_snapshot::{CS_SERVERINFO, CS_SYSTEMINFO};
    use ioq3_cgame::cg_weapons::WP_MACHINEGUN;
    use ioq3_game::bg_public::{
        CS_GAME_VERSION, CS_ITEMS, CS_PLAYERS, STAT_HEALTH, STAT_MAX_HEALTH, STAT_WEAPONS,
    };
    use ioq3_qcommon::cm_load::ClipMap;
    use ioq3_qcommon::msg::UserCmd;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::renderer::Q3Renderer;
    use ioq3_renderer::types::{RefExport, StereoFrame};

    use super::*;

    #[test]
    fn tokenize_q3_command_handles_quotes_and_comments() {
        assert_eq!(
            tokenize_q3_command("cs 0 \"\\mapname\\q3dm1\\g_gametype\\0\" // comment"),
            vec!["cs", "0", "\\mapname\\q3dm1\\g_gametype\\0"]
        );
        assert_eq!(tokenize_q3_command("  weapon   5  "), vec!["weapon", "5"]);
    }

    #[test]
    fn cgame_vm_mode_defaults_to_native_and_parses_cvar_values() {
        let console = ConsoleState::new();
        assert_eq!(
            console.cvar_int("cl_vm_cgame"),
            0,
            "cl_vm_cgame must default to 0 (native CgRuntime)"
        );
        assert_eq!(CgameVmMode::from_cvar_int(0), CgameVmMode::Native);
        assert_eq!(CgameVmMode::from_cvar_int(1), CgameVmMode::ForceQvm);
        assert_eq!(CgameVmMode::from_cvar_int(2), CgameVmMode::AutoModQvm);
        assert_eq!(CgameVmMode::from_cvar_int(99), CgameVmMode::Native);
    }

    #[test]
    fn auto_mod_qvm_detects_custom_fs_game_sibling_qvm_and_skips_baseq3() {
        const EMPTY_ZIP_EOCD: [u8; 22] = [
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let root = std::env::temp_dir().join(format!(
            "ioq3_cgame_vm_mod_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let baseq3 = root.join("baseq3");
        let mod_vm = root.join("osp").join("vm");
        std::fs::create_dir_all(&baseq3).expect("create baseq3 dir");
        std::fs::write(baseq3.join("pak0.pk3"), EMPTY_ZIP_EOCD).expect("write empty pak0.pk3");
        std::fs::create_dir_all(&mod_vm).expect("create mod vm dir");
        std::fs::write(mod_vm.join("cgame.qvm"), b"custom-osp-qvm").expect("write mod qvm");

        let paks = PakSet::open(&baseq3).expect("open baseq3");
        assert!(
            !CgameVmMode::Native.should_use_qvm("osp", &paks),
            "Native mode (0) must never enable QVM"
        );
        assert!(
            !CgameVmMode::AutoModQvm.should_use_qvm("", &paks),
            "AutoModQvm (2) must stay native when fs_game is empty"
        );
        assert!(
            !CgameVmMode::AutoModQvm.should_use_qvm("baseq3", &paks),
            "AutoModQvm (2) must stay native for baseq3"
        );
        assert!(
            CgameVmMode::AutoModQvm.should_use_qvm("osp", &paks),
            "AutoModQvm (2) must auto-enable when sibling mod provides vm/cgame.qvm"
        );
        assert!(
            !CgameVmMode::AutoModQvm.should_use_qvm("missingmod", &paks),
            "AutoModQvm (2) must stay native when mod has no vm/cgame.qvm"
        );
        let bytes = read_cgame_qvm_bytes("osp", &paks).expect("read mod cgame.qvm");
        assert_eq!(
            bytes, b"custom-osp-qvm",
            "mod vm/cgame.qvm must take precedence over baseq3"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_and_usercmd_rings_wrap_and_retrieve_exact_sequences() {
        let mut snaps = SnapshotRing::new();
        for seq in 1..=40 {
            let snap = CgameSnapshot {
                server_time: seq * 50,
                ..CgameSnapshot::default()
            };
            snaps.push(seq, snap);
        }
        assert_eq!(
            snaps.latest_number_and_time(),
            (40, 2000),
            "snapshot ring must track latest sequence and server_time"
        );
        assert!(
            snaps.get(1).is_none(),
            "evicted snapshot sequence 1 must not alias slot 33"
        );
        assert_eq!(
            snaps.get(40).map(|s| s.server_time),
            Some(2000),
            "latest snapshot must be retrievable"
        );

        let mut cmds = UserCmdRing::new();
        for seq in 1..=70 {
            cmds.push(
                seq,
                UserCmd {
                    server_time: seq * 8,
                    ..UserCmd::default()
                },
            );
        }
        assert_eq!(cmds.current_cmd_number(), 70, "latest cmd number");
        assert!(
            cmds.get(1).is_none(),
            "evicted cmd 1 must not alias slot 65"
        );
        assert_eq!(
            cmds.get(70).map(|c| c.server_time),
            Some(560),
            "latest usercmd must be retrievable"
        );
    }

    #[test]
    fn temp_box_trace_hits_and_misses_accurately() {
        let temp = TempBoxModel {
            mins: [-15.0, -15.0, -24.0],
            maxs: [15.0, 15.0, 32.0],
            shape: TraceShape::Box,
        };
        let hit = trace_against_temp_box(
            [-100.0, 0.0, 0.0],
            [100.0, 0.0, 0.0],
            [-1.0; 3],
            [1.0; 3],
            [0.0, 0.0, 0.0],
            temp,
            CONTENTS_BODY,
        );
        assert!(
            hit.fraction < 1.0 && !hit.startsolid,
            "trace sweeping through temp box must report clean impact: {hit:?}"
        );
        assert!(
            hit.plane.normal[0] < -0.5,
            "impact normal must face -X toward ray start"
        );

        let miss = trace_against_temp_box(
            [-100.0, 100.0, 0.0],
            [100.0, 100.0, 0.0],
            [-1.0; 3],
            [1.0; 3],
            [0.0, 0.0, 0.0],
            temp,
            CONTENTS_BODY,
        );
        assert!(
            (miss.fraction - 1.0).abs() < f32::EPSILON,
            "disjoint ray must miss temp box cleanly"
        );
    }

    fn build_q3dm1_test_gamestate() -> CgameGameState {
        let mut gs = CgameGameState::new();
        let _ = gs.set_configstring(
            CS_SERVERINFO,
            "\\mapname\\q3dm1\\g_gametype\\0\\sv_maxclients\\16\\sv_hostname\\QVM Bridge Test",
        );
        let _ = gs.set_configstring(CS_SYSTEMINFO, "\\sv_serverid\\1\\sv_pure\\0");
        let _ = gs.set_configstring(
            usize::try_from(CS_GAME_VERSION).expect("CS_GAME_VERSION"),
            "baseq3-1",
        );
        // Mark machinegun item slot present so CG_RegisterGraphics registers weapon assets cleanly.
        let _ = gs.set_configstring(
            usize::try_from(CS_ITEMS).expect("CS_ITEMS"),
            "01111111111111111111111111111111",
        );
        let _ = gs.set_configstring(
            usize::try_from(CS_PLAYERS).expect("CS_PLAYERS"),
            "\\n\\Visor\\t\\0\\model\\sarge\\hmodel\\sarge\\c1\\4\\c2\\5\\hc\\100\\w\\0\\l\\0",
        );
        gs
    }

    fn first_spawn_origin(entity_string: &str) -> [f32; 3] {
        for block in entity_string.split('{').skip(1) {
            if !block.contains("info_player_deathmatch") {
                continue;
            }
            for line in block.lines() {
                let toks = tokenize_q3_command(line);
                if toks.len() >= 2 && toks[0].eq_ignore_ascii_case("origin") {
                    let coords: Vec<f32> = toks[1]
                        .split_whitespace()
                        .filter_map(|v| v.parse::<f32>().ok())
                        .collect();
                    if coords.len() == 3 {
                        return [coords[0], coords[1], coords[2]];
                    }
                }
            }
        }
        [0.0, 0.0, 64.0]
    }

    fn build_initial_test_snapshot(spawn_origin: [f32; 3]) -> CgameSnapshot {
        let mut snap = CgameSnapshot {
            server_time: 1000,
            server_command_sequence: 1,
            ..CgameSnapshot::default()
        };
        snap.ps.command_time = 1000;
        snap.ps.origin = spawn_origin;
        snap.ps.viewheight = 26;
        snap.ps.gravity = 800;
        snap.ps.speed = 320;
        snap.ps.weapon = WP_MACHINEGUN;
        snap.ps.stats[STAT_HEALTH] = 100;
        snap.ps.stats[STAT_MAX_HEALTH] = 100;
        snap.ps.stats[STAT_WEAPONS] = 1 << WP_MACHINEGUN;
        snap.ps.ammo[usize::try_from(WP_MACHINEGUN).expect("wp idx")] = 100;
        snap
    }

    fn seed_q3dm1_bridge(paks: &PakSet, spawn_origin: [f32; 3]) -> LiveCgameVmBridge {
        let mut bridge = LiveCgameVmBridge::from_pak_set(paks).expect("load vm/cgame.qvm");
        bridge.set_game_state(build_q3dm1_test_gamestate());
        bridge.set_time_ms(1000);
        bridge.set_key_catcher(0);
        bridge.set_key_state(32, KeyPressState::Down);
        bridge.set_key_state(32, KeyPressState::Up);
        bridge.push_server_command(1, "print \"Welcome to QVM Bridge\\n\"".to_owned());
        bridge.push_snapshot(1, build_initial_test_snapshot(spawn_origin));
        bridge.push_user_cmd(
            1,
            UserCmd {
                server_time: 1000,
                weapon: u8::try_from(WP_MACHINEGUN).expect("wp u8"),
                ..UserCmd::default()
            },
        );
        bridge
    }

    #[test]
    fn real_pak0_cgame_qvm_init_and_draw_active_frame_through_headless_renderer() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.is_dir() {
            eprintln!(
                "skipping real pak0 cgame QVM bridge test: {} missing",
                basedir.display()
            );
            return;
        }

        let paks = Arc::new(PakSet::open(basedir).expect("open baseq3 paks"));
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load maps/q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("parse q3dm1 ClipMap");
        let spawn_origin = first_spawn_origin(&clip.entity_string);

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        renderer
            .set_assets(Arc::clone(&paks))
            .expect("attach PakSet assets to headless renderer");
        let mut console = ConsoleState::new();
        let mut audio = ClientAudio::open_headless(Some(&paks));
        let mut bridge = seed_q3dm1_bridge(&paks, spawn_origin);

        let mut res = CgameVmResources {
            renderer: &mut renderer,
            clip: &clip,
            paks: &paks,
            console: &mut console,
        };
        // Server message sequence 0 precedes snapshot 1 (matches CL_InitCGame).
        bridge
            .init(&mut res, 0, 0, 0)
            .expect("CG_INIT executes with zero VM traps");
        assert!(
            bridge.errors().is_empty(),
            "CG_INIT errors: {:?}",
            bridge.errors()
        );
        assert!(
            bridge.registered_cvar_count() > 10,
            "CG_INIT must register cg_* cvars"
        );
        assert!(
            !bridge.registered_commands().is_empty(),
            "CG_INIT must add commands"
        );
        assert!(
            bridge.handles_console_command("viewpos"),
            "CG_INIT registers viewpos"
        );
        assert_eq!(bridge.loaded_cm_map(), Some("maps/q3dm1.bsp"), "CM_LoadMap");
        assert_eq!(
            bridge.loaded_world_map(),
            Some("maps/q3dm1.bsp"),
            "R_LoadWorldMap"
        );
        assert!(res.renderer.world().is_some(), "q3dm1 BSP world loaded");

        res.renderer.begin_frame(StereoFrame::Center);
        let frame_stats = bridge
            .draw_active_frame(&mut res, 1000, StereoFrame::Center)
            .expect("CG_DRAW_ACTIVE_FRAME executes with zero VM traps");
        let _ = res.renderer.end_frame();
        let render_stats = res.renderer.last_frame_stats();
        let flushed_sounds = bridge.flush_sounds(&mut audio, &paks);

        assert_eq!(
            bridge.last_frame_stats(),
            frame_stats,
            "recorded frame stats"
        );
        assert!(
            bridge.sensitivity_scale() > 0.0,
            "positive sensitivity scale"
        );
        assert!(
            bridge.errors().is_empty(),
            "draw errors: {:?}",
            bridge.errors()
        );
        assert!(
            frame_stats.render_scene_calls >= 1,
            "R_RenderScene invoked: {frame_stats:?}"
        );
        assert!(
            frame_stats.draw_stretch_pic_calls > 0,
            "2D HUD drawn: {frame_stats:?}"
        );
        assert!(
            render_stats.draw_surfs_rendered > 0 && render_stats.triangles_drawn > 0,
            "3D BSP geometry rendered: {render_stats:?}"
        );
        assert!(
            render_stats.cmds_2d_drawn > 0,
            "2D HUD commands flushed: {render_stats:?}"
        );
        assert!(
            flushed_sounds > 0,
            "sound/respatialize events flushed to ClientAudio"
        );

        let handled = bridge
            .console_command(&mut res, "viewpos")
            .expect("CG_CONSOLE_COMMAND viewpos succeeds");
        assert!(handled, "baseq3 cgame.qvm must handle 'viewpos' command");
        bridge
            .shutdown(&mut res)
            .expect("CG_SHUTDOWN executes with zero VM traps");
    }
}
