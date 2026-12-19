//! Live `vm/qagame.qvm` server game backend (`sv_qvm_game`).
//!
//! Wraps [`GameVmRuntime`], [`ClipMap`], [`WorldSectorTree`], shared entity and
//! client arrays, configstrings, cvars, and a reliable server command queue
//! behind [`ServerGameBackend`] so dedicated (`ioq3ded`) and listen servers can
//! run vanilla or custom mod `vm/qagame.qvm` modules when `sv_vm_game 1` is
//! enabled or when an `fs_game` mod provides `vm/qagame.qvm`.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use ioq3_game::bg_public::PERS_SCORE;
use ioq3_qcommon::cm_load::{ClipMap, CmError};
use ioq3_qcommon::cm_test::{areas_connected, flood_area_connections};
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::cvar::{CVAR_ARCHIVE, CVAR_LATCH, CVAR_ROM, CVAR_SERVERINFO, CVAR_SYSTEMINFO};
use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::md4;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_shared::Parser;
use ioq3_qcommon::vm::VmError;

use crate::sv_ccmds::{GT_FFA, MAX_CLIENTS};
use crate::sv_client::PROTOCOL_VERSION;
use crate::sv_game::{
    AreaPortalState, ClientType, ConnectTiming, EntityTokenStream, GameVmHost, GameVmRuntime,
    RestartMode, SharedEntity, TraceShape, VmCvarState, sv_adjust_area_portal_state,
    sv_entity_contact, sv_in_pvs, sv_in_pvs_ignore_portals, sv_link_entity, sv_set_brush_model,
    sv_unlink_entity,
};
use crate::sv_init::{
    CS_GAME_VERSION, CS_LEVEL_START_TIME, CS_MESSAGE, CS_SERVERINFO, CS_SYSTEMINFO, InfoStringKind,
    SV_WARMUP_FRAME_MSEC, SV_WARMUP_FRAMES, SvConfigStrings, WorldSectorTree, format_info_string,
};
use crate::sv_loopback::{
    CheatPolicy, DEFAULT_HOSTNAME, DEFAULT_SERVER_ID, LocalServerConfig, LocalServerError,
};
use crate::sv_main::DEFAULT_SV_FPS;
use crate::sv_native_game::{
    NativeGameConfig, NativeGameSideEffects, NativeWorldEntity, ServerGameBackend,
};

/// Virtual filesystem path of the Quake III server game QVM module.
pub const GAME_QVM_PATH: &str = "vm/qagame.qvm";

/// Console variable name enabling the `vm/qagame.qvm` server game backend.
pub const SV_VM_GAME_CVAR: &str = "sv_vm_game";

/// Default deterministic PRNG seed passed to `GAME_INIT`.
pub const DEFAULT_QVM_SEED: i32 = 0x51a7_3c19;

const MAX_GENTITIES_USIZE: usize = 1024;
const DEFAULT_MAX_CLIENTS: usize = 16;

// ============================================================================
// Configuration, Lifecycle & Errors
// ============================================================================

/// Configuration for [`QvmGameServer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QvmGameConfig {
    /// Active map name without `maps/` prefix or `.bsp` extension.
    pub map_name: String,
    /// Quake III gametype (`g_gametype`, default `0` = FFA).
    pub gametype: i32,
    /// Maximum simultaneous client slots (`1..=64`).
    pub max_clients: usize,
    /// Score target before intermission (`fraglimit`).
    pub frag_limit: i32,
    /// Match time limit in minutes (`timelimit`).
    pub time_limit_minutes: i32,
    /// CTF capture limit (`capturelimit`).
    pub capture_limit: i32,
    /// Server simulation frame rate in Hz (`sv_fps`).
    pub sv_fps: i32,
    /// Advertised server hostname (`sv_hostname`).
    pub hostname: String,
    /// Whether `sv_cheats` is enabled.
    pub allow_cheats: CheatPolicy,
    /// Optional server join password (`g_password`).
    pub password: Option<String>,
    /// Active mod directory (`fs_game`; empty for `baseq3`).
    pub fs_game: String,
    /// Server instance identifier (`sv_serverid`).
    pub server_id: i32,
    /// Whether `bot_enable` is seeded to `1` (defaults to `false`).
    pub bot_enable: bool,
}

impl Default for QvmGameConfig {
    fn default() -> Self {
        Self {
            map_name: String::new(),
            gametype: GT_FFA,
            max_clients: DEFAULT_MAX_CLIENTS,
            frag_limit: 20,
            time_limit_minutes: 0,
            capture_limit: 8,
            sv_fps: DEFAULT_SV_FPS,
            hostname: DEFAULT_HOSTNAME.to_owned(),
            allow_cheats: CheatPolicy::Disabled,
            password: None,
            fs_game: String::new(),
            server_id: DEFAULT_SERVER_ID,
            bot_enable: false,
        }
    }
}

impl QvmGameConfig {
    fn normalized(mut self) -> Self {
        self.max_clients = self.max_clients.clamp(1, MAX_CLIENTS);
        self.sv_fps = self.sv_fps.max(1);
        if self.hostname.is_empty() {
            DEFAULT_HOSTNAME.clone_into(&mut self.hostname);
        }
        if self.server_id == 0 {
            self.server_id = DEFAULT_SERVER_ID;
        }
        self
    }

    fn effective_password(&self) -> Option<&str> {
        self.password
            .as_deref()
            .filter(|pw| !pw.is_empty() && !pw.eq_ignore_ascii_case("none"))
    }
}

impl From<&LocalServerConfig> for QvmGameConfig {
    fn from(cfg: &LocalServerConfig) -> Self {
        Self {
            map_name: cfg.map_name.clone(),
            gametype: cfg.gametype,
            max_clients: cfg.max_clients,
            sv_fps: cfg.sv_fps,
            hostname: cfg.hostname.clone(),
            allow_cheats: cfg.allow_cheats,
            password: cfg.password.clone(),
            server_id: cfg.server_id,
            ..Self::default()
        }
    }
}

impl From<&NativeGameConfig> for QvmGameConfig {
    fn from(cfg: &NativeGameConfig) -> Self {
        Self {
            map_name: cfg.map_name.clone(),
            gametype: cfg.gametype,
            max_clients: cfg.max_clients,
            frag_limit: cfg.frag_limit,
            time_limit_minutes: cfg.time_limit_minutes,
            ..Self::default()
        }
    }
}

/// Lifecycle phase of a [`QvmGameServer`] instance.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum QvmLifecycleState {
    /// `vm/qagame.qvm` is loaded but `GAME_INIT` has not run yet.
    #[default]
    Uninitialized,
    /// `GAME_INIT` succeeded and the game VM is actively simulating.
    Running,
    /// `GAME_SHUTDOWN` has been invoked.
    ShutDown,
}

/// Errors produced while loading, initializing, or stepping [`QvmGameServer`].
#[derive(Debug)]
pub enum QvmGameError {
    /// Map name was empty or whitespace-only.
    InvalidMapName,
    /// `vm/qagame.qvm` was not found in the supplied [`PakSet`].
    MissingGameVm,
    /// Archive or loose asset reading failed.
    Asset(AssetError),
    /// BSP collision model loading failed.
    ClipMap(CmError),
    /// QVM bytecode verification or execution trapped.
    Vm(VmError),
    /// The game module raised `G_ERROR`.
    GameError(String),
    /// Operation required `init_map` to succeed before running.
    NotInitialized,
}

impl fmt::Display for QvmGameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMapName => f.write_str("qvm game server: empty map name"),
            Self::MissingGameVm => write!(f, "qvm game server: {GAME_QVM_PATH} not found"),
            Self::Asset(err) => write!(f, "qvm game asset error: {err}"),
            Self::ClipMap(err) => write!(f, "qvm game clipmap error: {err}"),
            Self::Vm(err) => write!(f, "qvm game VM error: {err}"),
            Self::GameError(msg) => write!(f, "qvm game G_ERROR: {msg}"),
            Self::NotInitialized => f.write_str("qvm game server: map not initialized"),
        }
    }
}

impl std::error::Error for QvmGameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Asset(err) => Some(err),
            Self::ClipMap(err) => Some(err),
            Self::Vm(err) => Some(err),
            Self::InvalidMapName
            | Self::MissingGameVm
            | Self::GameError(_)
            | Self::NotInitialized => None,
        }
    }
}

impl From<AssetError> for QvmGameError {
    fn from(err: AssetError) -> Self {
        Self::Asset(err)
    }
}

impl From<CmError> for QvmGameError {
    fn from(err: CmError) -> Self {
        Self::ClipMap(err)
    }
}

impl From<VmError> for QvmGameError {
    fn from(err: VmError) -> Self {
        Self::Vm(err)
    }
}

impl From<QvmGameError> for LocalServerError {
    fn from(err: QvmGameError) -> Self {
        match err {
            QvmGameError::InvalidMapName => Self::InvalidMapName,
            QvmGameError::MissingGameVm => {
                Self::GameError(format!("{GAME_QVM_PATH} not found in pak set"))
            }
            QvmGameError::Asset(e) => Self::Asset(e),
            QvmGameError::ClipMap(e) => Self::ClipMap(e),
            QvmGameError::Vm(e) => Self::Vm(e),
            QvmGameError::GameError(msg) => Self::GameError(msg),
            QvmGameError::NotInitialized => {
                Self::GameError("QVM game server is not initialized".to_owned())
            }
        }
    }
}

// ============================================================================
// PakSet Helpers
// ============================================================================

/// Load `vm/qagame.qvm` bytes from `paks`, checking loaded `.pk3` archives
/// first and falling back to a loose file in `paks.basedir()`.
///
/// # Errors
///
/// Returns [`QvmGameError::Asset`] on I/O or decompression failure, or
/// [`QvmGameError::MissingGameVm`] when `vm/qagame.qvm` is absent.
pub fn load_qagame_qvm_bytes(paks: &PakSet) -> Result<Vec<u8>, QvmGameError> {
    if let Some(bytes) = paks.read_file(GAME_QVM_PATH)? {
        return Ok(bytes);
    }
    if let Some(bytes) = paks.read_loose_file(GAME_QVM_PATH)? {
        return Ok(bytes);
    }
    Err(QvmGameError::MissingGameVm)
}

/// Return whether `paks` contains `vm/qagame.qvm` inside any `.pk3` archive
/// or as a loose file in `paks.basedir()`.
#[must_use]
pub fn pak_set_has_qagame_qvm(paks: &PakSet) -> bool {
    paks.contains_file(GAME_QVM_PATH)
        || paks.read_loose_file(GAME_QVM_PATH).ok().flatten().is_some()
}

// ============================================================================
// Host State & GameVmHost Syscall Bridge
// ============================================================================

#[derive(Clone, Debug)]
struct QvmCvarMeta {
    canonical_name: String,
    flags: i32,
    handle: Option<i32>,
    modification_count: i32,
    last_value: String,
}

#[derive(Debug)]
struct QvmHostState {
    config: QvmGameConfig,
    level_time_ms: i32,
    map_checksum: i32,
    clip_map: ClipMap,
    world: WorldSectorTree,
    configstrings: SvConfigStrings,
    cvars: HashMap<String, String>,
    cvar_meta: HashMap<String, QvmCvarMeta>,
    cvar_handles: HashMap<i32, String>,
    next_cvar_handle: i32,
    entity_tokens: EntityTokenStream,
    userinfos: Vec<String>,
    last_usercmds: Vec<UserCmd>,
    paks: Option<PakSet>,
    open_files: HashMap<i32, (Vec<u8>, usize)>,
    next_file_handle: i32,
    reliable_commands: VecDeque<(i32, String)>,
    console_log: Vec<String>,
    console_commands: Vec<(i32, String)>,
    dropped_clients: Vec<(i32, String)>,
    errors: Vec<String>,
}

impl QvmHostState {
    fn new(config: QvmGameConfig, paks: Option<PakSet>) -> Self {
        let max_clients = config.max_clients;
        let mut world = WorldSectorTree::new();
        world.clear_world([-4096.0; 3], [4096.0; 3]);

        let mut host = Self {
            config,
            level_time_ms: 0,
            map_checksum: 0,
            clip_map: ClipMap::default(),
            world,
            configstrings: SvConfigStrings::new(),
            cvars: HashMap::new(),
            cvar_meta: HashMap::new(),
            cvar_handles: HashMap::new(),
            next_cvar_handle: 1,
            entity_tokens: EntityTokenStream::default(),
            userinfos: vec![String::new(); max_clients],
            last_usercmds: vec![UserCmd::default(); max_clients],
            paks,
            open_files: HashMap::new(),
            next_file_handle: 1,
            reliable_commands: VecDeque::new(),
            console_log: Vec::new(),
            console_commands: Vec::new(),
            dropped_clients: Vec::new(),
            errors: Vec::new(),
        };
        host.seed_initial_cvars();
        host
    }

    fn seed_initial_cvars(&mut self) {
        let max_clients_str = self.config.max_clients.to_string();
        let gametype_str = self.config.gametype.to_string();
        let frag_str = self.config.frag_limit.to_string();
        let time_str = self.config.time_limit_minutes.to_string();
        let cap_str = self.config.capture_limit.to_string();
        let fps_str = self.config.sv_fps.to_string();
        let server_id_str = self.config.server_id.to_string();
        let protocol_str = PROTOCOL_VERSION.to_string();
        let hostname = self.config.hostname.clone();
        let map_name = self.config.map_name.clone();
        let fs_game = self.config.fs_game.clone();
        let cheats_str = self.config.allow_cheats.as_cvar_str();
        let password = self.config.effective_password().unwrap_or("").to_owned();
        let need_pass = if password.is_empty() { "0" } else { "1" };
        let bot_enable = if self.config.bot_enable { "1" } else { "0" };

        self.seed_cvar("capturelimit", &cap_str, CVAR_SERVERINFO);
        self.seed_cvar("dmflags", "0", CVAR_SERVERINFO);
        self.seed_cvar("fraglimit", &frag_str, CVAR_SERVERINFO);
        self.seed_cvar("gamename", "Quake3Arena", CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("protocol", &protocol_str, CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("timelimit", &time_str, CVAR_SERVERINFO);
        self.seed_cvar("version", "ioquake3-rs 1.36", CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("g_gametype", &gametype_str, CVAR_SERVERINFO | CVAR_LATCH);
        self.seed_cvar("mapname", &map_name, CVAR_SERVERINFO | CVAR_ROM);
        self.seed_cvar("sv_hostname", &hostname, CVAR_SERVERINFO | CVAR_ARCHIVE);
        self.seed_cvar(
            "sv_maxclients",
            &max_clients_str,
            CVAR_SERVERINFO | CVAR_LATCH,
        );
        self.seed_cvar("sv_privateClients", "0", CVAR_SERVERINFO);
        self.seed_cvar("g_needpass", need_pass, CVAR_SERVERINFO);

        self.seed_cvar("sv_cheats", cheats_str, CVAR_SYSTEMINFO | CVAR_ROM);
        self.seed_cvar("sv_serverid", &server_id_str, CVAR_SYSTEMINFO | CVAR_ROM);
        self.seed_cvar("sv_pure", "0", CVAR_SYSTEMINFO);
        self.seed_cvar("fs_game", &fs_game, CVAR_SYSTEMINFO | CVAR_ROM);

        self.seed_cvar("sv_fps", &fps_str, 0);
        self.seed_cvar("sv_mapChecksum", "0", CVAR_ROM);
        self.seed_cvar("sv_running", "0", 0);
        self.seed_cvar("cl_paused", "0", 0);
        self.seed_cvar("nextmap", "map_restart 0", 0);
        self.seed_cvar("bot_enable", bot_enable, CVAR_LATCH);
        self.seed_cvar("g_log", "", 0);
        self.seed_cvar("g_password", &password, 0);
        self.seed_cvar(SV_VM_GAME_CVAR, "1", CVAR_LATCH);
    }

    fn seed_cvar(&mut self, name: &str, value: &str, flags: i32) {
        let lower = name.to_ascii_lowercase();
        let entry = self.cvar_meta.entry(lower).or_insert_with(|| QvmCvarMeta {
            canonical_name: name.to_owned(),
            flags: 0,
            handle: None,
            modification_count: 0,
            last_value: String::new(),
        });
        entry.flags |= flags;
        if entry.last_value != value || entry.modification_count == 0 {
            entry.modification_count = entry.modification_count.saturating_add(1);
            entry.last_value.clear();
            entry.last_value.push_str(value);
        }
        set_cvar_map_entry(&mut self.cvars, &entry.canonical_name, value);
    }

    fn set_cvar(&mut self, name: &str, value: &str) {
        let lower = name.to_ascii_lowercase();
        let entry = self.cvar_meta.entry(lower).or_insert_with(|| QvmCvarMeta {
            canonical_name: name.to_owned(),
            flags: 0,
            handle: None,
            modification_count: 0,
            last_value: String::new(),
        });
        if entry.last_value != value || entry.modification_count == 0 {
            entry.modification_count = entry.modification_count.saturating_add(1);
            entry.last_value.clear();
            entry.last_value.push_str(value);
        }
        set_cvar_map_entry(&mut self.cvars, &entry.canonical_name, value);
    }

    fn register_cvar(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState {
        let lower = name.to_ascii_lowercase();
        let value = if let Some(existing) = find_cvar_value(&self.cvars, name) {
            existing.to_owned()
        } else {
            self.cvars.insert(name.to_owned(), default_value.to_owned());
            default_value.to_owned()
        };

        let next_handle = &mut self.next_cvar_handle;
        let handles = &mut self.cvar_handles;
        let meta = self
            .cvar_meta
            .entry(lower.clone())
            .or_insert_with(|| QvmCvarMeta {
                canonical_name: name.to_owned(),
                flags: 0,
                handle: None,
                modification_count: 1,
                last_value: value.clone(),
            });
        meta.flags |= flags;
        if meta.last_value != value {
            meta.modification_count = meta.modification_count.saturating_add(1);
            meta.last_value.clone_from(&value);
        }
        let handle = if let Some(h) = meta.handle {
            h
        } else {
            let h = *next_handle;
            *next_handle = next_handle.saturating_add(1);
            meta.handle = Some(h);
            handles.insert(h, lower);
            h
        };
        make_vm_cvar_state(handle, meta.modification_count, value)
    }

    fn update_cvar(&mut self, handle: i32) -> Option<VmCvarState> {
        let lower = self.cvar_handles.get(&handle)?.clone();
        let meta = self.cvar_meta.get_mut(&lower)?;
        let current = find_cvar_value(&self.cvars, &meta.canonical_name)
            .unwrap_or("")
            .to_owned();
        if current != meta.last_value {
            meta.modification_count = meta.modification_count.saturating_add(1);
            meta.last_value.clone_from(&current);
        }
        Some(make_vm_cvar_state(handle, meta.modification_count, current))
    }

    fn build_info_for_flag(&self, flag_mask: i32, kind: InfoStringKind) -> String {
        let mut tagged: Vec<&QvmCvarMeta> = self
            .cvar_meta
            .values()
            .filter(|meta| (meta.flags & flag_mask) != 0)
            .collect();
        tagged.sort_by(|a, b| a.canonical_name.cmp(&b.canonical_name));

        let pairs: Vec<(&str, &str)> = tagged
            .iter()
            .map(|meta| {
                let value = find_cvar_value(&self.cvars, &meta.canonical_name).unwrap_or("");
                (meta.canonical_name.as_str(), value)
            })
            .collect();
        format_info_string(&pairs, kind)
    }

    fn refresh_info_configstrings(&mut self, effects: &mut NativeGameSideEffects) {
        let serverinfo = self.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard);
        if let Ok(true) = self.configstrings.set(CS_SERVERINFO, &serverinfo) {
            effects
                .changed_configstrings
                .push((CS_SERVERINFO, serverinfo));
        }
        let systeminfo = self.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
        if let Ok(true) = self.configstrings.set(CS_SYSTEMINFO, &systeminfo) {
            effects
                .changed_configstrings
                .push((CS_SYSTEMINFO, systeminfo));
        }
    }
}

struct QvmSyscallHost<'a> {
    host: &'a mut QvmHostState,
    cmd: Option<&'a CmdSystem>,
    effects: &'a mut NativeGameSideEffects,
}

impl GameVmHost for QvmSyscallHost<'_> {
    fn print(&mut self, text: &str) {
        self.host.console_log.push(text.to_owned());
        self.effects.prints.push(text.to_owned());
    }

    fn error(&mut self, text: &str) {
        self.host.errors.push(text.to_owned());
        self.effects.prints.push(format!("G_ERROR: {text}"));
    }

    fn milliseconds(&self) -> i32 {
        self.host.level_time_ms
    }

    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState {
        self.host.register_cvar(name, default_value, flags)
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        self.host.update_cvar(handle)
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        self.host.set_cvar(name, value);
    }

    fn cvar_variable_integer_value(&self, name: &str) -> i32 {
        find_cvar_value(&self.host.cvars, name).map_or(0, parse_cvar_int)
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        find_cvar_value(&self.host.cvars, name)
            .unwrap_or("")
            .to_owned()
    }

    fn argc(&self) -> i32 {
        self.cmd.map_or(0, CmdSystem::argc)
    }

    fn argv(&self, index: i32) -> String {
        self.cmd
            .map_or_default(|c| String::from_utf8_lossy(c.argv(index)).into_owned())
    }

    fn send_console_command(&mut self, exec_when: i32, text: &str) {
        self.host
            .console_commands
            .push((exec_when, text.to_owned()));
    }

    fn fs_fopen_file(&mut self, path: &str, mode: i32) -> (i32, i32) {
        if mode != 0 {
            return (-1, 0);
        }
        let Some(paks) = self.host.paks.as_ref() else {
            return (-1, 0);
        };
        let Ok(Some(data)) = paks.read_file_with_loose(path) else {
            return (-1, 0);
        };
        let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
        let handle = self.host.next_file_handle;
        self.host.next_file_handle = handle.saturating_add(1);
        self.host.open_files.insert(handle, (data, 0));
        (len, handle)
    }

    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8> {
        let Some((data, pos)) = self.host.open_files.get_mut(&handle) else {
            return Vec::new();
        };
        let avail = data.len().saturating_sub(*pos);
        let take = len.min(avail);
        let out = data[*pos..*pos + take].to_vec();
        *pos += take;
        out
    }

    fn fs_fclose_file(&mut self, handle: i32) {
        self.host.open_files.remove(&handle);
    }

    fn fs_get_file_list(&self, path: &str, extension: &str) -> Vec<String> {
        self.host
            .paks
            .as_ref()
            .map_or_else(Vec::new, |paks| paks.file_list(path, extension))
    }

    fn fs_seek(&mut self, handle: i32, offset: i32, origin: i32) -> i32 {
        let Some((data, pos)) = self.host.open_files.get_mut(&handle) else {
            return -1;
        };
        let base = match origin {
            0 => i64::try_from(*pos).unwrap_or(0),
            1 => i64::try_from(data.len()).unwrap_or(0),
            2 => 0,
            _ => return -1,
        };
        let Ok(next) = usize::try_from(base.saturating_add(i64::from(offset))) else {
            return -1;
        };
        if next > data.len() {
            return -1;
        }
        *pos = next;
        0
    }

    fn drop_client(&mut self, client_num: i32, reason: &str) {
        self.host
            .dropped_clients
            .push((client_num, reason.to_owned()));
    }

    fn send_server_command(&mut self, client_num: i32, text: &str) {
        let owned = text.to_owned();
        self.host
            .reliable_commands
            .push_back((client_num, owned.clone()));
        self.effects.server_commands.push((client_num, owned));
    }

    fn set_configstring(&mut self, index: i32, value: &str) {
        if let Ok(idx) = usize::try_from(index)
            && let Ok(true) = self.host.configstrings.set(idx, value)
        {
            self.effects
                .changed_configstrings
                .push((idx, value.to_owned()));
        }
    }

    fn get_configstring(&self, index: i32) -> String {
        usize::try_from(index)
            .ok()
            .and_then(|idx| self.host.configstrings.get(idx))
            .unwrap_or("")
            .to_owned()
    }

    fn get_userinfo(&self, client_num: i32) -> String {
        usize::try_from(client_num)
            .ok()
            .and_then(|slot| self.host.userinfos.get(slot))
            .cloned()
            .unwrap_or_default()
    }

    fn set_userinfo(&mut self, client_num: i32, value: &str) {
        if let Ok(slot) = usize::try_from(client_num)
            && let Some(entry) = self.host.userinfos.get_mut(slot)
        {
            value.clone_into(entry);
        }
    }

    fn get_serverinfo(&self) -> String {
        self.host
            .build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard)
    }

    fn set_brush_model(&mut self, ent: &mut SharedEntity, name: &str) {
        if let Err(msg) = sv_set_brush_model(&mut self.host.world, &self.host.clip_map, ent, name) {
            self.host.errors.push(msg);
        }
    }

    fn trace(
        &self,
        start: [f32; 3],
        mins: [f32; 3],
        maxs: [f32; 3],
        end: [f32; 3],
        pass_entity_num: i32,
        content_mask: i32,
        _shape: TraceShape,
    ) -> (TraceResult, i32) {
        self.host.world.trace(
            &self.host.clip_map,
            start,
            mins,
            maxs,
            end,
            pass_entity_num,
            content_mask,
        )
    }

    fn point_contents(&self, point: [f32; 3], pass_entity_num: i32) -> i32 {
        self.host
            .world
            .point_contents(&self.host.clip_map, point, pass_entity_num)
    }

    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs(&self.host.clip_map, p1, p2)
    }

    fn in_pvs_ignore_portals(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs_ignore_portals(&self.host.clip_map, p1, p2)
    }

    fn adjust_area_portal_state(&mut self, ent: &SharedEntity, state: AreaPortalState) {
        sv_adjust_area_portal_state(&self.host.world, &mut self.host.clip_map, ent, state);
    }

    fn areas_connected(&self, area1: i32, area2: i32) -> bool {
        areas_connected(&self.host.clip_map, area1, area2)
    }

    fn link_entity(&mut self, ent: &mut SharedEntity) {
        sv_link_entity(&mut self.host.world, &self.host.clip_map, ent);
    }

    fn unlink_entity(&mut self, ent: &mut SharedEntity) {
        sv_unlink_entity(&mut self.host.world, ent);
    }

    fn entities_in_box(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<i32> {
        self.host
            .world
            .area_entities(mins, maxs, max_count)
            .into_iter()
            .filter_map(|idx| i32::try_from(idx).ok())
            .collect()
    }

    fn entity_contact(
        &self,
        mins: [f32; 3],
        maxs: [f32; 3],
        ent: &SharedEntity,
        shape: TraceShape,
    ) -> bool {
        sv_entity_contact(&self.host.clip_map, mins, maxs, ent, shape)
    }

    fn get_usercmd(&self, client_num: i32) -> Option<UserCmd> {
        let slot = usize::try_from(client_num).ok()?;
        self.host.last_usercmds.get(slot).copied()
    }

    fn get_entity_token(&mut self) -> Option<String> {
        self.host.entity_tokens.next_token()
    }
}

// ============================================================================
// QvmGameServer (Live vm/qagame.qvm ServerGameBackend)
// ============================================================================

/// Live Quake III Arena `vm/qagame.qvm` game backend implementing
/// [`ServerGameBackend`].
///
/// Owns the [`GameVmRuntime`], BSP [`ClipMap`], spatial [`WorldSectorTree`],
/// synced [`SharedEntity`] / [`PlayerState`] arrays, configstrings, cvars, and
/// reliable server command queue.
#[derive(Debug)]
pub struct QvmGameServer {
    runtime: GameVmRuntime,
    host: QvmHostState,
    shared_entities: Vec<Option<SharedEntity>>,
    player_states: Vec<Option<PlayerState>>,
    client_active: Vec<bool>,
    lifecycle: QvmLifecycleState,
}

impl QvmGameServer {
    /// Load a `vm/qagame.qvm` image without initializing a map yet.
    ///
    /// Call [`Self::init_map`] (or [`Self::init_map_from_paks`]) before
    /// stepping frames or connecting clients.
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError::Vm`] if `qvm_bytes` is not a valid QVM module.
    pub fn from_qvm_bytes(qvm_bytes: &[u8], config: QvmGameConfig) -> Result<Self, QvmGameError> {
        Self::new_inner(qvm_bytes, None, config)
    }

    /// Load a `vm/qagame.qvm` image and attach a [`PakSet`] for VFS syscalls
    /// (`G_FS_FOPEN_FILE`, `G_FS_GETFILELIST`).
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError::Vm`] if `qvm_bytes` is not a valid QVM module.
    pub fn from_qvm_bytes_with_paks(
        qvm_bytes: &[u8],
        paks: PakSet,
        config: QvmGameConfig,
    ) -> Result<Self, QvmGameError> {
        Self::new_inner(qvm_bytes, Some(paks), config)
    }

    /// Load `vm/qagame.qvm` from `paks` without initializing a map yet.
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError::MissingGameVm`] if `vm/qagame.qvm` is absent,
    /// [`QvmGameError::Asset`] on archive I/O failure, or [`QvmGameError::Vm`]
    /// if the QVM bytecode is invalid.
    pub fn from_pak_set(paks: &PakSet, config: QvmGameConfig) -> Result<Self, QvmGameError> {
        let qvm_bytes = load_qagame_qvm_bytes(paks)?;
        Self::new_inner(&qvm_bytes, Some(paks.clone()), config)
    }

    /// Load `vm/qagame.qvm` and `maps/<map_name>.bsp` from `paks`, invoke
    /// `GAME_INIT`, and run [`SV_WARMUP_FRAMES`] warmup ticks matching
    /// `SV_SpawnServer`.
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError`] if `map_name` is empty, `vm/qagame.qvm` or the
    /// BSP cannot be loaded, or `GAME_INIT` / warmup frames fail.
    pub fn spawn_from_pak_set(
        map_name: &str,
        paks: &PakSet,
        mut config: QvmGameConfig,
    ) -> Result<Self, QvmGameError> {
        let trimmed = map_name.trim();
        if trimmed.is_empty() {
            return Err(QvmGameError::InvalidMapName);
        }
        trimmed.clone_into(&mut config.map_name);
        let mut server = Self::from_pak_set(paks, config)?;
        let bsp_bytes = paks.load_bsp(trimmed)?;
        let _ = server.init_map(trimmed, &bsp_bytes, 0, DEFAULT_QVM_SEED, RestartMode::Full)?;
        for step in 1..=SV_WARMUP_FRAMES {
            let step_i32 = i32::try_from(step).unwrap_or(1);
            let t = step_i32.saturating_mul(SV_WARMUP_FRAME_MSEC);
            let _ = server.run_frame(t);
        }
        Ok(server)
    }

    fn new_inner(
        qvm_bytes: &[u8],
        paks: Option<PakSet>,
        config: QvmGameConfig,
    ) -> Result<Self, QvmGameError> {
        let config = config.normalized();
        let max_clients = config.max_clients;
        let runtime = GameVmRuntime::from_qvm_bytes(qvm_bytes)?;
        let host = QvmHostState::new(config, paks);
        Ok(Self {
            runtime,
            host,
            shared_entities: Vec::new(),
            player_states: vec![None; max_clients],
            client_active: vec![false; max_clients],
            lifecycle: QvmLifecycleState::Uninitialized,
        })
    }

    /// Load BSP `ClipMap` from `bsp_bytes`, initialize the world sector tree
    /// and configstrings, invoke `GAME_INIT(level_time, random_seed, restart)`,
    /// and sync entities out of VM memory.
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError::InvalidMapName`] if `map_name` is empty,
    /// [`QvmGameError::ClipMap`] if `bsp_bytes` is invalid, [`QvmGameError::Vm`]
    /// if the QVM traps, or [`QvmGameError::GameError`] if the module reports
    /// `G_ERROR`.
    pub fn init_map(
        &mut self,
        map_name: &str,
        bsp_bytes: &[u8],
        level_time: i32,
        random_seed: i32,
        restart: RestartMode,
    ) -> Result<NativeGameSideEffects, QvmGameError> {
        let trimmed = map_name.trim();
        if trimmed.is_empty() {
            return Err(QvmGameError::InvalidMapName);
        }

        let mut clip_map = ClipMap::load(bsp_bytes)?;
        clip_map.name = format!("maps/{trimmed}.bsp");
        flood_area_connections(&mut clip_map);

        let mut world = WorldSectorTree::new();
        if let Some(world_model) = clip_map.models.first() {
            world.clear_world(world_model.mins, world_model.maxs);
        } else {
            world.clear_world([-4096.0; 3], [4096.0; 3]);
        }

        let checksum = i32::from_ne_bytes(md4::block_checksum(bsp_bytes).to_ne_bytes());
        let world_message = parse_worldspawn_message(&clip_map.entity_string);

        trimmed.clone_into(&mut self.host.config.map_name);
        self.host.map_checksum = checksum;
        self.host.level_time_ms = level_time;
        self.host.entity_tokens = EntityTokenStream::new(&clip_map.entity_string);
        self.host.clip_map = clip_map;
        self.host.world = world;
        self.host.configstrings.clear();
        self.host.open_files.clear();

        self.host.set_cvar("mapname", trimmed);
        self.host.set_cvar("sv_mapChecksum", &checksum.to_string());
        self.host.set_cvar("sv_running", "1");

        let mut effects = NativeGameSideEffects::default();
        self.host.refresh_info_configstrings(&mut effects);
        if let Some(message) = world_message
            && let Ok(true) = self.host.configstrings.set(CS_MESSAGE, &message)
        {
            effects.changed_configstrings.push((CS_MESSAGE, message));
        }
        let _ = self.host.configstrings.set(CS_GAME_VERSION, "baseq3-1");
        let _ = self
            .host
            .configstrings
            .set(CS_LEVEL_START_TIME, &level_time.to_string());

        let err_before = self.host.errors.len();
        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            let _ = self
                .runtime
                .init(&mut bridge, level_time, random_seed, restart)?;
        }
        self.check_new_errors(err_before)?;

        self.host.refresh_info_configstrings(&mut effects);
        self.lifecycle = QvmLifecycleState::Running;
        self.sync_vm_state();
        Ok(effects)
    }

    /// Load `maps/<map_name>.bsp` from `paks` and delegate to [`Self::init_map`].
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError`] if the BSP cannot be read or `GAME_INIT` fails.
    pub fn init_map_from_paks(
        &mut self,
        map_name: &str,
        paks: &PakSet,
        level_time: i32,
        random_seed: i32,
        restart: RestartMode,
    ) -> Result<NativeGameSideEffects, QvmGameError> {
        let bsp_bytes = paks.load_bsp(map_name.trim())?;
        self.host.paks = Some(paks.clone());
        self.init_map(map_name, &bsp_bytes, level_time, random_seed, restart)
    }

    /// Invoke `GAME_CONSOLE_COMMAND` for a tokenized server console command.
    ///
    /// Returns `Ok((handled, side_effects))` where `handled` is `true` if the
    /// game QVM recognized the command.
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError::NotInitialized`] if the map is not running, or
    /// [`QvmGameError::Vm`] / [`QvmGameError::GameError`] on QVM failure.
    pub fn console_command(
        &mut self,
        command_line: &str,
    ) -> Result<(bool, NativeGameSideEffects), QvmGameError> {
        if self.lifecycle != QvmLifecycleState::Running {
            return Err(QvmGameError::NotInitialized);
        }
        let mut cmd_sys = CmdSystem::new();
        cmd_sys.tokenize_string(Some(command_line.as_bytes()));
        if cmd_sys.argc() == 0 {
            return Ok((false, NativeGameSideEffects::default()));
        }

        let err_before = self.host.errors.len();
        let mut effects = NativeGameSideEffects::default();
        let handled = {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: Some(&cmd_sys),
                effects: &mut effects,
            };
            self.runtime.console_command(&mut bridge)?
        };
        self.sync_vm_state();
        self.check_new_errors(err_before)?;
        Ok((handled, effects))
    }

    /// Invoke `GAME_SHUTDOWN(restart)` and transition the backend to
    /// [`QvmLifecycleState::ShutDown`].
    ///
    /// Calling `shutdown` when uninitialized or already shut down is a no-op.
    ///
    /// # Errors
    ///
    /// Returns [`QvmGameError::Vm`] or [`QvmGameError::GameError`] if
    /// `GAME_SHUTDOWN` traps or reports `G_ERROR`.
    pub fn shutdown(
        &mut self,
        restart: RestartMode,
    ) -> Result<NativeGameSideEffects, QvmGameError> {
        if self.lifecycle != QvmLifecycleState::Running {
            self.lifecycle = QvmLifecycleState::ShutDown;
            return Ok(NativeGameSideEffects::default());
        }

        let err_before = self.host.errors.len();
        let mut effects = NativeGameSideEffects::default();
        let vm_result = {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            self.runtime.shutdown(&mut bridge, restart)
        };

        self.lifecycle = QvmLifecycleState::ShutDown;
        self.host.set_cvar("sv_running", "0");
        self.host.open_files.clear();
        self.client_active.fill(false);
        self.player_states.fill(None);
        self.shared_entities.clear();

        let _ = vm_result?;
        self.check_new_errors(err_before)?;
        Ok(effects)
    }

    /// Current lifecycle state of the QVM game server.
    #[must_use]
    pub const fn lifecycle(&self) -> QvmLifecycleState {
        self.lifecycle
    }

    /// Current simulation clock in milliseconds (`level.time`).
    #[must_use]
    pub const fn level_time_ms(&self) -> i32 {
        self.host.level_time_ms
    }

    /// Borrow the server game configuration.
    #[must_use]
    pub const fn config(&self) -> &QvmGameConfig {
        &self.host.config
    }

    /// Borrow the loaded BSP [`ClipMap`].
    #[must_use]
    pub const fn clip_map(&self) -> &ClipMap {
        &self.host.clip_map
    }

    /// Borrow the spatial [`WorldSectorTree`].
    #[must_use]
    pub const fn world(&self) -> &WorldSectorTree {
        &self.host.world
    }

    /// Borrow the server configstring table.
    #[must_use]
    pub const fn configstrings(&self) -> &SvConfigStrings {
        &self.host.configstrings
    }

    /// Read a single configstring entry by index.
    #[must_use]
    pub fn configstring(&self, index: usize) -> Option<&str> {
        self.host.configstrings.get(index)
    }

    /// Look up a cvar value case-insensitively.
    #[must_use]
    pub fn cvar(&self, name: &str) -> Option<&str> {
        find_cvar_value(&self.host.cvars, name)
    }

    /// Set a server cvar value (updating `modification_count` for `G_CVAR_UPDATE`).
    pub fn set_cvar(&mut self, name: &str, value: &str) {
        self.host.set_cvar(name, value);
    }

    /// Borrow the complete cvar map.
    #[must_use]
    pub const fn cvars(&self) -> &HashMap<String, String> {
        &self.host.cvars
    }

    /// Borrow the underlying [`GameVmRuntime`].
    #[must_use]
    pub const fn runtime(&self) -> &GameVmRuntime {
        &self.runtime
    }

    /// Borrow a synced [`SharedEntity`] by entity number.
    #[must_use]
    pub fn shared_entity(&self, ent_num: usize) -> Option<&SharedEntity> {
        self.shared_entities.get(ent_num).and_then(Option::as_ref)
    }

    /// Borrow all synced shared entity slots (`0..num_entities`).
    #[must_use]
    pub fn shared_entities(&self) -> &[Option<SharedEntity>] {
        &self.shared_entities
    }

    /// Active entity count reported by `G_LOCATE_GAME_DATA`.
    #[must_use]
    pub fn num_entities(&self) -> usize {
        self.runtime.num_entities()
    }

    /// Number of currently world-linked shared entities.
    #[must_use]
    pub fn linked_entity_count(&self) -> usize {
        self.shared_entities
            .iter()
            .flatten()
            .filter(|ent| ent.r.linked)
            .count()
    }

    /// Borrow the pending reliable server command queue (`(client_num, text)`).
    #[must_use]
    pub const fn reliable_commands(&self) -> &VecDeque<(i32, String)> {
        &self.host.reliable_commands
    }

    /// Drain all queued reliable server commands.
    pub fn drain_reliable_commands(&mut self) -> Vec<(i32, String)> {
        self.host.reliable_commands.drain(..).collect()
    }

    /// Console lines emitted via `G_PRINT`.
    #[must_use]
    pub fn console_log(&self) -> &[String] {
        &self.host.console_log
    }

    /// Errors emitted via `G_ERROR`.
    #[must_use]
    pub fn errors(&self) -> &[String] {
        &self.host.errors
    }

    /// Clients dropped by the QVM via `G_DROP_CLIENT`.
    #[must_use]
    pub fn dropped_clients(&self) -> &[(i32, String)] {
        &self.host.dropped_clients
    }

    /// Deferred console commands queued via `G_SEND_CONSOLE_COMMAND`.
    #[must_use]
    pub fn console_commands(&self) -> &[(i32, String)] {
        &self.host.console_commands
    }

    /// Synchronize shared entity states (`EntityState` + `EntityShared`) and
    /// active `PlayerState`s out of QVM memory.
    fn sync_vm_state(&mut self) {
        let max_ents = usize::try_from(MAX_GENTITIES).unwrap_or(MAX_GENTITIES_USIZE);
        let limit = self.runtime.num_entities().min(max_ents);
        self.shared_entities.resize(limit, None);

        for (ent_num, slot) in self.shared_entities.iter_mut().enumerate() {
            *slot = self.runtime.shared_entity(ent_num);
        }

        for (slot_idx, active) in self.client_active.iter().enumerate() {
            if let Some(ps_slot) = self.player_states.get_mut(slot_idx) {
                *ps_slot = if *active {
                    self.runtime.player_state(slot_idx)
                } else {
                    None
                };
            }
        }
    }

    fn check_new_errors(&self, before: usize) -> Result<(), QvmGameError> {
        if let Some(err) = self.host.errors.get(before) {
            return Err(QvmGameError::GameError(err.clone()));
        }
        Ok(())
    }
}

impl ServerGameBackend for QvmGameServer {
    fn client_connect(
        &mut self,
        client_num: usize,
        userinfo: &str,
        timing: ConnectTiming,
        client_type: ClientType,
    ) -> Result<NativeGameSideEffects, String> {
        if self.lifecycle != QvmLifecycleState::Running {
            return Err("QVM game server is not initialized.".to_owned());
        }
        if client_num >= self.host.userinfos.len() {
            return Err("Server is full.".to_owned());
        }
        let Ok(slot_i32) = i32::try_from(client_num) else {
            return Err("Invalid client slot.".to_owned());
        };

        userinfo.clone_into(&mut self.host.userinfos[client_num]);
        self.host.last_usercmds[client_num] = UserCmd::default();

        let mut effects = NativeGameSideEffects::default();
        let outcome = {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            self.runtime
                .client_connect(&mut bridge, slot_i32, timing, client_type)
        };

        match outcome {
            Ok(None) => {
                self.client_active[client_num] = true;
                self.sync_vm_state();
                Ok(effects)
            }
            Ok(Some(denial)) => {
                self.host.userinfos[client_num].clear();
                self.client_active[client_num] = false;
                self.player_states[client_num] = None;
                Err(denial)
            }
            Err(err) => {
                self.host.userinfos[client_num].clear();
                self.client_active[client_num] = false;
                self.player_states[client_num] = None;
                Err(format!("QVM ClientConnect failed: {err}"))
            }
        }
    }

    fn client_begin(&mut self, client_num: usize) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self.lifecycle != QvmLifecycleState::Running || client_num >= self.client_active.len() {
            return effects;
        }
        let Ok(slot_i32) = i32::try_from(client_num) else {
            return effects;
        };

        self.client_active[client_num] = true;
        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            if let Err(err) = self.runtime.client_begin(&mut bridge, slot_i32) {
                self.host
                    .errors
                    .push(format!("QVM ClientBegin failed: {err}"));
            }
        }
        self.sync_vm_state();
        effects
    }

    fn client_userinfo_changed(
        &mut self,
        client_num: usize,
        userinfo: &str,
    ) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self.lifecycle != QvmLifecycleState::Running || client_num >= self.host.userinfos.len() {
            return effects;
        }
        let Ok(slot_i32) = i32::try_from(client_num) else {
            return effects;
        };

        userinfo.clone_into(&mut self.host.userinfos[client_num]);
        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            if let Err(err) = self.runtime.client_userinfo_changed(&mut bridge, slot_i32) {
                self.host
                    .errors
                    .push(format!("QVM ClientUserinfoChanged failed: {err}"));
            }
        }
        self.sync_vm_state();
        effects
    }

    fn client_think(&mut self, client_num: usize, cmd: UserCmd) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self.lifecycle != QvmLifecycleState::Running
            || client_num >= self.host.last_usercmds.len()
        {
            return effects;
        }
        let Ok(slot_i32) = i32::try_from(client_num) else {
            return effects;
        };

        self.host.last_usercmds[client_num] = cmd;
        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            if let Err(err) = self.runtime.client_think(&mut bridge, slot_i32) {
                self.host
                    .errors
                    .push(format!("QVM ClientThink failed: {err}"));
            }
        }
        self.sync_vm_state();
        effects
    }

    fn client_command(
        &mut self,
        client_num: usize,
        command_line: &str,
        cheats: CheatPolicy,
    ) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self.lifecycle != QvmLifecycleState::Running || client_num >= self.client_active.len() {
            return effects;
        }
        let Ok(slot_i32) = i32::try_from(client_num) else {
            return effects;
        };

        self.host.set_cvar("sv_cheats", cheats.as_cvar_str());
        let mut cmd_sys = CmdSystem::new();
        cmd_sys.tokenize_string(Some(command_line.as_bytes()));
        if cmd_sys.argc() == 0 {
            return effects;
        }

        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: Some(&cmd_sys),
                effects: &mut effects,
            };
            if let Err(err) = self.runtime.client_command(&mut bridge, slot_i32) {
                self.host
                    .errors
                    .push(format!("QVM ClientCommand failed: {err}"));
            }
        }
        self.sync_vm_state();
        effects
    }

    fn client_disconnect(&mut self, client_num: usize) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self.lifecycle != QvmLifecycleState::Running || client_num >= self.client_active.len() {
            return effects;
        }
        let Ok(slot_i32) = i32::try_from(client_num) else {
            return effects;
        };

        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            if let Err(err) = self.runtime.client_disconnect(&mut bridge, slot_i32) {
                self.host
                    .errors
                    .push(format!("QVM ClientDisconnect failed: {err}"));
            }
        }
        self.client_active[client_num] = false;
        self.player_states[client_num] = None;
        self.host.userinfos[client_num].clear();
        self.sync_vm_state();
        effects
    }

    fn run_frame(&mut self, level_time_ms: i32) -> NativeGameSideEffects {
        let mut effects = NativeGameSideEffects::default();
        if self.lifecycle != QvmLifecycleState::Running {
            return effects;
        }

        self.host.level_time_ms = level_time_ms;
        {
            let mut bridge = QvmSyscallHost {
                host: &mut self.host,
                cmd: None,
                effects: &mut effects,
            };
            if let Err(err) = self.runtime.run_frame(&mut bridge, level_time_ms) {
                self.host.errors.push(format!("QVM RunFrame failed: {err}"));
            }
        }
        self.sync_vm_state();
        effects
    }

    fn player_state(&self, client_num: usize) -> Option<&PlayerState> {
        self.player_states.get(client_num).and_then(Option::as_ref)
    }

    fn snapshot_entities(&self) -> Vec<NativeWorldEntity> {
        let mut out = Vec::new();
        for (ent_num, maybe_ent) in self.shared_entities.iter().enumerate() {
            let Some(shared) = maybe_ent else {
                continue;
            };
            if !shared.r.linked {
                continue;
            }
            let mut state: EntityState = shared.s;
            if let Ok(num_i32) = i32::try_from(ent_num) {
                state.number = num_i32;
            }
            out.push(NativeWorldEntity {
                number: ent_num,
                state,
                mins: shared.r.mins,
                maxs: shared.r.maxs,
                contents: shared.r.contents,
                sv_flags: shared.r.sv_flags,
            });
        }
        out
    }

    fn initial_configstrings(&self) -> Vec<(usize, String)> {
        self.host
            .configstrings
            .non_empty_entries()
            .into_iter()
            .map(|(idx, val)| (idx, val.to_owned()))
            .collect()
    }

    fn client_score(&self, client_num: usize) -> i32 {
        self.player_state(client_num)
            .and_then(|ps| ps.persistant.get(PERS_SCORE).copied())
            .unwrap_or(0)
    }
}

// ============================================================================
// Pure Helper Functions
// ============================================================================

fn find_cvar_value<'a>(cvars: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    if let Some(val) = cvars.get(name) {
        return Some(val.as_str());
    }
    cvars
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn set_cvar_map_entry(cvars: &mut HashMap<String, String>, canonical_name: &str, value: &str) {
    if let Some(slot) = cvars.get_mut(canonical_name) {
        slot.clear();
        slot.push_str(value);
        return;
    }
    if let Some(existing_key) = cvars
        .keys()
        .find(|k| k.eq_ignore_ascii_case(canonical_name))
        .cloned()
        && let Some(slot) = cvars.get_mut(&existing_key)
    {
        slot.clear();
        slot.push_str(value);
        return;
    }
    cvars.insert(canonical_name.to_owned(), value.to_owned());
}

fn make_vm_cvar_state(handle: i32, modification_count: i32, string: String) -> VmCvarState {
    let value = parse_cvar_float(&string);
    let integer = parse_cvar_int(&string);
    VmCvarState {
        handle,
        modification_count,
        value,
        integer,
        string,
    }
}

fn parse_cvar_int(input: &str) -> i32 {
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

fn parse_cvar_float(input: &str) -> f32 {
    let trimmed = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if let Ok(val) = trimmed.parse::<f32>() {
        return val;
    }
    let mut end = 0_usize;
    let mut seen_dot = false;
    for (idx, ch) in trimmed.char_indices() {
        if (idx == 0 && (ch == '-' || ch == '+')) || ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    trimmed
        .get(..end)
        .and_then(|prefix| prefix.parse::<f32>().ok())
        .unwrap_or(0.0)
}

fn parse_worldspawn_message(entity_string: &str) -> Option<String> {
    let mut parser = Parser::new();
    parser.begin_parse_session(b"entity_string");
    let mut cursor = Some(entity_string.as_bytes());

    while cursor.is_some() {
        let open = parser.parse(&mut cursor);
        if open.is_empty() {
            break;
        }
        if open != b"{" {
            continue;
        }
        let mut is_worldspawn = false;
        let mut message = None;

        while cursor.is_some() {
            let key_bytes = parser.parse(&mut cursor);
            if key_bytes.is_empty() || key_bytes == b"}" {
                break;
            }
            let val_bytes = parser.parse(&mut cursor);
            let key = String::from_utf8_lossy(&key_bytes);
            let val = String::from_utf8_lossy(&val_bytes);
            if key.eq_ignore_ascii_case("classname") && val.eq_ignore_ascii_case("worldspawn") {
                is_worldspawn = true;
            } else if key.eq_ignore_ascii_case("message") {
                message = Some(val.into_owned());
            }
        }

        if is_worldspawn {
            return message;
        }
    }
    None
}

// ============================================================================
// Unit & Real pak0.pk3 Integration Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ioq3_game::bg_public::STAT_HEALTH;
    use ioq3_qcommon::msg::UserCmd;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

    use super::{
        DEFAULT_QVM_SEED, QvmGameConfig, QvmGameError, QvmGameServer, QvmLifecycleState,
        SV_VM_GAME_CVAR, load_qagame_qvm_bytes, parse_cvar_float, parse_cvar_int,
    };
    use crate::dedicated::{DedicatedGameBackend, DedicatedLaunchArgs, VmGameMode};
    use crate::sv_game::{ClientType, ConnectTiming, RestartMode};
    use crate::sv_init::{CS_GAME_VERSION, CS_PLAYERS};
    use crate::sv_loopback::CheatPolicy;
    use crate::sv_native_game::ServerGameBackend;

    fn must_ok<T, E: std::fmt::Debug>(res: Result<T, E>, context: &str) -> T {
        match res {
            Ok(val) => val,
            Err(err) => panic!("{context}: {err:?}"),
        }
    }

    fn must_ps(
        server: &QvmGameServer,
        slot: usize,
        context: &str,
    ) -> ioq3_qcommon::player_state::PlayerState {
        match server.player_state(slot) {
            Some(ps) => *ps,
            None => panic!("{context}"),
        }
    }

    fn verify_q3dm1_init(server: &mut QvmGameServer, bsp_bytes: &[u8]) {
        assert_eq!(
            server.lifecycle(),
            QvmLifecycleState::Uninitialized,
            "server starts Uninitialized before init_map"
        );
        assert_eq!(
            server.cvar(SV_VM_GAME_CVAR),
            Some("1"),
            "sv_vm_game cvar seeded to 1"
        );

        let init_effects = must_ok(
            server.init_map("q3dm1", bsp_bytes, 100, DEFAULT_QVM_SEED, RestartMode::Full),
            "GAME_INIT on q3dm1",
        );
        assert_eq!(
            server.lifecycle(),
            QvmLifecycleState::Running,
            "lifecycle transitions to Running after init_map"
        );
        assert!(
            server.errors().is_empty(),
            "GAME_INIT must not emit G_ERROR: {:?}",
            server.errors()
        );
        assert!(
            server.configstring(CS_GAME_VERSION).is_some(),
            "CS_GAME_VERSION must be populated by qagame.qvm"
        );
        assert!(
            !init_effects.changed_configstrings.is_empty(),
            "init_map must emit configstring side effects"
        );
        assert!(
            server.num_entities() > 16,
            "q3dm1 must spawn map entities beyond client slots, got {}",
            server.num_entities()
        );
    }

    fn verify_client0_commands_and_shutdown(server: &mut QvmGameServer) {
        let updated_info = "\\name\\Visor\\model\\visor\\rate\\25000\\snaps\\20\\handicap\\100";
        let _ = server.client_userinfo_changed(0, updated_info);
        assert!(
            server
                .configstring(CS_PLAYERS)
                .is_some_and(|cs| cs.contains("Visor")),
            "client_userinfo_changed must update CS_PLAYERS + 0"
        );

        let cmd_fx = server.client_command(0, "say hello qvm", CheatPolicy::Disabled);
        assert!(
            !cmd_fx.server_commands.is_empty(),
            "client_command `say` should queue a chat server command"
        );

        let (handled, _) = must_ok(
            server.console_command("entitylist"),
            "console_command entitylist",
        );
        assert!(
            handled,
            "qagame.qvm must handle `entitylist` console command"
        );

        let _ = server.client_disconnect(0);
        assert!(
            server.player_state(0).is_none(),
            "client 0 PlayerState must be cleared after client_disconnect"
        );

        let shutdown_fx = must_ok(server.shutdown(RestartMode::Full), "GAME_SHUTDOWN");
        assert_eq!(
            server.lifecycle(),
            QvmLifecycleState::ShutDown,
            "lifecycle transitions to ShutDown after shutdown"
        );
        assert!(
            shutdown_fx
                .prints
                .iter()
                .any(|line| line.contains("ShutdownGame")),
            "GAME_SHUTDOWN must emit ShutdownGame print, got {:?}",
            shutdown_fx.prints
        );
    }

    #[test]
    fn rejects_invalid_qvm_bytes_cleanly() {
        let err = QvmGameServer::from_qvm_bytes(b"not-a-qvm", QvmGameConfig::default());
        assert!(
            matches!(err, Err(QvmGameError::Vm(_))),
            "corrupt bytes must return QvmGameError::Vm"
        );
    }

    #[test]
    fn parses_cvar_numbers_and_normalizes_config() {
        assert_eq!(parse_cvar_int("  -42abc"), -42, "signed prefix int");
        assert_eq!(parse_cvar_int("+125"), 125, "plus-prefixed int");
        assert!(
            (parse_cvar_float("3.5xyz") - 3.5).abs() < 1.0e-5,
            "float prefix parsing"
        );
        let cfg = QvmGameConfig {
            max_clients: 0,
            sv_fps: 0,
            hostname: String::new(),
            server_id: 0,
            ..QvmGameConfig::default()
        }
        .normalized();
        assert_eq!(cfg.max_clients, 1, "max_clients clamped to >= 1");
        assert_eq!(cfg.sv_fps, 1, "sv_fps clamped to >= 1");
        assert!(!cfg.hostname.is_empty(), "empty hostname gets default");
        assert_ne!(cfg.server_id, 0, "server_id 0 gets default");
    }

    #[test]
    fn dedicated_launch_args_sv_vm_game_parsing_and_default() {
        let default_args = must_ok(
            DedicatedLaunchArgs::parse_command_line("+map q3dm1"),
            "default launch args",
        );
        assert_eq!(
            default_args.vm_game,
            VmGameMode::Native,
            "sv_vm_game defaults to 0 (Native)"
        );

        let flag_args = must_ok(
            DedicatedLaunchArgs::parse_command_line("--vm-game +map q3dm1"),
            "--vm-game flag",
        );
        assert_eq!(
            flag_args.vm_game,
            VmGameMode::Qvm,
            "--vm-game enables QVM mode"
        );

        let cvar_args = must_ok(
            DedicatedLaunchArgs::parse_command_line("+set sv_vm_game 1 +map q3dm1"),
            "+set sv_vm_game 1",
        );
        assert_eq!(
            cvar_args.vm_game,
            VmGameMode::Qvm,
            "+set sv_vm_game 1 enables QVM mode"
        );

        let off_args = must_ok(
            DedicatedLaunchArgs::parse_command_line("--vm-game +set sv_vm_game 0 +map q3dm1"),
            "override back to 0",
        );
        assert_eq!(
            off_args.vm_game,
            VmGameMode::Native,
            "+set sv_vm_game 0 switches back to Native"
        );
    }

    #[test]
    fn real_pak0_q3dm1_qvm_game_server_full_lifecycle() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.join("pak0.pk3").exists() {
            return;
        }

        let paks = must_ok(PakSet::open(basedir), "open baseq3 PakSet");
        let qvm_bytes = must_ok(load_qagame_qvm_bytes(&paks), "load vm/qagame.qvm");
        let bsp_bytes = must_ok(paks.load_bsp("q3dm1"), "load maps/q3dm1.bsp");

        let cfg = QvmGameConfig {
            map_name: "q3dm1".to_owned(),
            max_clients: 16,
            gametype: 0,
            bot_enable: false,
            ..QvmGameConfig::default()
        };
        let mut server = must_ok(
            QvmGameServer::from_qvm_bytes_with_paks(&qvm_bytes, paks, cfg),
            "construct QvmGameServer from real vm/qagame.qvm",
        );
        verify_q3dm1_init(&mut server, &bsp_bytes);

        let userinfo = "\\name\\Sarge\\model\\sarge\\rate\\25000\\snaps\\20\\handicap\\100";
        let connect_fx = must_ok(
            server.client_connect(0, userinfo, ConnectTiming::FirstTime, ClientType::Human),
            "client_connect slot 0",
        );
        assert!(
            server
                .configstring(CS_PLAYERS)
                .is_some_and(|cs| cs.contains("Sarge")),
            "ClientConnect must populate CS_PLAYERS + 0, got {:?} (fx={:?})",
            server.configstring(CS_PLAYERS),
            connect_fx.changed_configstrings
        );

        let begin_fx = server.client_begin(0);
        assert!(
            !begin_fx.server_commands.is_empty(),
            "ClientBegin should emit entered-the-game server command"
        );

        let spawn_ps = must_ps(&server, 0, "client 0 PlayerState must exist after begin");
        let spawn_origin = spawn_ps.origin;
        assert!(
            spawn_origin[0].abs() + spawn_origin[1].abs() + spawn_origin[2].abs() > 1.0,
            "client 0 must spawn at a non-zero q3dm1 spawn point, got {spawn_origin:?}"
        );
        assert!(
            spawn_ps.stats[STAT_HEALTH] > 0,
            "client 0 must spawn with STAT_HEALTH > 0, got {}",
            spawn_ps.stats[STAT_HEALTH]
        );

        for frame in 1..=20_i32 {
            let level_time = 100 + frame * 50;
            let cmd = UserCmd {
                server_time: level_time,
                forward_move: 127,
                weapon: u8::try_from(spawn_ps.weapon).unwrap_or(2),
                ..UserCmd::default()
            };
            let _ = server.client_think(0, cmd);
            let _ = server.run_frame(level_time);
        }

        assert!(
            server.errors().is_empty(),
            "20 frames + client_think must not emit G_ERROR: {:?}",
            server.errors()
        );
        let after_ps = must_ps(&server, 0, "client 0 PlayerState valid after 20 frames");
        assert!(
            after_ps.stats[STAT_HEALTH] > 0,
            "client 0 must remain alive with STAT_HEALTH > 0, got {}",
            after_ps.stats[STAT_HEALTH]
        );
        let moved_xy =
            (after_ps.origin[0] - spawn_origin[0]).hypot(after_ps.origin[1] - spawn_origin[1]);
        assert!(
            moved_xy > 1.0,
            "client 0 must move in response to forward UserCmds (spawn={spawn_origin:?}, after={:?})",
            after_ps.origin
        );

        let world_ents = server.snapshot_entities();
        assert!(
            world_ents.len() > 5,
            "world entities must be populated for snapshot building, got {}",
            world_ents.len()
        );
        assert!(
            world_ents.iter().any(|ent| ent.number == 0),
            "client 0 entity must appear in snapshot_entities()"
        );

        verify_client0_commands_and_shutdown(&mut server);
    }

    #[test]
    fn real_pak0_dedicated_backend_selector_switches_between_native_and_qvm() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        if !basedir.join("pak0.pk3").exists() {
            return;
        }
        let paks = must_ok(PakSet::open(basedir), "open baseq3 PakSet");

        let native_args = must_ok(
            DedicatedLaunchArgs::parse_command_line("+map q3dm1"),
            "default native args",
        );
        let native_backend = must_ok(
            DedicatedGameBackend::spawn_from_args_with_paks(&native_args, &paks),
            "spawn default Native backend",
        );
        assert!(
            !native_backend.is_qvm(),
            "sv_vm_game 0 default must select Native backend"
        );

        let qvm_args = must_ok(
            DedicatedLaunchArgs::parse_command_line("+set sv_vm_game 1 +map q3dm1"),
            "sv_vm_game 1 args",
        );
        let mut qvm_backend = must_ok(
            DedicatedGameBackend::spawn_from_args_with_paks(&qvm_args, &paks),
            "spawn QVM backend",
        );
        assert!(qvm_backend.is_qvm(), "sv_vm_game 1 must select QVM backend");
        assert!(
            !qvm_backend.snapshot_entities().is_empty(),
            "spawned QVM backend must populate snapshot entities after warmup"
        );
        let _ = must_ok(qvm_backend.shutdown(), "shutdown QVM backend");
    }
}
