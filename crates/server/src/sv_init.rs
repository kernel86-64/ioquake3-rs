//! Server initialization, configstring table, entity baselines, and
//! `SV_SpawnServer` lifecycle ported from `code/server/sv_init.c`.

use std::collections::HashMap;
use std::fmt;

use ioq3_qcommon::cm_load::{ClipMap, CmError};
use ioq3_qcommon::cm_test::{areas_connected, flood_area_connections};
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::cvar::{CVAR_ARCHIVE, CVAR_LATCH, CVAR_ROM, CVAR_SERVERINFO, CVAR_SYSTEMINFO};
use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::md4;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::q_shared::{info_set_value_for_key, info_set_value_for_key_big};
use ioq3_qcommon::vm::VmError;

use crate::sv_game::{
    AreaPortalState, EntityTokenStream, GameVmHost, GameVmRuntime, RestartMode, SharedEntity,
    TraceShape, VmCvarState, sv_adjust_area_portal_state, sv_entity_contact, sv_in_pvs,
    sv_in_pvs_ignore_portals, sv_link_entity, sv_set_brush_model, sv_unlink_entity,
};
use crate::sv_world::ServerWorld;

/// Maximum number of server configstring slots (`MAX_CONFIGSTRINGS`).
pub const MAX_CONFIGSTRINGS: usize = 1024;
/// Maximum byte length of a single server command line (`MAX_STRING_CHARS`).
pub const MAX_STRING_CHARS: usize = 1024;
/// Threshold at which a configstring is split into `bcs0`/`bcs1`/`bcs2` commands
/// (`MAX_STRING_CHARS - 24` in `SV_SendConfigstring`).
pub const BIG_CONFIGSTRING_CHUNK_SIZE: usize = MAX_STRING_CHARS - 24;

/// Configstring index for server info (`CS_SERVERINFO`).
pub const CS_SERVERINFO: usize = 0;
/// Configstring index for system info (`CS_SYSTEMINFO`).
pub const CS_SYSTEMINFO: usize = 1;
/// Configstring index for background music (`CS_MUSIC`).
pub const CS_MUSIC: usize = 2;
/// Configstring index for map message (`CS_MESSAGE`).
pub const CS_MESSAGE: usize = 3;
/// Configstring index for server MOTD (`CS_MOTD`).
pub const CS_MOTD: usize = 4;
/// Configstring index for match warmup end time (`CS_WARMUP`).
pub const CS_WARMUP: usize = 5;
/// Configstring index for score 1 (`CS_SCORES1`).
pub const CS_SCORES1: usize = 6;
/// Configstring index for score 2 (`CS_SCORES2`).
pub const CS_SCORES2: usize = 7;
/// Configstring index for game version (`CS_GAME_VERSION`).
pub const CS_GAME_VERSION: usize = 20;
/// Configstring index for level start time (`CS_LEVEL_START_TIME`).
pub const CS_LEVEL_START_TIME: usize = 21;
/// Configstring index for intermission state (`CS_INTERMISSION`).
pub const CS_INTERMISSION: usize = 22;
/// Configstring index for shader remap state (`CS_SHADERSTATE`).
pub const CS_SHADERSTATE: usize = 24;
/// Configstring index for registered item bitmask (`CS_ITEMS`).
pub const CS_ITEMS: usize = 27;
/// First configstring index for precached models (`CS_MODELS`).
pub const CS_MODELS: usize = 32;
/// First configstring index for precached sounds (`CS_SOUNDS`).
pub const CS_SOUNDS: usize = 288;
/// First configstring index for player info strings (`CS_PLAYERS`).
pub const CS_PLAYERS: usize = 544;
/// First configstring index for team chat locations (`CS_LOCATIONS`).
pub const CS_LOCATIONS: usize = 608;
/// First configstring index for particle shaders (`CS_PARTICLES`).
pub const CS_PARTICLES: usize = 672;

/// Default server frame rate in Hz (`sv_fps`).
pub const SV_FRAMERATE_DEFAULT: i32 = 20;
/// Number of warmup frames ticked in `SV_SpawnServer` before building baselines.
pub const SV_WARMUP_FRAMES: usize = 3;
/// Milliseconds advanced per warmup frame in `SV_SpawnServer`.
pub const SV_WARMUP_FRAME_MSEC: i32 = 100;

const MAX_GENTITIES_USIZE: usize = 1024;
const GAME_QVM_PATH: &str = "vm/qagame.qvm";

/// Alias for [`ServerWorld`] representing the 2D BSP world sector tree.
pub type WorldSectorTree = ServerWorld;

/// Server lifecycle phase (`serverState_t` in `code/server/server.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ServerLifecycleState {
    /// No map is loaded (`SS_DEAD`).
    #[default]
    Dead,
    /// Map and entities are being spawned (`SS_LOADING`).
    Loading,
    /// Server is actively simulating a match (`SS_GAME`).
    Game,
}

/// Info-string size class corresponding to `Info_SetValueForKey` vs
/// `Info_SetValueForKey_Big`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum InfoStringKind {
    /// Standard 1024-byte info string (`CS_SERVERINFO`).
    #[default]
    Standard,
    /// Extended 8192-byte info string (`CS_SYSTEMINFO`).
    Big,
}

/// Errors produced during server initialization, configstring mutation, or frame stepping.
#[derive(Debug)]
pub enum ServerInitError {
    /// Map name was empty or invalid.
    InvalidMapName,
    /// Configstring index was outside `0..MAX_CONFIGSTRINGS`.
    InvalidConfigStringIndex {
        /// The out-of-range index that was requested.
        index: usize,
    },
    /// Failed reading a map or QVM asset from the `.pk3` archive set.
    Asset(AssetError),
    /// Failed parsing the BSP collision map (`ClipMap::load`).
    ClipMap(CmError),
    /// `vm/qagame.qvm` was not found in the archive set.
    MissingGameVm,
    /// Failed loading or executing `qagame` QVM bytecode.
    Vm(VmError),
    /// The game module raised `G_ERROR` during execution.
    GameError(String),
    /// Attempted to step a frame while the server was not in [`ServerLifecycleState::Game`].
    NotRunning {
        /// Current lifecycle state at the time of the call.
        state: ServerLifecycleState,
    },
    /// Attempted to advance a frame by a negative duration.
    InvalidFrameTime {
        /// The invalid frame delta in milliseconds.
        msec: i32,
    },
}

impl fmt::Display for ServerInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMapName => f.write_str("SV_SpawnServer: empty map name"),
            Self::InvalidConfigStringIndex { index } => {
                write!(f, "SV_SetConfigstring: bad index {index}")
            }
            Self::Asset(err) => write!(f, "server asset error: {err}"),
            Self::ClipMap(err) => write!(f, "collision map load failed: {err}"),
            Self::MissingGameVm => write!(f, "missing game QVM image ({GAME_QVM_PATH})"),
            Self::Vm(err) => write!(f, "game VM error: {err}"),
            Self::GameError(msg) => write!(f, "game module error: {msg}"),
            Self::NotRunning { state } => {
                write!(f, "server cannot step frame while in state {state:?}")
            }
            Self::InvalidFrameTime { msec } => {
                write!(f, "invalid negative server frame time {msec} ms")
            }
        }
    }
}

impl std::error::Error for ServerInitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Asset(err) => Some(err),
            Self::ClipMap(err) => Some(err),
            Self::Vm(err) => Some(err),
            Self::InvalidMapName
            | Self::InvalidConfigStringIndex { .. }
            | Self::MissingGameVm
            | Self::GameError(_)
            | Self::NotRunning { .. }
            | Self::InvalidFrameTime { .. } => None,
        }
    }
}

impl From<AssetError> for ServerInitError {
    fn from(err: AssetError) -> Self {
        Self::Asset(err)
    }
}

impl From<CmError> for ServerInitError {
    fn from(err: CmError) -> Self {
        Self::ClipMap(err)
    }
}

impl From<VmError> for ServerInitError {
    fn from(err: VmError) -> Self {
        Self::Vm(err)
    }
}

/// Fixed-capacity server configstring table (`sv.configstrings[MAX_CONFIGSTRINGS]`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SvConfigStrings {
    entries: Vec<String>,
}

impl Default for SvConfigStrings {
    fn default() -> Self {
        Self::new()
    }
}

impl SvConfigStrings {
    /// Allocate an empty configstring table of [`MAX_CONFIGSTRINGS`] slots.
    pub fn new() -> Self {
        Self {
            entries: vec![String::new(); MAX_CONFIGSTRINGS],
        }
    }

    /// Borrow the configstring stored at `index`, or `None` if out of range.
    pub fn get(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }

    /// Update configstring `index` (`SV_SetConfigstring`).
    ///
    /// Returns `Ok(true)` if the stored value changed, or `Ok(false)` if it
    /// already matched `value`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerInitError::InvalidConfigStringIndex`] when
    /// `index >= MAX_CONFIGSTRINGS`.
    pub fn set(&mut self, index: usize, value: &str) -> Result<bool, ServerInitError> {
        let Some(slot) = self.entries.get_mut(index) else {
            return Err(ServerInitError::InvalidConfigStringIndex { index });
        };
        if slot == value {
            return Ok(false);
        }
        slot.clear();
        slot.push_str(value);
        Ok(true)
    }

    /// Format the server command(s) needed to transmit configstring `index`
    /// (`SV_SendConfigstring`), splitting values of at least
    /// [`BIG_CONFIGSTRING_CHUNK_SIZE`] bytes into `bcs0` / `bcs1` / `bcs2`
    /// commands.
    ///
    /// Returns an empty vector if `index >= MAX_CONFIGSTRINGS`.
    pub fn big_configstring(&self, index: usize) -> Vec<String> {
        let Some(value) = self.get(index) else {
            return Vec::new();
        };
        format_configstring_commands(index, value)
    }

    /// Return all `(index, value)` pairs whose stored string is non-empty,
    /// in ascending slot order.
    pub fn non_empty_entries(&self) -> Vec<(usize, &str)> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, val)| !val.is_empty())
            .map(|(idx, val)| (idx, val.as_str()))
            .collect()
    }

    /// Count how many configstring slots currently hold a non-empty value.
    pub fn populated_count(&self) -> usize {
        self.entries.iter().filter(|val| !val.is_empty()).count()
    }

    /// Reset all [`MAX_CONFIGSTRINGS`] slots to the empty string (`SV_ClearServer`).
    pub fn clear(&mut self) {
        for entry in &mut self.entries {
            entry.clear();
        }
    }

    /// Borrow all [`MAX_CONFIGSTRINGS`] slots as a slice.
    pub fn as_slice(&self) -> &[String] {
        &self.entries
    }
}

/// Format a configstring update into either a single `cs` command or a sequence
/// of `bcs0`/`bcs1`/`bcs2` commands matching `SV_SendConfigstring`.
pub fn format_configstring_commands(index: usize, value: &str) -> Vec<String> {
    if value.len() < BIG_CONFIGSTRING_CHUNK_SIZE {
        return vec![format!("cs {index} \"{value}\"\n")];
    }

    // `Q_strncpyz(buf, src, maxChunkSize)` copies at most `maxChunkSize - 1`
    // payload bytes before the terminating NUL byte.
    let max_payload = BIG_CONFIGSTRING_CHUNK_SIZE - 1;
    let mut commands = Vec::new();
    let mut sent = 0_usize;

    while sent < value.len() {
        let remaining = value.len() - sent;
        let target_end = sent + remaining.min(max_payload);
        let mut end = value.floor_char_boundary(target_end);
        if end <= sent {
            end = value.ceil_char_boundary(sent + 1);
        }

        let cmd = if sent == 0 {
            "bcs0"
        } else if end >= value.len() {
            "bcs2"
        } else {
            "bcs1"
        };
        let chunk = &value[sent..end];
        commands.push(format!("{cmd} {index} \"{chunk}\"\n"));
        sent = end;
    }

    commands
}

/// Build an ioq3 `\key\value` info string from `(key, value)` pairs.
pub fn format_info_string(entries: &[(&str, &str)], kind: InfoStringKind) -> String {
    let mut buf = Vec::new();
    match kind {
        InfoStringKind::Standard => {
            // `info_set_value_for_key` prepends each pair; iterating in reverse
            // preserves the caller's ordering in the output.
            for &(key, value) in entries.iter().rev() {
                let _ = info_set_value_for_key(&mut buf, key.as_bytes(), value.as_bytes());
            }
        }
        InfoStringKind::Big => {
            for &(key, value) in entries {
                let _ = info_set_value_for_key_big(&mut buf, key.as_bytes(), value.as_bytes());
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[derive(Clone, Debug)]
struct CvarMeta {
    canonical_name: String,
    flags: i32,
    handle: Option<i32>,
    modification_count: i32,
    last_value: String,
}

#[derive(Debug)]
struct ServerVmState {
    cvar_meta: HashMap<String, CvarMeta>,
    cvar_handles: HashMap<i32, String>,
    next_cvar_handle: i32,
    entity_tokens: EntityTokenStream,
    prints: Vec<String>,
    errors: Vec<String>,
    console_commands: Vec<(i32, String)>,
    server_commands: Vec<(i32, String)>,
    dropped_clients: Vec<(i32, String)>,
    userinfo: HashMap<i32, String>,
    usercmds: HashMap<i32, UserCmd>,
    open_files: HashMap<i32, (Vec<u8>, usize)>,
    next_file_handle: i32,
}

impl ServerVmState {
    fn new(entity_string: &str) -> Self {
        Self {
            cvar_meta: HashMap::new(),
            cvar_handles: HashMap::new(),
            next_cvar_handle: 1,
            entity_tokens: EntityTokenStream::new(entity_string),
            prints: Vec::new(),
            errors: Vec::new(),
            console_commands: Vec::new(),
            server_commands: Vec::new(),
            dropped_clients: Vec::new(),
            userinfo: HashMap::new(),
            usercmds: HashMap::new(),
            open_files: HashMap::new(),
            next_file_handle: 1,
        }
    }

    fn seed_cvar(
        &mut self,
        cvars: &mut HashMap<String, String>,
        name: &str,
        value: &str,
        flags: i32,
    ) {
        let lower = name.to_ascii_lowercase();
        let entry = self.cvar_meta.entry(lower).or_insert_with(|| CvarMeta {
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
        set_cvar_map_entry(cvars, &entry.canonical_name, value);
    }

    fn register_cvar(
        &mut self,
        cvars: &mut HashMap<String, String>,
        name: &str,
        default_value: &str,
        flags: i32,
    ) -> VmCvarState {
        let lower = name.to_ascii_lowercase();
        let existing_value = find_cvar_value(cvars, name).map(str::to_owned);
        let value = existing_value.unwrap_or_else(|| {
            cvars.insert(name.to_owned(), default_value.to_owned());
            default_value.to_owned()
        });

        let next_handle = &mut self.next_cvar_handle;
        let handles = &mut self.cvar_handles;
        let meta = self
            .cvar_meta
            .entry(lower.clone())
            .or_insert_with(|| CvarMeta {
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

    fn update_cvar(&mut self, cvars: &HashMap<String, String>, handle: i32) -> Option<VmCvarState> {
        let lower = self.cvar_handles.get(&handle)?.clone();
        let meta = self.cvar_meta.get_mut(&lower)?;
        let current = find_cvar_value(cvars, &meta.canonical_name)
            .unwrap_or("")
            .to_owned();
        if current != meta.last_value {
            meta.modification_count = meta.modification_count.saturating_add(1);
            meta.last_value.clone_from(&current);
        }
        Some(make_vm_cvar_state(handle, meta.modification_count, current))
    }

    fn set_cvar(&mut self, cvars: &mut HashMap<String, String>, name: &str, value: &str) {
        let lower = name.to_ascii_lowercase();
        let meta = self.cvar_meta.entry(lower).or_insert_with(|| CvarMeta {
            canonical_name: name.to_owned(),
            flags: 0,
            handle: None,
            modification_count: 0,
            last_value: String::new(),
        });
        if meta.last_value != value || meta.modification_count == 0 {
            meta.modification_count = meta.modification_count.saturating_add(1);
            meta.last_value.clear();
            meta.last_value.push_str(value);
        }
        set_cvar_map_entry(cvars, &meta.canonical_name, value);
    }

    fn build_info_for_flag(
        &self,
        cvars: &HashMap<String, String>,
        flag_mask: i32,
        kind: InfoStringKind,
    ) -> String {
        let mut tagged: Vec<&CvarMeta> = self
            .cvar_meta
            .values()
            .filter(|meta| (meta.flags & flag_mask) != 0)
            .collect();
        tagged.sort_by(|a, b| a.canonical_name.cmp(&b.canonical_name));

        let pairs: Vec<(&str, &str)> = tagged
            .iter()
            .map(|meta| {
                let value = find_cvar_value(cvars, &meta.canonical_name).unwrap_or("");
                (meta.canonical_name.as_str(), value)
            })
            .collect();
        format_info_string(&pairs, kind)
    }
}

/// Active spawned server state (`server_t` + `gvm` + world + configstrings).
#[derive(Debug)]
pub struct SpawnedServer {
    /// Current server lifecycle phase (`sv.state`).
    pub state: ServerLifecycleState,
    /// Map base name without `maps/` prefix or `.bsp` extension.
    pub map_name: String,
    /// MD4 block checksum of the loaded BSP (`sv_mapChecksum`).
    pub checksum: i32,
    /// Checksum feed used for pure-server pak verification (`sv.checksumFeed`).
    pub checksum_feed: i32,
    /// Unique server instance identifier (`sv.serverId` / `sv_serverid`).
    pub server_id: i32,
    /// Current simulation clock in milliseconds (`sv.time`).
    pub time_ms: i32,
    /// Loaded BSP collision model (`cm`).
    pub clip_map: ClipMap,
    /// Spatial 2D BSP world sector tree and per-entity server links.
    pub world: WorldSectorTree,
    /// Server configstring table (`sv.configstrings`).
    pub configstrings: SvConfigStrings,
    /// Initial entity state baselines indexed by entity number (`1024` entries).
    pub baselines: Vec<EntityState>,
    /// Loaded `qagame` QVM runtime (`gvm`), or `None` after shutdown.
    pub game_vm: Option<GameVmRuntime>,
    /// Server console variable values.
    pub cvars: HashMap<String, String>,
    vm_state: ServerVmState,
}

impl SpawnedServer {
    /// Spawn a new server level (`SV_SpawnServer`).
    ///
    /// Loads `maps/<map_name>.bsp`, computes its MD4 block checksum, constructs
    /// the [`WorldSectorTree`], populates `CS_SERVERINFO` / `CS_SYSTEMINFO`,
    /// loads `vm/qagame.qvm`, invokes `GAME_INIT(0, seed, RestartMode::Full)`
    /// followed by 3 warmup `GAME_RUN_FRAME` ticks (100 ms each), captures
    /// entity baselines via [`Self::create_baselines`], refreshes serverinfo
    /// and systeminfo configstrings, and transitions to
    /// [`ServerLifecycleState::Game`].
    ///
    /// # Errors
    ///
    /// Returns [`ServerInitError`] if `map_name` is empty, the BSP or
    /// `vm/qagame.qvm` cannot be loaded or parsed, or the game QVM traps or
    /// reports `G_ERROR`.
    pub fn spawn_server(
        map_name: &str,
        paks: &PakSet,
        server_id: i32,
    ) -> Result<Self, ServerInitError> {
        let trimmed_name = map_name.trim();
        if trimmed_name.is_empty() {
            return Err(ServerInitError::InvalidMapName);
        }

        let bsp_bytes = paks.load_bsp(trimmed_name)?;
        let checksum = i32::from_ne_bytes(md4::block_checksum(&bsp_bytes).to_ne_bytes());
        let checksum_feed = compute_checksum_feed(checksum, server_id);

        let mut clip_map = ClipMap::load(&bsp_bytes)?;
        clip_map.name = format!("maps/{trimmed_name}.bsp");
        flood_area_connections(&mut clip_map);

        let mut world = WorldSectorTree::new();
        if let Some(world_model) = clip_map.models.first() {
            world.clear_world(world_model.mins, world_model.maxs);
        } else {
            world.clear_world([-4096.0; 3], [4096.0; 3]);
        }

        let mut cvars = HashMap::new();
        let mut vm_state = ServerVmState::new(&clip_map.entity_string);
        seed_default_cvars(
            &mut vm_state,
            &mut cvars,
            trimmed_name,
            checksum,
            server_id,
            paks,
        );

        let mut configstrings = SvConfigStrings::new();
        let initial_serverinfo =
            vm_state.build_info_for_flag(&cvars, CVAR_SERVERINFO, InfoStringKind::Standard);
        let initial_systeminfo =
            vm_state.build_info_for_flag(&cvars, CVAR_SYSTEMINFO, InfoStringKind::Big);
        let _ = configstrings.set(CS_SERVERINFO, &initial_serverinfo)?;
        let _ = configstrings.set(CS_SYSTEMINFO, &initial_systeminfo)?;

        let qvm_bytes = paks
            .read_file(GAME_QVM_PATH)?
            .ok_or(ServerInitError::MissingGameVm)?;
        let game_vm = GameVmRuntime::from_qvm_bytes(&qvm_bytes)?;

        let mut server = Self {
            state: ServerLifecycleState::Loading,
            map_name: trimmed_name.to_owned(),
            checksum,
            checksum_feed,
            server_id,
            time_ms: 0,
            clip_map,
            world,
            configstrings,
            baselines: vec![EntityState::default(); MAX_GENTITIES_USIZE],
            game_vm: Some(game_vm),
            cvars,
            vm_state,
        };

        // Run GAME_INIT(0, seed, RestartMode::Full) and 3 warmup frames (+100 ms each)
        // matching SV_InitGameVM + SV_SpawnServer.
        server.run_game_init(checksum_feed, paks)?;
        for _ in 0..SV_WARMUP_FRAMES {
            server.run_single_vm_frame(Some(paks))?;
            server.time_ms = server.time_ms.saturating_add(SV_WARMUP_FRAME_MSEC);
        }

        server.create_baselines();

        // Refresh CS_SYSTEMINFO and CS_SERVERINFO after game init so CVAR_SERVERINFO
        // / CVAR_SYSTEMINFO cvars registered by qagame.qvm are included.
        let systeminfo = server.build_systeminfo();
        let serverinfo = server.build_serverinfo();
        let _ = server.set_configstring(CS_SYSTEMINFO, &systeminfo)?;
        let _ = server.set_configstring(CS_SERVERINFO, &serverinfo)?;

        server.state = ServerLifecycleState::Game;
        Ok(server)
    }

    /// Snapshot the current [`EntityState`] of every linked game entity into
    /// `self.baselines` and `self.world.entities[i].baseline` (`SV_CreateBaseline`).
    ///
    /// Returns the number of linked entities captured.
    pub fn create_baselines(&mut self) -> usize {
        self.baselines.fill(EntityState::default());
        for sv_ent in &mut self.world.entities {
            sv_ent.baseline = EntityState::default();
        }

        let Some(vm) = self.game_vm.as_ref() else {
            return 0;
        };

        let max_ents = usize::try_from(MAX_GENTITIES).unwrap_or(MAX_GENTITIES_USIZE);
        let limit = vm.num_entities().min(self.baselines.len()).min(max_ents);
        let mut captured = 0_usize;

        for ent_num in 1..limit {
            let Some(mut svent) = vm.shared_entity(ent_num) else {
                continue;
            };
            if !svent.r.linked {
                continue;
            }
            if let Ok(num_i32) = i32::try_from(ent_num) {
                svent.s.number = num_i32;
            }
            self.baselines[ent_num] = svent.s;
            if let Some(sv_ent) = self.world.entities.get_mut(ent_num) {
                sv_ent.baseline = svent.s;
            }
            captured += 1;
        }

        captured
    }

    /// Set a server configstring (`SV_SetConfigstring`).
    ///
    /// Returns `Ok(true)` if the value changed, or `Ok(false)` if unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`ServerInitError::InvalidConfigStringIndex`] when
    /// `index >= MAX_CONFIGSTRINGS`.
    pub fn set_configstring(&mut self, index: usize, value: &str) -> Result<bool, ServerInitError> {
        self.configstrings.set(index, value)
    }

    /// Read a server configstring (`SV_GetConfigstring`).
    pub fn get_configstring(&self, index: usize) -> Option<&str> {
        self.configstrings.get(index)
    }

    /// Format the current `CVAR_SERVERINFO` cvars into an ioq3 info string
    /// (`Cvar_InfoString(CVAR_SERVERINFO)`).
    pub fn build_serverinfo(&self) -> String {
        self.vm_state
            .build_info_for_flag(&self.cvars, CVAR_SERVERINFO, InfoStringKind::Standard)
    }

    /// Format the current `CVAR_SYSTEMINFO` cvars into an extended ioq3 info
    /// string (`Cvar_InfoString_Big(CVAR_SYSTEMINFO)`).
    pub fn build_systeminfo(&self) -> String {
        self.vm_state
            .build_info_for_flag(&self.cvars, CVAR_SYSTEMINFO, InfoStringKind::Big)
    }

    /// Update a server cvar value and track its modification count for `G_CVAR_UPDATE`.
    pub fn set_cvar(&mut self, name: &str, value: &str) {
        self.vm_state.set_cvar(&mut self.cvars, name, value);
    }

    /// Advance the server clock by `msec` milliseconds and execute one
    /// `GAME_RUN_FRAME(time_ms)` tick on the loaded game VM.
    ///
    /// # Errors
    ///
    /// Returns [`ServerInitError::NotRunning`] if the server is not in
    /// [`ServerLifecycleState::Game`], [`ServerInitError::InvalidFrameTime`] if
    /// `msec < 0`, or a VM / game error if `GAME_RUN_FRAME` fails.
    pub fn step_frame(&mut self, msec: i32) -> Result<(), ServerInitError> {
        if self.state != ServerLifecycleState::Game {
            return Err(ServerInitError::NotRunning { state: self.state });
        }
        if msec < 0 {
            return Err(ServerInitError::InvalidFrameTime { msec });
        }
        self.time_ms = self.time_ms.saturating_add(msec);
        self.run_single_vm_frame(None)
    }

    /// Shut down the game VM (`GAME_SHUTDOWN`), clear server configstrings, and
    /// transition to [`ServerLifecycleState::Dead`] (`SV_Shutdown` / `SV_ShutdownGameProgs`).
    ///
    /// Calling `shutdown` on an already-dead server is a no-op.
    ///
    /// # Errors
    ///
    /// Returns a VM or game error if `GAME_SHUTDOWN` traps or reports `G_ERROR`
    /// (the server still transitions to [`ServerLifecycleState::Dead`]).
    pub fn shutdown(&mut self) -> Result<(), ServerInitError> {
        if self.state == ServerLifecycleState::Dead && self.game_vm.is_none() {
            return Ok(());
        }

        let err_before = self.vm_state.errors.len();
        let vm_result = if let Some(mut vm) = self.game_vm.take() {
            let mut host = ServerHost {
                time_ms: self.time_ms,
                clip_map: &mut self.clip_map,
                world: &mut self.world,
                configstrings: &mut self.configstrings,
                cvars: &mut self.cvars,
                vm_state: &mut self.vm_state,
                paks: None,
            };
            vm.shutdown(&mut host, RestartMode::Full)
        } else {
            Ok(0)
        };

        self.configstrings.clear();
        self.set_cvar("sv_running", "0");
        self.state = ServerLifecycleState::Dead;

        let _ = vm_result?;
        check_new_game_errors(&self.vm_state.errors, err_before)
    }

    /// Console lines printed by the game VM via `G_PRINT`.
    pub fn console_log(&self) -> &[String] {
        &self.vm_state.prints
    }

    /// Reliable server commands queued by the game VM via `G_SEND_SERVER_COMMAND`.
    pub fn server_commands(&self) -> &[(i32, String)] {
        &self.vm_state.server_commands
    }

    /// Count of entity baselines with a non-zero `EntityState::number`.
    pub fn populated_baseline_count(&self) -> usize {
        self.baselines.iter().filter(|ent| ent.number != 0).count()
    }

    fn run_game_init(&mut self, random_seed: i32, paks: &PakSet) -> Result<(), ServerInitError> {
        let Some(vm) = self.game_vm.as_mut() else {
            return Ok(());
        };
        let err_before = self.vm_state.errors.len();
        self.vm_state.entity_tokens.reset();
        let mut host = ServerHost {
            time_ms: self.time_ms,
            clip_map: &mut self.clip_map,
            world: &mut self.world,
            configstrings: &mut self.configstrings,
            cvars: &mut self.cvars,
            vm_state: &mut self.vm_state,
            paks: Some(paks),
        };
        let _ = vm.init(&mut host, self.time_ms, random_seed, RestartMode::Full)?;
        check_new_game_errors(&self.vm_state.errors, err_before)
    }

    fn run_single_vm_frame(&mut self, paks: Option<&PakSet>) -> Result<(), ServerInitError> {
        let Some(vm) = self.game_vm.as_mut() else {
            return Ok(());
        };
        let err_before = self.vm_state.errors.len();
        let mut host = ServerHost {
            time_ms: self.time_ms,
            clip_map: &mut self.clip_map,
            world: &mut self.world,
            configstrings: &mut self.configstrings,
            cvars: &mut self.cvars,
            vm_state: &mut self.vm_state,
            paks,
        };
        let _ = vm.run_frame(&mut host, self.time_ms)?;
        check_new_game_errors(&self.vm_state.errors, err_before)
    }
}

struct ServerHost<'a> {
    time_ms: i32,
    clip_map: &'a mut ClipMap,
    world: &'a mut WorldSectorTree,
    configstrings: &'a mut SvConfigStrings,
    cvars: &'a mut HashMap<String, String>,
    vm_state: &'a mut ServerVmState,
    paks: Option<&'a PakSet>,
}

impl GameVmHost for ServerHost<'_> {
    fn print(&mut self, text: &str) {
        self.vm_state.prints.push(text.to_owned());
    }

    fn error(&mut self, text: &str) {
        self.vm_state.errors.push(text.to_owned());
    }

    fn milliseconds(&self) -> i32 {
        self.time_ms
    }

    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState {
        self.vm_state
            .register_cvar(self.cvars, name, default_value, flags)
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        self.vm_state.update_cvar(self.cvars, handle)
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        self.vm_state.set_cvar(self.cvars, name, value);
    }

    fn cvar_variable_integer_value(&self, name: &str) -> i32 {
        find_cvar_value(self.cvars, name).map_or(0, parse_cvar_int)
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        find_cvar_value(self.cvars, name).unwrap_or("").to_owned()
    }

    fn argc(&self) -> i32 {
        0
    }

    fn argv(&self, _index: i32) -> String {
        String::new()
    }

    fn send_console_command(&mut self, exec_when: i32, text: &str) {
        self.vm_state
            .console_commands
            .push((exec_when, text.to_owned()));
    }

    fn fs_fopen_file(&mut self, path: &str, mode: i32) -> (i32, i32) {
        if mode != 0 {
            return (-1, 0);
        }
        let Some(paks) = self.paks else {
            return (-1, 0);
        };
        let Ok(Some(data)) = paks.read_file(path) else {
            return (-1, 0);
        };
        let len = i32::try_from(data.len()).unwrap_or(i32::MAX);
        let handle = self.vm_state.next_file_handle;
        self.vm_state.next_file_handle = handle.saturating_add(1);
        self.vm_state.open_files.insert(handle, (data, 0));
        (len, handle)
    }

    fn fs_read(&mut self, handle: i32, len: usize) -> Vec<u8> {
        let Some((data, pos)) = self.vm_state.open_files.get_mut(&handle) else {
            return Vec::new();
        };
        let avail = data.len().saturating_sub(*pos);
        let take = len.min(avail);
        let out = data[*pos..*pos + take].to_vec();
        *pos += take;
        out
    }

    fn fs_fclose_file(&mut self, handle: i32) {
        self.vm_state.open_files.remove(&handle);
    }

    fn fs_get_file_list(&self, path: &str, extension: &str) -> Vec<String> {
        self.paks
            .map_or_else(Vec::new, |paks| paks.file_list(path, extension))
    }

    fn fs_seek(&mut self, handle: i32, offset: i32, origin: i32) -> i32 {
        let Some((data, pos)) = self.vm_state.open_files.get_mut(&handle) else {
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
        self.vm_state
            .dropped_clients
            .push((client_num, reason.to_owned()));
    }

    fn send_server_command(&mut self, client_num: i32, text: &str) {
        self.vm_state
            .server_commands
            .push((client_num, text.to_owned()));
    }

    fn set_configstring(&mut self, index: i32, value: &str) {
        if let Ok(idx) = usize::try_from(index) {
            let _ = self.configstrings.set(idx, value);
        }
    }

    fn get_configstring(&self, index: i32) -> String {
        usize::try_from(index)
            .ok()
            .and_then(|idx| self.configstrings.get(idx))
            .unwrap_or("")
            .to_owned()
    }

    fn get_userinfo(&self, client_num: i32) -> String {
        self.vm_state
            .userinfo
            .get(&client_num)
            .cloned()
            .unwrap_or_default()
    }

    fn set_userinfo(&mut self, client_num: i32, value: &str) {
        self.vm_state.userinfo.insert(client_num, value.to_owned());
    }

    fn get_serverinfo(&self) -> String {
        self.vm_state
            .build_info_for_flag(self.cvars, CVAR_SERVERINFO, InfoStringKind::Standard)
    }

    fn set_brush_model(&mut self, ent: &mut SharedEntity, name: &str) {
        if let Err(msg) = sv_set_brush_model(self.world, self.clip_map, ent, name) {
            self.vm_state.errors.push(msg);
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
        self.world.trace(
            self.clip_map,
            start,
            mins,
            maxs,
            end,
            pass_entity_num,
            content_mask,
        )
    }

    fn point_contents(&self, point: [f32; 3], pass_entity_num: i32) -> i32 {
        self.world
            .point_contents(self.clip_map, point, pass_entity_num)
    }

    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs(self.clip_map, p1, p2)
    }

    fn in_pvs_ignore_portals(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs_ignore_portals(self.clip_map, p1, p2)
    }

    fn adjust_area_portal_state(&mut self, ent: &SharedEntity, state: AreaPortalState) {
        sv_adjust_area_portal_state(self.world, self.clip_map, ent, state);
    }

    fn areas_connected(&self, area1: i32, area2: i32) -> bool {
        areas_connected(self.clip_map, area1, area2)
    }

    fn link_entity(&mut self, ent: &mut SharedEntity) {
        sv_link_entity(self.world, self.clip_map, ent);
    }

    fn unlink_entity(&mut self, ent: &mut SharedEntity) {
        sv_unlink_entity(self.world, ent);
    }

    fn entities_in_box(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<i32> {
        self.world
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
        sv_entity_contact(self.clip_map, mins, maxs, ent, shape)
    }

    fn get_usercmd(&self, client_num: i32) -> Option<UserCmd> {
        self.vm_state.usercmds.get(&client_num).copied()
    }

    fn get_entity_token(&mut self) -> Option<String> {
        self.vm_state.entity_tokens.next_token()
    }
}

fn seed_default_cvars(
    vm_state: &mut ServerVmState,
    cvars: &mut HashMap<String, String>,
    map_name: &str,
    checksum: i32,
    server_id: i32,
    paks: &PakSet,
) {
    // Standard serverinfo cvars from `SV_Init` and `SV_SpawnServer`.
    vm_state.seed_cvar(cvars, "dmflags", "0", CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "fraglimit", "20", CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "timelimit", "0", CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "g_gametype", "0", CVAR_SERVERINFO | CVAR_LATCH);
    vm_state.seed_cvar(cvars, "sv_keywords", "", CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "mapname", map_name, CVAR_SERVERINFO | CVAR_ROM);
    vm_state.seed_cvar(cvars, "sv_privateClients", "0", CVAR_SERVERINFO);
    vm_state.seed_cvar(
        cvars,
        "sv_hostname",
        "noname",
        CVAR_SERVERINFO | CVAR_ARCHIVE,
    );
    vm_state.seed_cvar(cvars, "sv_maxclients", "8", CVAR_SERVERINFO | CVAR_LATCH);
    vm_state.seed_cvar(cvars, "sv_minRate", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "sv_maxRate", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "sv_dlRate", "100", CVAR_ARCHIVE | CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "sv_minPing", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "sv_maxPing", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    vm_state.seed_cvar(
        cvars,
        "sv_floodProtect",
        "1",
        CVAR_ARCHIVE | CVAR_SERVERINFO,
    );
    vm_state.seed_cvar(cvars, "sv_allowDownload", "0", CVAR_SERVERINFO);
    vm_state.seed_cvar(cvars, "sv_dlURL", "", CVAR_SERVERINFO | CVAR_ARCHIVE);

    // Standard systeminfo cvars from `SV_Init` and `SV_SpawnServer`.
    let server_id_str = server_id.to_string();
    let pak_names = paks
        .archive_names()
        .into_iter()
        .map(|name| {
            name.strip_suffix(".pk3")
                .or_else(|| name.strip_suffix(".PK3"))
                .unwrap_or(&name)
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ");
    vm_state.seed_cvar(cvars, "sv_cheats", "1", CVAR_SYSTEMINFO | CVAR_ROM);
    vm_state.seed_cvar(
        cvars,
        "sv_serverid",
        &server_id_str,
        CVAR_SYSTEMINFO | CVAR_ROM,
    );
    vm_state.seed_cvar(cvars, "sv_pure", "1", CVAR_SYSTEMINFO);
    vm_state.seed_cvar(cvars, "sv_paks", "", CVAR_SYSTEMINFO | CVAR_ROM);
    vm_state.seed_cvar(cvars, "sv_pakNames", &pak_names, CVAR_SYSTEMINFO | CVAR_ROM);
    vm_state.seed_cvar(cvars, "sv_referencedPaks", "", CVAR_SYSTEMINFO | CVAR_ROM);
    vm_state.seed_cvar(
        cvars,
        "sv_referencedPakNames",
        "",
        CVAR_SYSTEMINFO | CVAR_ROM,
    );

    // Server runtime cvars.
    let fps_str = SV_FRAMERATE_DEFAULT.to_string();
    let checksum_str = checksum.to_string();
    vm_state.seed_cvar(cvars, "sv_fps", &fps_str, 0);
    vm_state.seed_cvar(cvars, "sv_mapChecksum", &checksum_str, CVAR_ROM);
    vm_state.seed_cvar(cvars, "nextmap", "map_restart 0", 0);
    vm_state.seed_cvar(cvars, "cl_paused", "0", 0);
    vm_state.seed_cvar(cvars, "sv_running", "1", 0);
    // Keep bots and disk log file disabled by default during headless spawn.
    vm_state.seed_cvar(cvars, "bot_enable", "0", CVAR_LATCH);
    vm_state.seed_cvar(cvars, "g_log", "", 0);
}

fn compute_checksum_feed(map_checksum: i32, server_id: i32) -> i32 {
    let mut seed = [0_u8; 8];
    seed[..4].copy_from_slice(&map_checksum.to_le_bytes());
    seed[4..].copy_from_slice(&server_id.to_le_bytes());
    i32::from_ne_bytes(md4::block_checksum(&seed).to_ne_bytes())
}

fn check_new_game_errors(errors: &[String], before: usize) -> Result<(), ServerInitError> {
    if let Some(first_new) = errors.get(before) {
        Err(ServerInitError::GameError(first_new.clone()))
    } else {
        Ok(())
    }
}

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
