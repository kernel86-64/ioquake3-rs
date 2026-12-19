//! Integrated in-process local/dedicated Quake III Arena server loop
//! (`code/server/sv_main.c` + `sv_client.c` + `sv_init.c` + `sv_snapshot.c`).
//!
//! Wires together [`crate::sv_init`], [`crate::sv_client`], [`crate::sv_main`],
//! [`crate::sv_ccmds`], [`crate::sv_snapshot`], [`crate::sv_world`], and
//! [`crate::sv_game`] behind a deterministic, allocation-friendly packet and
//! frame-step interface that works both with real `vm/qagame.qvm` + `.pk3`
//! assets and in headless synthetic-BSP mode without a QVM.

use std::collections::{HashMap, VecDeque};
use std::fmt;

use ioq3_qcommon::cm_load::{ClipMap, CmError};
use ioq3_qcommon::cm_test::{areas_connected, flood_area_connections};
use ioq3_qcommon::cm_trace::TraceResult;
use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::common::info_print;
use ioq3_qcommon::cvar::{CVAR_ARCHIVE, CVAR_LATCH, CVAR_ROM, CVAR_SERVERINFO, CVAR_SYSTEMINFO};
use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::md4;
use ioq3_qcommon::msg::{Msg, UserCmd};
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChanError, NetSrc};
use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_shared::Parser;
use ioq3_qcommon::vm::VmError;

use crate::sv_ccmds::{
    BanKind, ClientSlotState, ClientSlotSummary, GT_FFA, GT_SINGLE_PLAYER, MAX_CLIENTS,
    MapCommandPlan, SERVER_MAXBANS, ServerAdminAction, ServerCmdError, dispatch_server_command,
    format_console_say, format_console_tell, format_dump_user, format_status_table,
};
use crate::sv_client::{
    ChallengeConfig, ChallengeError, ChallengeTable, ClientParseError, ClientState, ConnectParams,
    LanForceRate, MAX_RELIABLE_COMMANDS, PACKET_BACKUP, PACKET_MASK, PROTOCOL_VERSION,
    ProtocolCompat, RateLimitSpec, SvClient, UserinfoConfig, parse_connect_request,
};
use crate::sv_game::{
    AreaPortalState, ClientType, ConnectTiming, EntityTokenStream, GameVmHost, GameVmRuntime,
    RestartMode, SharedEntity, TraceShape, VmCvarState, sv_adjust_area_portal_state,
    sv_entity_contact, sv_in_pvs, sv_in_pvs_ignore_portals, sv_link_entity, sv_set_brush_model,
    sv_unlink_entity,
};
use crate::sv_init::{
    CS_GAME_VERSION, CS_LEVEL_START_TIME, CS_MESSAGE, CS_PLAYERS, CS_SERVERINFO, CS_SYSTEMINFO,
    InfoStringKind, SV_WARMUP_FRAME_MSEC, SV_WARMUP_FRAMES, ServerInitError, ServerLifecycleState,
    SpawnedServer, SvConfigStrings, WorldSectorTree, format_configstring_commands,
    format_info_string,
};
use crate::sv_main::{
    AddressRateLimiter, DEFAULT_SV_FPS, DEFAULT_SV_TIMEOUT_SECS, DEFAULT_SV_ZOMBIETIME_SECS,
    OOB_ADDR_RATE_BURST, OOB_ADDR_RATE_PERIOD_MS, OobRequest, RateDecision, ServerFrameTimer,
    ServerInfo, StatusPlayer, SvNetchanQueue, TimeoutStatus, format_info_response,
    format_oob_packet, format_status_response, is_oob_packet, parse_oob_packet, sv_netchan_encode,
};
use crate::sv_snapshot::{
    ClientSnapshot, MAX_SNAPSHOT_ENTITIES, SNAPFLAG_NOT_ACTIVE, SNAPFLAG_RATE_DELAYED,
    SNAPFLAG_SERVERCOUNT, SnapshotEntityInput, build_client_snapshot, write_snapshot_to_msg,
};

/// Default non-zero server instance identifier (`sv_serverid`).
pub const DEFAULT_SERVER_ID: i32 = 1;
/// Default hostname used by [`LocalServerConfig::default`].
pub const DEFAULT_HOSTNAME: &str = "ioq3 Rust Server";
/// Maximum buffered `UserCmd` entries queued per client between ticks.
pub const MAX_PENDING_USERCMDS: usize = 64;

const MAX_GENTITIES_USIZE: usize = 1024;
const PACKET_BACKUP_I32: i32 = 32;
const RELIABLE_COMMAND_MASK: i32 = 63;
const HEADLESS_VIEWHEIGHT: i32 = 26;
const HEADLESS_PLAYER_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const HEADLESS_PLAYER_MAXS: [f32; 3] = [15.0, 15.0, 32.0];
const HEADLESS_CONTENTS_BODY: i32 = 0x0200_0000;
const HEADLESS_DEFAULT_SPEED: f32 = 320.0;
const DEFAULT_CHALLENGE_SEED: u64 = 0x517c_c1b7_2722_0a95;
const SERVER_FULL_PRINT: &str = "print\nServer is full.\n";

/// Whether server cheat commands (`sv_cheats`) are permitted.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CheatPolicy {
    /// Cheats disabled (`sv_cheats 0`).
    #[default]
    Disabled,
    /// Cheats enabled (`sv_cheats 1`).
    Enabled,
}

impl CheatPolicy {
    /// Convert to `"0"` or `"1"` for the `sv_cheats` cvar.
    #[must_use]
    pub const fn as_cvar_str(self) -> &'static str {
        match self {
            Self::Disabled => "0",
            Self::Enabled => "1",
        }
    }
}

/// Whether `sv_pure` pak-checksum enforcement is advertised in `CS_SYSTEMINFO`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PureMode {
    /// Unpure server (`sv_pure 0`).
    #[default]
    Disabled,
    /// Pure server (`sv_pure 1`).
    Enabled,
}

impl PureMode {
    /// Integer value (`0` or `1`) for `ServerInfo::pure` and `sv_pure`.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::Disabled => 0,
            Self::Enabled => 1,
        }
    }

    /// String representation (`"0"` or `"1"`) for the `sv_pure` cvar.
    #[must_use]
    pub const fn as_cvar_str(self) -> &'static str {
        match self {
            Self::Disabled => "0",
            Self::Enabled => "1",
        }
    }
}

/// Configuration for spawning a [`LocalServer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalServerConfig {
    /// Maximum simultaneous client slots (`1..=64`).
    pub max_clients: usize,
    /// Server simulation frame rate in Hz (`sv_fps`, default `20`).
    pub sv_fps: i32,
    /// Server display hostname (`sv_hostname`).
    pub hostname: String,
    /// Map name (populated automatically from the `map_name` spawn argument).
    pub map_name: String,
    /// Optional server join password (`g_password`).
    pub password: Option<String>,
    /// Whether `sv_cheats` is enabled.
    pub allow_cheats: CheatPolicy,
    /// Active Quake III gametype (`g_gametype`, default `0` = FFA).
    pub gametype: i32,
    /// Expected network protocol version (default `68`).
    pub protocol: i32,
    /// Netchan compatibility mode (modern checksum vs legacy XOR scrambling).
    pub protocol_compat: ProtocolCompat,
    /// Whether `sv_pure` is enabled.
    pub pure_mode: PureMode,
    /// Whether LAN clients override userinfo `rate` (`sv_lanForceRate`).
    pub lan_force_rate: LanForceRate,
    /// Inactivity timeout in seconds (`sv_timeout`, default `200`).
    pub timeout_secs: i32,
    /// Disconnected zombie slot retention window in seconds (`sv_zombietime`, default `2`).
    pub zombie_time_secs: i32,
    /// Per-address OOB leaky-bucket burst allowance (default `10`).
    pub oob_rate_burst: i32,
    /// Per-address OOB leaky-bucket refill period in milliseconds (default `1000`).
    pub oob_rate_period_ms: i32,
    /// Server instance identifier (`sv_serverid`; `0` defaults to [`DEFAULT_SERVER_ID`]).
    pub server_id: i32,
    /// Deterministic PRNG seed for [`ChallengeTable`].
    pub challenge_seed: u64,
}

impl Default for LocalServerConfig {
    fn default() -> Self {
        Self {
            max_clients: 8,
            sv_fps: DEFAULT_SV_FPS,
            hostname: DEFAULT_HOSTNAME.to_owned(),
            map_name: String::new(),
            password: None,
            allow_cheats: CheatPolicy::Disabled,
            gametype: GT_FFA,
            protocol: PROTOCOL_VERSION,
            protocol_compat: ProtocolCompat::Modern,
            pure_mode: PureMode::Disabled,
            lan_force_rate: LanForceRate::Enabled,
            timeout_secs: DEFAULT_SV_TIMEOUT_SECS,
            zombie_time_secs: DEFAULT_SV_ZOMBIETIME_SECS,
            oob_rate_burst: OOB_ADDR_RATE_BURST,
            oob_rate_period_ms: OOB_ADDR_RATE_PERIOD_MS,
            server_id: DEFAULT_SERVER_ID,
            challenge_seed: DEFAULT_CHALLENGE_SEED,
        }
    }
}

impl LocalServerConfig {
    fn normalized(mut self, map_name: &str) -> Self {
        self.max_clients = self.max_clients.clamp(1, MAX_CLIENTS);
        self.sv_fps = self.sv_fps.max(1);
        map_name.clone_into(&mut self.map_name);
        if self.hostname.is_empty() {
            DEFAULT_HOSTNAME.clone_into(&mut self.hostname);
        }
        if self.server_id == 0 {
            self.server_id = DEFAULT_SERVER_ID;
        }
        self.timeout_secs = self.timeout_secs.max(0);
        self.zombie_time_secs = self.zombie_time_secs.max(0);
        self
    }

    fn effective_password(&self) -> Option<&str> {
        self.password
            .as_deref()
            .filter(|pw| !pw.is_empty() && !pw.eq_ignore_ascii_case("none"))
    }
}

/// Outbound UDP or loopback datagram produced by [`LocalServer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutboundDatagram {
    /// Destination client or query peer address.
    pub to: NetAdr,
    /// Serialized wire payload (OOB `0xffffffff` datagram or `NetChan` packet).
    pub payload: Vec<u8>,
}

/// Errors returned by [`LocalServer`] construction and console command execution.
#[derive(Debug)]
pub enum LocalServerError {
    /// Map name was empty or contained invalid characters.
    InvalidMapName,
    /// Server level initialization failed (`sv_init`).
    Init(ServerInitError),
    /// Archive / asset reading failed (`ioq3_qcommon::pak`).
    Asset(AssetError),
    /// BSP collision model loading failed (`ClipMap::load`).
    ClipMap(CmError),
    /// `qagame` QVM loading or execution failed.
    Vm(VmError),
    /// Game module raised `G_ERROR`.
    GameError(String),
    /// Console command parsing or validation failed (`sv_ccmds`).
    Command(ServerCmdError),
    /// Operation required the server to be in [`ServerLifecycleState::Game`].
    ServerNotRunning(ServerLifecycleState),
}

impl fmt::Display for LocalServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMapName => f.write_str("local server: empty or invalid map name"),
            Self::Init(err) => write!(f, "server initialization failed: {err}"),
            Self::Asset(err) => write!(f, "pak asset load failed: {err}"),
            Self::ClipMap(err) => write!(f, "BSP clipmap load failed: {err}"),
            Self::Vm(err) => write!(f, "game QVM error: {err}"),
            Self::GameError(msg) => write!(f, "game module error: {msg}"),
            Self::Command(err) => write!(f, "console command error: {err}"),
            Self::ServerNotRunning(state) => {
                write!(f, "server is not running (state: {state:?})")
            }
        }
    }
}

impl std::error::Error for LocalServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Init(err) => Some(err),
            Self::Asset(err) => Some(err),
            Self::ClipMap(err) => Some(err),
            Self::Vm(err) => Some(err),
            Self::Command(err) => Some(err),
            Self::InvalidMapName | Self::GameError(_) | Self::ServerNotRunning(_) => None,
        }
    }
}

impl From<ServerInitError> for LocalServerError {
    fn from(err: ServerInitError) -> Self {
        Self::Init(err)
    }
}

impl From<AssetError> for LocalServerError {
    fn from(err: AssetError) -> Self {
        Self::Asset(err)
    }
}

impl From<CmError> for LocalServerError {
    fn from(err: CmError) -> Self {
        Self::ClipMap(err)
    }
}

impl From<VmError> for LocalServerError {
    fn from(err: VmError) -> Self {
        Self::Vm(err)
    }
}

impl From<ServerCmdError> for LocalServerError {
    fn from(err: ServerCmdError) -> Self {
        Self::Command(err)
    }
}

/// Monotonic span of snapshot entities stored inside [`SnapshotEntityPool`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SnapshotSlice {
    /// Monotonic index of the first entity in the pool (`first_entity`).
    pub first_entity: u64,
    /// Number of entities recorded for the snapshot (`num_entities`).
    pub num_entities: usize,
}

/// Circular snapshot entity pool (`svs.snapshotEntities`) tracking entity history
/// across emitted snapshots for delta-base expiration checks (`SV_WriteSnapshotToClient`).
#[derive(Clone, Debug)]
pub struct SnapshotEntityPool {
    entries: Vec<EntityState>,
    next_entity: u64,
}

impl SnapshotEntityPool {
    /// Allocate a snapshot entity ring buffer sized for `max_clients` clients.
    #[must_use]
    pub fn for_max_clients(max_clients: usize) -> Self {
        let slots = max_clients.clamp(1, MAX_CLIENTS);
        let capacity = slots
            .saturating_mul(PACKET_BACKUP)
            .saturating_mul(MAX_SNAPSHOT_ENTITIES);
        Self::new(capacity)
    }

    /// Allocate a snapshot entity ring buffer with explicit `capacity` (minimum `1`).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            entries: vec![EntityState::default(); cap],
            next_entity: 0,
        }
    }

    /// Total circular capacity of the pool (`svs.numSnapshotEntities`).
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.entries.len()
    }

    /// Monotonic cursor of the next entity slot to write (`svs.nextSnapshotEntities`).
    #[must_use]
    pub const fn next_entity(&self) -> u64 {
        self.next_entity
    }

    /// Append a snapshot's entity list into the circular pool and return its span.
    pub fn push_entities(&mut self, entities: &[EntityState]) -> SnapshotSlice {
        let first_entity = self.next_entity;
        let cap = u64::try_from(self.entries.len()).unwrap_or(0);
        if cap > 0 {
            for ent in entities {
                let idx = usize::try_from(self.next_entity % cap).unwrap_or(0);
                if let Some(slot) = self.entries.get_mut(idx) {
                    *slot = *ent;
                }
                self.next_entity = self.next_entity.saturating_add(1);
            }
        }
        SnapshotSlice {
            first_entity,
            num_entities: entities.len(),
        }
    }

    /// Check whether all entities referenced by `slice` have not yet been overwritten.
    #[must_use]
    pub fn is_slice_valid(&self, slice: SnapshotSlice) -> bool {
        if slice.num_entities == 0 {
            return true;
        }
        let cap = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);
        self.next_entity.saturating_sub(slice.first_entity) <= cap
    }

    /// Reset all stored entities and cursor state.
    pub fn clear(&mut self) {
        self.entries.fill(EntityState::default());
        self.next_entity = 0;
    }
}

/// One transmitted snapshot record stored in [`ClientSnapshotHistory`].
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotHistoryEntry {
    /// Netchan outgoing sequence number assigned to this snapshot packet.
    pub sequence: i32,
    /// Full reconstructed snapshot sent at `sequence`.
    pub snapshot: ClientSnapshot,
    /// Pool span inside [`SnapshotEntityPool`] for rollover checks.
    pub entity_slice: SnapshotSlice,
    /// Persistent server time (`svs.time`) when the snapshot was transmitted.
    pub sent_time_ms: i32,
    /// Persistent server time (`svs.time`) when the client acknowledged `sequence`.
    pub ack_time_ms: Option<i32>,
    /// Wire length in bytes of the encoded snapshot message.
    pub message_size: i32,
}

/// Per-client 32-slot (`PACKET_BACKUP`) delta snapshot history ring buffer.
#[derive(Clone, Debug)]
pub struct ClientSnapshotHistory {
    slots: Vec<Option<SnapshotHistoryEntry>>,
}

impl Default for ClientSnapshotHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientSnapshotHistory {
    /// Allocate an empty 32-slot snapshot history ring buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: vec![None; PACKET_BACKUP],
        }
    }

    /// Record a transmitted snapshot entry at `entry.sequence & PACKET_MASK`.
    pub fn record(&mut self, entry: SnapshotHistoryEntry) {
        let idx = history_slot(entry.sequence);
        if let Some(slot) = self.slots.get_mut(idx) {
            *slot = Some(entry);
        }
    }

    /// Look up a previously transmitted snapshot matching exact `sequence`.
    #[must_use]
    pub fn get(&self, sequence: i32) -> Option<&SnapshotHistoryEntry> {
        let idx = history_slot(sequence);
        self.slots
            .get(idx)?
            .as_ref()
            .filter(|entry| entry.sequence == sequence)
    }

    /// Mark `sequence` acknowledged at `ack_time_ms` if present in the history ring.
    pub fn acknowledge(&mut self, sequence: i32, ack_time_ms: i32) {
        let idx = history_slot(sequence);
        if let Some(Some(entry)) = self.slots.get_mut(idx)
            && entry.sequence == sequence
        {
            entry.ack_time_ms = Some(ack_time_ms);
        }
    }

    /// Clear all recorded snapshot frames.
    pub fn clear(&mut self) {
        self.slots.fill(None);
    }
}

/// Active CIDR ban or exception rule registered via `sv_ccmds`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerBan {
    /// Target network address.
    pub address: NetAdr,
    /// CIDR prefix length (`1..=32` for IPv4, `1..=128` for IPv6).
    pub subnet: u8,
    /// Whether matching addresses are banned or exempted.
    pub kind: BanKind,
}

#[derive(Clone, Debug)]
struct DirectCvarMeta {
    canonical_name: String,
    flags: i32,
    handle: Option<i32>,
    modification_count: i32,
    last_value: String,
}

#[derive(Debug)]
struct DirectServerState {
    state: ServerLifecycleState,
    map_name: String,
    checksum: i32,
    time_ms: i32,
    clip_map: ClipMap,
    world: WorldSectorTree,
    configstrings: SvConfigStrings,
    baselines: Vec<EntityState>,
    game_vm: Option<GameVmRuntime>,
    cvars: HashMap<String, String>,
    cvar_meta: HashMap<String, DirectCvarMeta>,
    cvar_handles: HashMap<i32, String>,
    next_cvar_handle: i32,
    entity_tokens: EntityTokenStream,
}

impl DirectServerState {
    fn seed_cvar(&mut self, name: &str, value: &str, flags: i32) {
        let lower = name.to_ascii_lowercase();
        let entry = self
            .cvar_meta
            .entry(lower)
            .or_insert_with(|| DirectCvarMeta {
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
        let entry = self
            .cvar_meta
            .entry(lower)
            .or_insert_with(|| DirectCvarMeta {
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
            .or_insert_with(|| DirectCvarMeta {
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
        let mut tagged: Vec<&DirectCvarMeta> = self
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

    fn create_baselines(&mut self) {
        self.baselines.fill(EntityState::default());
        for sv_ent in &mut self.world.entities {
            sv_ent.baseline = EntityState::default();
        }
        let Some(vm) = self.game_vm.as_ref() else {
            return;
        };
        let max_ents = usize::try_from(MAX_GENTITIES).unwrap_or(MAX_GENTITIES_USIZE);
        let limit = vm.num_entities().min(self.baselines.len()).min(max_ents);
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
        }
    }
}

#[derive(Debug)]
enum ServerBackend {
    Spawned(Box<SpawnedServer>),
    Direct(Box<DirectServerState>),
}

impl ServerBackend {
    fn state(&self) -> ServerLifecycleState {
        match self {
            Self::Spawned(sv) => sv.state,
            Self::Direct(sv) => sv.state,
        }
    }

    fn set_state(&mut self, state: ServerLifecycleState) {
        match self {
            Self::Spawned(sv) => sv.state = state,
            Self::Direct(sv) => sv.state = state,
        }
    }

    fn map_name(&self) -> &str {
        match self {
            Self::Spawned(sv) => &sv.map_name,
            Self::Direct(sv) => &sv.map_name,
        }
    }

    fn map_checksum(&self) -> i32 {
        match self {
            Self::Spawned(sv) => sv.checksum,
            Self::Direct(sv) => sv.checksum,
        }
    }

    fn time_ms(&self) -> i32 {
        match self {
            Self::Spawned(sv) => sv.time_ms,
            Self::Direct(sv) => sv.time_ms,
        }
    }

    fn set_time_ms(&mut self, time_ms: i32) {
        match self {
            Self::Spawned(sv) => sv.time_ms = time_ms,
            Self::Direct(sv) => sv.time_ms = time_ms,
        }
    }

    fn clip_map(&self) -> &ClipMap {
        match self {
            Self::Spawned(sv) => &sv.clip_map,
            Self::Direct(sv) => &sv.clip_map,
        }
    }

    fn world(&self) -> &WorldSectorTree {
        match self {
            Self::Spawned(sv) => &sv.world,
            Self::Direct(sv) => &sv.world,
        }
    }

    fn world_and_clip_mut(&mut self) -> (&mut WorldSectorTree, &ClipMap) {
        match self {
            Self::Spawned(sv) => (&mut sv.world, &sv.clip_map),
            Self::Direct(sv) => (&mut sv.world, &sv.clip_map),
        }
    }

    fn configstrings(&self) -> &SvConfigStrings {
        match self {
            Self::Spawned(sv) => &sv.configstrings,
            Self::Direct(sv) => &sv.configstrings,
        }
    }

    fn set_configstring(&mut self, index: usize, value: &str) -> Result<bool, ServerInitError> {
        match self {
            Self::Spawned(sv) => sv.set_configstring(index, value),
            Self::Direct(sv) => sv.configstrings.set(index, value),
        }
    }

    fn baselines(&self) -> &[EntityState] {
        match self {
            Self::Spawned(sv) => &sv.baselines,
            Self::Direct(sv) => &sv.baselines,
        }
    }

    fn baselines_mut(&mut self) -> &mut [EntityState] {
        match self {
            Self::Spawned(sv) => &mut sv.baselines,
            Self::Direct(sv) => &mut sv.baselines,
        }
    }

    fn cvars(&self) -> &HashMap<String, String> {
        match self {
            Self::Spawned(sv) => &sv.cvars,
            Self::Direct(sv) => &sv.cvars,
        }
    }

    fn set_cvar(&mut self, name: &str, value: &str) {
        match self {
            Self::Spawned(sv) => sv.set_cvar(name, value),
            Self::Direct(sv) => sv.set_cvar(name, value),
        }
    }

    fn build_serverinfo(&self) -> String {
        match self {
            Self::Spawned(sv) => sv.build_serverinfo(),
            Self::Direct(sv) => sv.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard),
        }
    }

    fn build_systeminfo(&self) -> String {
        match self {
            Self::Spawned(sv) => sv.build_systeminfo(),
            Self::Direct(sv) => sv.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big),
        }
    }

    fn has_game_vm(&self) -> bool {
        match self {
            Self::Spawned(sv) => sv.game_vm.is_some(),
            Self::Direct(sv) => sv.game_vm.is_some(),
        }
    }

    fn game_vm(&self) -> Option<&GameVmRuntime> {
        match self {
            Self::Spawned(sv) => sv.game_vm.as_ref(),
            Self::Direct(sv) => sv.game_vm.as_ref(),
        }
    }

    fn take_game_vm(&mut self) -> Option<GameVmRuntime> {
        match self {
            Self::Spawned(sv) => sv.game_vm.take(),
            Self::Direct(sv) => sv.game_vm.take(),
        }
    }

    fn put_game_vm(&mut self, vm: GameVmRuntime) {
        match self {
            Self::Spawned(sv) => sv.game_vm = Some(vm),
            Self::Direct(sv) => sv.game_vm = Some(vm),
        }
    }
}

#[derive(Debug)]
struct ClientSlotExtra {
    netchan_queue: SvNetchanQueue,
    snapshot_history: ClientSnapshotHistory,
    pending_usercmds: VecDeque<UserCmd>,
    headless_ps: PlayerState,
    has_sent_snapshot: bool,
}

impl ClientSlotExtra {
    fn new() -> Self {
        Self {
            netchan_queue: SvNetchanQueue::new(),
            snapshot_history: ClientSnapshotHistory::new(),
            pending_usercmds: VecDeque::new(),
            headless_ps: PlayerState::default(),
            has_sent_snapshot: false,
        }
    }

    fn reset(&mut self) {
        self.netchan_queue.clear();
        self.snapshot_history.clear();
        self.pending_usercmds.clear();
        self.headless_ps = PlayerState::default();
        self.has_sent_snapshot = false;
    }
}

#[derive(Default)]
struct VmSideEffects {
    prints: Vec<String>,
    errors: Vec<String>,
    server_commands: Vec<(i32, String)>,
    dropped_clients: Vec<(i32, String)>,
    changed_configstrings: Vec<(usize, String)>,
    console_commands: Vec<(i32, String)>,
}

struct LoopbackGameHost<'a> {
    backend: &'a mut ServerBackend,
    clients: &'a mut [SvClient],
    cmd: Option<&'a CmdSystem>,
    effects: &'a mut VmSideEffects,
}

impl GameVmHost for LoopbackGameHost<'_> {
    fn print(&mut self, text: &str) {
        self.effects.prints.push(text.to_owned());
    }

    fn error(&mut self, text: &str) {
        self.effects.errors.push(text.to_owned());
    }

    fn milliseconds(&self) -> i32 {
        self.backend.time_ms()
    }

    fn cvar_register(&mut self, name: &str, default_value: &str, flags: i32) -> VmCvarState {
        match self.backend {
            ServerBackend::Direct(sv) => sv.register_cvar(name, default_value, flags),
            ServerBackend::Spawned(sv) => {
                let value = if let Some(existing) = find_cvar_value(&sv.cvars, name) {
                    existing.to_owned()
                } else {
                    sv.set_cvar(name, default_value);
                    default_value.to_owned()
                };
                make_vm_cvar_state(0, 1, value)
            }
        }
    }

    fn cvar_update(&mut self, handle: i32) -> Option<VmCvarState> {
        match self.backend {
            ServerBackend::Direct(sv) => sv.update_cvar(handle),
            ServerBackend::Spawned(_) => None,
        }
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        self.backend.set_cvar(name, value);
    }

    fn cvar_variable_integer_value(&self, name: &str) -> i32 {
        find_cvar_value(self.backend.cvars(), name).map_or(0, parse_cvar_int)
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        find_cvar_value(self.backend.cvars(), name)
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
        self.effects
            .console_commands
            .push((exec_when, text.to_owned()));
    }

    fn drop_client(&mut self, client_num: i32, reason: &str) {
        self.effects
            .dropped_clients
            .push((client_num, reason.to_owned()));
    }

    fn send_server_command(&mut self, client_num: i32, text: &str) {
        self.effects
            .server_commands
            .push((client_num, text.to_owned()));
    }

    fn set_configstring(&mut self, index: i32, value: &str) {
        if let Ok(idx) = usize::try_from(index)
            && let Ok(true) = self.backend.set_configstring(idx, value)
        {
            self.effects
                .changed_configstrings
                .push((idx, value.to_owned()));
        }
    }

    fn get_configstring(&self, index: i32) -> String {
        usize::try_from(index)
            .ok()
            .and_then(|idx| self.backend.configstrings().get(idx))
            .unwrap_or("")
            .to_owned()
    }

    fn get_userinfo(&self, client_num: i32) -> String {
        usize::try_from(client_num)
            .ok()
            .and_then(|slot| self.clients.get(slot))
            .map_or_default(|cl| cl.userinfo.clone())
    }

    fn set_userinfo(&mut self, client_num: i32, value: &str) {
        if let Ok(slot) = usize::try_from(client_num)
            && let Some(cl) = self.clients.get_mut(slot)
        {
            value.clone_into(&mut cl.userinfo);
        }
    }

    fn get_serverinfo(&self) -> String {
        self.backend.build_serverinfo()
    }

    fn set_brush_model(&mut self, ent: &mut SharedEntity, name: &str) {
        let (world, cm) = self.backend.world_and_clip_mut();
        if let Err(msg) = sv_set_brush_model(world, cm, ent, name) {
            self.effects.errors.push(msg);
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
        self.backend.world().trace(
            self.backend.clip_map(),
            start,
            mins,
            maxs,
            end,
            pass_entity_num,
            content_mask,
        )
    }

    fn point_contents(&self, point: [f32; 3], pass_entity_num: i32) -> i32 {
        self.backend
            .world()
            .point_contents(self.backend.clip_map(), point, pass_entity_num)
    }

    fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs(self.backend.clip_map(), p1, p2)
    }

    fn in_pvs_ignore_portals(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
        sv_in_pvs_ignore_portals(self.backend.clip_map(), p1, p2)
    }

    fn adjust_area_portal_state(&mut self, ent: &SharedEntity, state: AreaPortalState) {
        match self.backend {
            ServerBackend::Spawned(sv) => {
                sv_adjust_area_portal_state(&sv.world, &mut sv.clip_map, ent, state);
            }
            ServerBackend::Direct(sv) => {
                sv_adjust_area_portal_state(&sv.world, &mut sv.clip_map, ent, state);
            }
        }
    }

    fn areas_connected(&self, area1: i32, area2: i32) -> bool {
        areas_connected(self.backend.clip_map(), area1, area2)
    }

    fn link_entity(&mut self, ent: &mut SharedEntity) {
        let (world, cm) = self.backend.world_and_clip_mut();
        sv_link_entity(world, cm, ent);
    }

    fn unlink_entity(&mut self, ent: &mut SharedEntity) {
        let (world, _) = self.backend.world_and_clip_mut();
        sv_unlink_entity(world, ent);
    }

    fn entities_in_box(&self, mins: [f32; 3], maxs: [f32; 3], max_count: usize) -> Vec<i32> {
        self.backend
            .world()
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
        sv_entity_contact(self.backend.clip_map(), mins, maxs, ent, shape)
    }

    fn get_usercmd(&self, client_num: i32) -> Option<UserCmd> {
        let slot = usize::try_from(client_num).ok()?;
        let cl = self.clients.get(slot)?;
        Some(cl.last_usercmd)
    }

    fn get_entity_token(&mut self) -> Option<String> {
        match self.backend {
            ServerBackend::Direct(sv) => sv.entity_tokens.next_token(),
            ServerBackend::Spawned(_) => None,
        }
    }
}

/// Integrated in-process local/dedicated Quake III Arena server.
#[derive(Debug)]
pub struct LocalServer {
    backend: ServerBackend,
    challenges: ChallengeTable,
    clients: Vec<SvClient>,
    client_extras: Vec<ClientSlotExtra>,
    timer: ServerFrameTimer,
    rate_limiter: AddressRateLimiter,
    snapshot_entities: SnapshotEntityPool,
    headless_entities: Vec<EntityState>,
    spawn_points: Vec<[f32; 3]>,
    bans: Vec<ServerBan>,
    console_log: Vec<String>,
    pending_map_load: Option<MapCommandPlan>,
    snap_flag_server_bit: i32,
    checksum_feed: i32,
    server_id: i32,
    config: LocalServerConfig,
}

impl LocalServer {
    /// Spawn a local server from a [`PakSet`] (`maps/<map_name>.bsp` and `vm/qagame.qvm`).
    ///
    /// Uses [`SpawnedServer::spawn_server`] when `vm/qagame.qvm` is present in `paks`.
    /// If `vm/qagame.qvm` is absent, falls back cleanly to headless BSP-only mode via
    /// [`Self::spawn_from_bsp_bytes`].
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError`] if `map_name` is empty, the BSP cannot be read or
    /// parsed, or `qagame.qvm` fails initialization.
    pub fn spawn_from_pak_set(
        map_name: &str,
        paks: &PakSet,
        config: LocalServerConfig,
    ) -> Result<Self, LocalServerError> {
        let trimmed = map_name.trim();
        if trimmed.is_empty() {
            return Err(LocalServerError::InvalidMapName);
        }
        let config = config.normalized(trimmed);
        let server_id = config.server_id;

        match SpawnedServer::spawn_server(trimmed, paks, server_id) {
            Ok(mut spawned) => {
                apply_config_to_spawned(&mut spawned, &config);
                let checksum_feed = spawned.checksum_feed;
                let initial_time = spawned.time_ms;
                let spawn_points = parse_spawn_points(&spawned.clip_map.entity_string);
                let console_log = spawned.console_log().to_vec();
                Ok(Self::finish_construction(
                    ServerBackend::Spawned(Box::new(spawned)),
                    checksum_feed,
                    server_id,
                    initial_time,
                    spawn_points,
                    console_log,
                    config,
                ))
            }
            Err(ServerInitError::MissingGameVm) => {
                let bsp_bytes = paks.load_bsp(trimmed)?;
                Self::spawn_from_bsp_bytes(trimmed, &bsp_bytes, None, config)
            }
            Err(err) => Err(LocalServerError::Init(err)),
        }
    }

    /// Spawn a local server directly from in-memory BSP bytes and optional `qagame.qvm` bytecode.
    ///
    /// When `qvm_bytes` is `Some`, loads [`GameVmRuntime`], invokes `GAME_INIT` followed
    /// by [`SV_WARMUP_FRAMES`] warmup ticks, and captures entity baselines. When `qvm_bytes`
    /// is `None`, runs in lightweight headless simulation mode with PVS/world-linked player
    /// and world entities.
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError`] if `map_name` is empty, `bsp_bytes` is not a valid
    /// IBSP v46 map, or the supplied QVM bytecode fails to load or execute `GAME_INIT`.
    pub fn spawn_from_bsp_bytes(
        map_name: &str,
        bsp_bytes: &[u8],
        qvm_bytes: Option<&[u8]>,
        config: LocalServerConfig,
    ) -> Result<Self, LocalServerError> {
        let trimmed = map_name.trim();
        if trimmed.is_empty() {
            return Err(LocalServerError::InvalidMapName);
        }
        let config = config.normalized(trimmed);
        let server_id = config.server_id;
        let checksum = i32::from_ne_bytes(md4::block_checksum(bsp_bytes).to_ne_bytes());
        let checksum_feed = compute_checksum_feed(checksum, server_id);

        let mut clip_map = ClipMap::load(bsp_bytes)?;
        clip_map.name = format!("maps/{trimmed}.bsp");
        flood_area_connections(&mut clip_map);

        let mut world = WorldSectorTree::new();
        if let Some(world_model) = clip_map.models.first() {
            world.clear_world(world_model.mins, world_model.maxs);
        } else {
            world.clear_world([-4096.0; 3], [4096.0; 3]);
        }

        let spawn_points = parse_spawn_points(&clip_map.entity_string);
        let world_message = parse_worldspawn_message(&clip_map.entity_string);
        let entity_tokens = EntityTokenStream::new(&clip_map.entity_string);

        let game_vm = match qvm_bytes {
            Some(bytes) => Some(GameVmRuntime::from_qvm_bytes(bytes)?),
            None => None,
        };

        let mut direct = DirectServerState {
            state: ServerLifecycleState::Loading,
            map_name: trimmed.to_owned(),
            checksum,
            time_ms: 0,
            clip_map,
            world,
            configstrings: SvConfigStrings::new(),
            baselines: vec![EntityState::default(); MAX_GENTITIES_USIZE],
            game_vm,
            cvars: HashMap::new(),
            cvar_meta: HashMap::new(),
            cvar_handles: HashMap::new(),
            next_cvar_handle: 1,
            entity_tokens,
        };

        seed_direct_cvars(&mut direct, &config, checksum);
        let initial_serverinfo =
            direct.build_info_for_flag(CVAR_SERVERINFO, InfoStringKind::Standard);
        let initial_systeminfo = direct.build_info_for_flag(CVAR_SYSTEMINFO, InfoStringKind::Big);
        let _ = direct.configstrings.set(CS_SERVERINFO, &initial_serverinfo);
        let _ = direct.configstrings.set(CS_SYSTEMINFO, &initial_systeminfo);
        if let Some(message) = world_message {
            let _ = direct.configstrings.set(CS_MESSAGE, &message);
        }
        let _ = direct.configstrings.set(CS_GAME_VERSION, "baseq3-1");
        let _ = direct.configstrings.set(CS_LEVEL_START_TIME, "0");

        let mut backend = ServerBackend::Direct(Box::new(direct));
        let console_log = initialize_direct_game_vm(&mut backend, checksum_feed)?;

        backend.set_state(ServerLifecycleState::Game);
        let initial_time = backend.time_ms();

        Ok(Self::finish_construction(
            backend,
            checksum_feed,
            server_id,
            initial_time,
            spawn_points,
            console_log,
            config,
        ))
    }

    fn finish_construction(
        backend: ServerBackend,
        checksum_feed: i32,
        server_id: i32,
        initial_time_ms: i32,
        spawn_points: Vec<[f32; 3]>,
        console_log: Vec<String>,
        config: LocalServerConfig,
    ) -> Self {
        let max_clients = config.max_clients;
        let challenge_cfg = ChallengeConfig {
            per_addr_limit: RateLimitSpec::disabled(),
            outbound_limit: RateLimitSpec::disabled(),
            ..ChallengeConfig::default()
        };
        let challenges = ChallengeTable::with_config(challenge_cfg, config.challenge_seed);
        let rate_limiter =
            AddressRateLimiter::new(config.oob_rate_burst, config.oob_rate_period_ms);

        let mut timer = ServerFrameTimer::with_start_svs_time(initial_time_ms);
        timer.set_fps(config.sv_fps);
        timer.set_timeout_secs(config.timeout_secs);
        timer.set_zombie_time_secs(config.zombie_time_secs);

        let clients = (0..max_clients).map(|_| SvClient::new()).collect();
        let client_extras = (0..max_clients).map(|_| ClientSlotExtra::new()).collect();
        let snapshot_entities = SnapshotEntityPool::for_max_clients(max_clients);

        Self {
            backend,
            challenges,
            clients,
            client_extras,
            timer,
            rate_limiter,
            snapshot_entities,
            headless_entities: vec![EntityState::default(); MAX_GENTITIES_USIZE],
            spawn_points,
            bans: Vec::new(),
            console_log,
            pending_map_load: None,
            snap_flag_server_bit: 0,
            checksum_feed,
            server_id,
            config,
        }
    }

    /// Dispatch a single incoming UDP/loopback packet (`SV_PacketEvent`).
    ///
    /// Handles both connectionless OOB packets (`0xffffffff` prefix: `getchallenge`,
    /// `getstatus`, `getinfo`, `connect`) with per-address rate limiting and connected
    /// `NetChan` packets (`CLC_CLIENTCOMMAND`, `CLC_MOVE`, `CLC_MOVENODELTA`).
    /// Returns all outbound datagrams generated in response.
    pub fn handle_packet(
        &mut self,
        from: NetAdr,
        payload: &[u8],
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.backend.state() != ServerLifecycleState::Game {
            return Vec::new();
        }
        if is_oob_packet(payload) {
            return self.handle_oob_packet(from, payload, now_ms);
        }
        self.handle_connected_packet(from, payload)
    }

    /// Advance the server simulation by `dt_ms` milliseconds (`SV_Frame`).
    ///
    /// Steps [`ServerFrameTimer`], drains buffered `UserCmd`s into `GAME_CLIENT_THINK`
    /// or headless movement, steps `GAME_RUN_FRAME` ticks, evaluates client timeouts and
    /// zombie expiry (`SV_CheckTimeouts`), and emits delta-compressed snapshots to active
    /// clients respecting each client's `snapshot_msec`.
    pub fn run_frame(&mut self, dt_ms: i32) -> Vec<OutboundDatagram> {
        let mut outbound = Vec::new();
        if self.backend.state() != ServerLifecycleState::Game {
            return outbound;
        }

        // Update client pings before stepping frames (`SV_CalcPings`).
        for client in &mut self.clients {
            if client.state == ClientState::Active {
                let _ = client.calculate_ping();
            }
        }

        let step = self.timer.advance(dt_ms);

        // Execute queued UserCmds and simulation ticks.
        if step.ticks > 0 {
            self.process_buffered_usercmds(&mut outbound);
            for _ in 0..step.ticks {
                let next_world_time = self.backend.time_ms().saturating_add(step.frame_msec);
                self.backend.set_time_ms(next_world_time);
                self.step_game_frame(&mut outbound);
            }
        }

        // Evaluate client inactivity timeouts and zombie expiration (`SV_CheckTimeouts`).
        self.check_timeouts(&mut outbound);

        // Flush fragments and emit delta snapshots (`SV_SendClientMessages`).
        self.send_client_messages(step.ticks, &mut outbound);

        outbound
    }

    /// Parse and execute a server operator console command via [`crate::sv_ccmds`].
    ///
    /// # Errors
    ///
    /// Returns [`LocalServerError::Command`] if the command string is unknown or has
    /// invalid arguments, or [`LocalServerError::ServerNotRunning`] if the server has
    /// been shut down.
    pub fn execute_console_command(
        &mut self,
        cmd: &str,
        now_ms: i32,
    ) -> Result<Vec<String>, LocalServerError> {
        if self.backend.state() == ServerLifecycleState::Dead {
            return Err(LocalServerError::ServerNotRunning(self.backend.state()));
        }

        let summaries = self.build_client_summaries(now_ms);
        let action = dispatch_server_command(cmd, &summaries)?;
        let output = self.apply_admin_action(action, &summaries);
        Ok(output)
    }

    /// Number of currently occupied connected clients (`Connected | Primed | Active`).
    #[must_use]
    pub fn connected_client_count(&self) -> usize {
        self.clients
            .iter()
            .filter(|cl| {
                matches!(
                    cl.state,
                    ClientState::Connected | ClientState::Primed | ClientState::Active
                )
            })
            .count()
    }

    /// Number of clients currently in [`ClientState::Active`].
    #[must_use]
    pub fn active_client_count(&self) -> usize {
        self.clients
            .iter()
            .filter(|cl| cl.state == ClientState::Active)
            .count()
    }

    /// Borrow client slot `slot`, or `None` if `slot >= max_clients`.
    #[must_use]
    pub fn client(&self, slot: usize) -> Option<&SvClient> {
        self.clients.get(slot)
    }

    /// Borrow all client slots (`0..max_clients`).
    #[must_use]
    pub fn clients(&self) -> &[SvClient] {
        &self.clients
    }

    /// Current map simulation time in milliseconds (`sv.time`).
    #[must_use]
    pub fn server_time(&self) -> i32 {
        self.backend.time_ms()
    }

    /// Current persistent server time in milliseconds (`svs.time`).
    #[must_use]
    pub const fn svs_time(&self) -> i32 {
        self.timer.svs_time()
    }

    /// Unique server instance identifier (`sv_serverid`).
    #[must_use]
    pub const fn server_id(&self) -> i32 {
        self.server_id
    }

    /// Pure-server checksum feed (`sv.checksumFeed`).
    #[must_use]
    pub const fn checksum_feed(&self) -> i32 {
        self.checksum_feed
    }

    /// Active server configuration.
    #[must_use]
    pub const fn config(&self) -> &LocalServerConfig {
        &self.config
    }

    /// Active loaded map name.
    #[must_use]
    pub fn map_name(&self) -> &str {
        self.backend.map_name()
    }

    /// MD4 checksum of the loaded BSP map (`sv_mapChecksum`).
    #[must_use]
    pub fn map_checksum(&self) -> i32 {
        self.backend.map_checksum()
    }

    /// Current server lifecycle state (`Dead`, `Loading`, `Game`).
    #[must_use]
    pub fn lifecycle_state(&self) -> ServerLifecycleState {
        self.backend.state()
    }

    /// Borrow the underlying [`SpawnedServer`] when constructed via [`Self::spawn_from_pak_set`].
    #[must_use]
    pub fn spawned_server(&self) -> Option<&SpawnedServer> {
        match &self.backend {
            ServerBackend::Spawned(sv) => Some(sv),
            ServerBackend::Direct(_) => None,
        }
    }

    /// Borrow the loaded BSP collision map.
    #[must_use]
    pub fn clip_map(&self) -> &ClipMap {
        self.backend.clip_map()
    }

    /// Borrow the server spatial sector tree.
    #[must_use]
    pub fn world(&self) -> &WorldSectorTree {
        self.backend.world()
    }

    /// Borrow the server configstring table.
    #[must_use]
    pub fn configstrings(&self) -> &SvConfigStrings {
        self.backend.configstrings()
    }

    /// Borrow entity baselines (`MAX_GENTITIES`).
    #[must_use]
    pub fn baselines(&self) -> &[EntityState] {
        self.backend.baselines()
    }

    /// Whether a `qagame` QVM runtime is currently attached.
    #[must_use]
    pub fn has_game_vm(&self) -> bool {
        self.backend.has_game_vm()
    }

    /// Borrow the pending challenge table.
    #[must_use]
    pub const fn challenges(&self) -> &ChallengeTable {
        &self.challenges
    }

    /// Borrow the per-address OOB rate limiter.
    #[must_use]
    pub const fn rate_limiter(&self) -> &AddressRateLimiter {
        &self.rate_limiter
    }

    /// Borrow the circular snapshot entity pool.
    #[must_use]
    pub const fn snapshot_entity_pool(&self) -> &SnapshotEntityPool {
        &self.snapshot_entities
    }

    /// Borrow the per-client delta snapshot history ring for `slot`.
    #[must_use]
    pub fn client_snapshot_history(&self, slot: usize) -> Option<&ClientSnapshotHistory> {
        self.client_extras
            .get(slot)
            .map(|extra| &extra.snapshot_history)
    }

    /// Count of buffered `UserCmd`s awaiting execution for `slot`.
    #[must_use]
    pub fn pending_usercmd_count(&self, slot: usize) -> usize {
        self.client_extras
            .get(slot)
            .map_or(0, |extra| extra.pending_usercmds.len())
    }

    /// Active CIDR ban and exception rules.
    #[must_use]
    pub fn bans(&self) -> &[ServerBan] {
        &self.bans
    }

    /// Most recent `map` / `devmap` / `spmap` / `spdevmap` plan requested via console command.
    #[must_use]
    pub const fn pending_map_load(&self) -> Option<&MapCommandPlan> {
        self.pending_map_load.as_ref()
    }

    /// Captured server and game VM console log lines.
    #[must_use]
    pub fn console_log(&self) -> &[String] {
        &self.console_log
    }

    /// Place or update a static/dynamic world entity in headless (no-QVM) mode and
    /// link it into the BSP world sector tree + baseline table.
    pub fn set_headless_entity(
        &mut self,
        ent_num: usize,
        mut state: EntityState,
        mins: [f32; 3],
        maxs: [f32; 3],
    ) {
        if ent_num >= MAX_GENTITIES_USIZE {
            return;
        }
        if let Ok(num_i32) = i32::try_from(ent_num) {
            state.number = num_i32;
        }
        if let Some(slot) = self.headless_entities.get_mut(ent_num) {
            *slot = state;
        }
        if let Some(base) = self.backend.baselines_mut().get_mut(ent_num) {
            *base = state;
        }
        let (world, cm) = self.backend.world_and_clip_mut();
        if let Some(sv_ent) = world.entities.get_mut(ent_num) {
            sv_ent.origin = state.pos.tr_base;
            sv_ent.angles = state.apos.tr_base;
            sv_ent.mins = mins;
            sv_ent.maxs = maxs;
            sv_ent.contents = HEADLESS_CONTENTS_BODY;
            sv_ent.baseline = state;
        }
        world.link_entity(cm, ent_num);
    }

    // ========================================================================
    // Out-of-Band Connectionless Packet Handling
    // ========================================================================

    fn handle_oob_packet(
        &mut self,
        from: NetAdr,
        payload: &[u8],
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        let Some(request) = parse_oob_packet(payload) else {
            return Vec::new();
        };

        match request {
            OobRequest::GetChallenge(args) => {
                if self.rate_limiter.check_address(from, now_ms) == RateDecision::Limited {
                    return Vec::new();
                }
                self.handle_get_challenge(from, &args, now_ms)
            }
            OobRequest::GetStatus(challenge) => {
                if self.rate_limiter.check_address(from, now_ms) == RateDecision::Limited {
                    return Vec::new();
                }
                self.handle_get_status(from, &challenge)
            }
            OobRequest::GetInfo(challenge) => {
                if self.rate_limiter.check_address(from, now_ms) == RateDecision::Limited {
                    return Vec::new();
                }
                self.handle_get_info(from, &challenge)
            }
            OobRequest::Connect(userinfo) => self.handle_connect(from, &userinfo, now_ms),
            OobRequest::Rcon { .. } | OobRequest::IpAuthorize | OobRequest::Unknown(_) => {
                Vec::new()
            }
        }
    }

    fn handle_get_challenge(
        &mut self,
        from: NetAdr,
        args: &str,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.config.gametype == GT_SINGLE_PLAYER {
            return Vec::new();
        }
        let client_challenge = args.split_whitespace().next().map_or(0, parse_cvar_int);

        let Ok(entry) = self
            .challenges
            .get_challenge(from, client_challenge, now_ms)
        else {
            return Vec::new();
        };

        let body = ChallengeTable::format_challenge_response(&entry, self.config.protocol);
        vec![OutboundDatagram {
            to: from,
            payload: format_oob_packet(&body),
        }]
    }

    fn handle_get_status(&self, from: NetAdr, challenge: &str) -> Vec<OutboundDatagram> {
        if self.config.gametype == GT_SINGLE_PLAYER {
            return Vec::new();
        }
        let server_info = self.backend.build_serverinfo();
        let players: Vec<StatusPlayer> = self
            .clients
            .iter()
            .enumerate()
            .filter(|(_, cl)| {
                matches!(
                    cl.state,
                    ClientState::Connected | ClientState::Primed | ClientState::Active
                )
            })
            .map(|(slot, cl)| StatusPlayer {
                score: self.client_score(slot),
                ping: cl.ping,
                name: cl.name.clone(),
            })
            .collect();

        let Some(payload) = format_status_response(&server_info, challenge, &players) else {
            return Vec::new();
        };
        vec![OutboundDatagram { to: from, payload }]
    }

    fn handle_get_info(&self, from: NetAdr, challenge: &str) -> Vec<OutboundDatagram> {
        if self.config.gametype == GT_SINGLE_PLAYER {
            return Vec::new();
        }
        let connected = self.connected_client_count();
        let humans = self
            .clients
            .iter()
            .filter(|cl| {
                matches!(
                    cl.state,
                    ClientState::Connected | ClientState::Primed | ClientState::Active
                ) && cl.addr.kind != NetAdrType::Bot
            })
            .count();

        let gamename = find_cvar_value(self.backend.cvars(), "gamename")
            .filter(|val| !val.is_empty())
            .unwrap_or("Quake3Arena")
            .to_owned();
        let game = find_cvar_value(self.backend.cvars(), "fs_game")
            .filter(|val| !val.is_empty())
            .map(ToOwned::to_owned);

        let info = ServerInfo {
            gamename,
            protocol: self.config.protocol,
            hostname: self.config.hostname.clone(),
            mapname: self.backend.map_name().to_owned(),
            clients: i32::try_from(connected).unwrap_or(i32::MAX),
            human_players: i32::try_from(humans).unwrap_or(i32::MAX),
            max_clients: i32::try_from(self.clients.len()).unwrap_or(i32::MAX),
            gametype: self.config.gametype,
            pure: self.config.pure_mode.as_i32(),
            need_pass: i32::from(self.config.effective_password().is_some()),
            voip: None,
            min_ping: 0,
            max_ping: 0,
            game,
        };

        let Some(payload) = format_info_response(&info, challenge) else {
            return Vec::new();
        };
        vec![OutboundDatagram { to: from, payload }]
    }

    fn handle_connect(
        &mut self,
        from: NetAdr,
        userinfo: &str,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.is_banned(from) {
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nYou are banned from this server.\n"),
            }];
        }

        let req = match parse_connect_request(userinfo, self.config.protocol) {
            Ok(parsed) => parsed,
            Err(err) => {
                return vec![OutboundDatagram {
                    to: from,
                    payload: format_oob_packet(&format!("print\n{err}\n")),
                }];
            }
        };

        // Enforce server password for non-loopback peers.
        if !from.is_local_address()
            && let Some(expected_pw) = self.config.effective_password()
            && req.password != expected_pw
        {
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nInvalid password\n"),
            }];
        }

        // Verify challenge (loopback clients may omit challenge or pass a valid one).
        if !from.is_local_address() || req.challenge != 0 {
            match self
                .challenges
                .verify_challenge(from, req.challenge, now_ms)
            {
                Ok(_) => {}
                Err(ChallengeError::Refused) => return Vec::new(),
                Err(err) => {
                    return vec![OutboundDatagram {
                        to: from,
                        payload: format_oob_packet(&format!("print\n{err}\n")),
                    }];
                }
            }
        }

        // Locate reconnect slot or first free slot.
        let slot = self
            .find_reconnect_slot(from, req.qport)
            .or_else(|| self.find_free_slot());

        let Some(slot) = slot else {
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet(SERVER_FULL_PRINT),
            }];
        };

        let svs_time = self.timer.svs_time();
        let userinfo_cfg = self.userinfo_config();

        if let Some(client) = self.clients.get_mut(slot) {
            client.connect(ConnectParams {
                addr: from,
                qport: req.qport,
                challenge: req.challenge,
                userinfo: &req.userinfo,
                time_ms: svs_time,
                compat: self.config.protocol_compat,
            });
            client.update_userinfo_with_config(&req.userinfo, userinfo_cfg);
        }
        if let Some(extra) = self.client_extras.get_mut(slot) {
            extra.reset();
        }

        // Let qagame validate and initialize client session state when attached.
        let mut outbound = Vec::new();
        if self.backend.has_game_vm() {
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            match self.call_vm_client_connect(slot_i32) {
                Ok(Some(denial)) => {
                    if let Some(client) = self.clients.get_mut(slot) {
                        *client = SvClient::new();
                    }
                    if let Some(extra) = self.client_extras.get_mut(slot) {
                        extra.reset();
                    }
                    return vec![OutboundDatagram {
                        to: from,
                        payload: format_oob_packet(&format!("print\n{denial}\n")),
                    }];
                }
                Ok(None) => {}
                Err(_) => {
                    if let Some(client) = self.clients.get_mut(slot) {
                        *client = SvClient::new();
                    }
                    return Vec::new();
                }
            }
        } else {
            self.update_headless_player_configstring(slot);
        }

        // Send OOB connectResponse followed immediately by the NetChan gamestate message.
        outbound.push(OutboundDatagram {
            to: from,
            payload: format_oob_packet(&format!("connectResponse {}", req.challenge)),
        });

        self.send_gamestate_to_slot(slot, &mut outbound);
        outbound
    }

    fn send_gamestate_to_slot(&mut self, slot: usize, outbound: &mut Vec<OutboundDatagram>) {
        let Ok(slot_i32) = i32::try_from(slot) else {
            return;
        };

        let owned_cs: Vec<(usize, String)> = self
            .backend
            .configstrings()
            .non_empty_entries()
            .into_iter()
            .map(|(idx, val)| (idx, val.to_owned()))
            .collect();
        let cs_refs: Vec<(usize, &str)> = owned_cs
            .iter()
            .map(|(idx, val)| (*idx, val.as_str()))
            .collect();
        let baselines = self.backend.baselines().to_vec();
        let checksum_feed = self.checksum_feed;
        let svs_time = self.timer.svs_time();

        let Some(client) = self.clients.get_mut(slot) else {
            return;
        };

        let Ok(mut gamestate_bytes) =
            client.write_gamestate_message(&cs_refs, &baselines, slot_i32, checksum_feed)
        else {
            return;
        };

        if client.netchan.compat {
            sv_netchan_encode(
                &mut gamestate_bytes,
                client.netchan.challenge,
                client.netchan.outgoing_sequence,
                &client.last_client_command_string,
            );
        }

        let mut sink = |_sock: NetSrc, data: &[u8], to: NetAdr| {
            outbound.push(OutboundDatagram {
                to,
                payload: data.to_vec(),
            });
        };

        if client
            .netchan
            .transmit(gamestate_bytes.len(), &gamestate_bytes, svs_time, &mut sink)
            .is_ok()
        {
            while client.netchan.unsent_fragments {
                client.netchan.transmit_next_fragment(svs_time, &mut sink);
            }
        }
    }

    // ========================================================================
    // Connected Client Packet Handling
    // ========================================================================

    fn handle_connected_packet(&mut self, from: NetAdr, payload: &[u8]) -> Vec<OutboundDatagram> {
        if payload.len() < 6 {
            return Vec::new();
        }
        let qport = i32::from(u16::from_le_bytes([payload[4], payload[5]]));

        let Some(slot) = self.find_connected_client_slot(from, qport) else {
            return Vec::new();
        };

        // Fix up NAT-translated UDP port if it changed (`SV_PacketEvent`).
        if let Some(client) = self.clients.get_mut(slot)
            && client.netchan.remote_address.port != from.port
        {
            client.netchan.remote_address.port = from.port;
            client.addr.port = from.port;
        }

        let mut msg = Msg::from_packet(payload, MAX_MSGLEN);
        let processed = {
            let Some(client) = self.clients.get_mut(slot) else {
                return Vec::new();
            };
            let reliable_commands = client.reliable_commands.clone();
            SvNetchanQueue::process_incoming(&mut client.netchan, &mut msg, |ack| {
                let idx = usize::try_from(ack & RELIABLE_COMMAND_MASK).unwrap_or(0);
                reliable_commands.get(idx).cloned().unwrap_or_default()
            })
        };

        if !processed {
            return Vec::new();
        }

        if self
            .clients
            .get(slot)
            .is_none_or(|cl| cl.state == ClientState::Zombie)
        {
            return Vec::new();
        }

        let readcount = usize::try_from(msg.readcount().max(0)).unwrap_or(0);
        let cursize = usize::try_from(msg.cursize().max(0))
            .unwrap_or(0)
            .min(msg.data().len());
        let Some(body) = msg.data().get(readcount..cursize) else {
            return Vec::new();
        };

        let svs_time = self.timer.svs_time();
        let outcome = {
            let Some(client) = self.clients.get_mut(slot) else {
                return Vec::new();
            };
            match client.parse_client_message_at(body, svs_time) {
                Ok(parsed) => {
                    client.timeout_count = 0;
                    parsed
                }
                Err(ClientParseError::LostClientCommands { .. }) => {
                    let mut outbound = Vec::new();
                    self.drop_client_slot(slot, "Lost reliable commands", &mut outbound);
                    return outbound;
                }
                Err(_) => return Vec::new(),
            }
        };

        if outcome.move_mode.is_some()
            && let Some(extra) = self.client_extras.get_mut(slot)
        {
            extra
                .snapshot_history
                .acknowledge(outcome.message_acknowledge, svs_time);
        }

        let mut outbound = Vec::new();

        // Execute reliable client commands (`CLC_CLIENTCOMMAND`).
        for (_seq, text) in &outcome.client_commands {
            self.execute_client_command(slot, text, &mut outbound);
            if self
                .clients
                .get(slot)
                .is_none_or(|cl| matches!(cl.state, ClientState::Free | ClientState::Zombie))
            {
                return outbound;
            }
        }

        // Resend gamestate if the client still references an outdated server_id.
        if outcome.server_id != self.server_id {
            let gs_msg_num = self
                .clients
                .get(slot)
                .map_or(-1, |cl| cl.gamestate_message_num);
            if outcome.message_acknowledge >= gs_msg_num {
                self.send_gamestate_to_slot(slot, &mut outbound);
            }
            return outbound;
        }

        // Transition Primed -> Active on first CLC_MOVE or gamestate ack (`SV_ClientEnterWorld`).
        self.handle_client_moves_and_enter_world(slot, &outcome, &mut outbound);

        outbound
    }

    fn handle_client_moves_and_enter_world(
        &mut self,
        slot: usize,
        outcome: &crate::sv_client::ClientPacketOutcome,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let is_primed = self
            .clients
            .get(slot)
            .is_some_and(|cl| cl.state == ClientState::Primed);
        let gamestate_acked = self.clients.get(slot).is_some_and(|cl| {
            cl.gamestate_message_num > 0 && outcome.message_acknowledge >= cl.gamestate_message_num
        });

        if is_primed && (outcome.move_mode.is_some() || gamestate_acked) {
            let first_cmd = outcome.usercmds.first().copied();
            if let Some(client) = self.clients.get_mut(slot) {
                client.enter_world(first_cmd);
            }
            if let Some(extra) = self.client_extras.get_mut(slot) {
                extra.has_sent_snapshot = false;
                extra.snapshot_history.clear();
            }
            self.on_client_enter_world(slot, outbound);
        }

        if !outcome.new_usercmds.is_empty()
            && let Some(extra) = self.client_extras.get_mut(slot)
        {
            for &cmd in &outcome.new_usercmds {
                if extra.pending_usercmds.len() >= MAX_PENDING_USERCMDS {
                    let _ = extra.pending_usercmds.pop_front();
                }
                extra.pending_usercmds.push_back(cmd);
            }
        }
    }

    fn execute_client_command(
        &mut self,
        slot: usize,
        command_text: &str,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let mut cmd_sys = CmdSystem::new();
        cmd_sys.tokenize_string(Some(command_text.as_bytes()));
        if cmd_sys.argc() == 0 {
            return;
        }

        let verb = String::from_utf8_lossy(cmd_sys.argv(0)).into_owned();
        if verb.eq_ignore_ascii_case("userinfo") {
            let new_info = String::from_utf8_lossy(cmd_sys.argv(1)).into_owned();
            let userinfo_cfg = self.userinfo_config();
            if let Some(client) = self.clients.get_mut(slot) {
                client.update_userinfo_with_config(&new_info, userinfo_cfg);
            }
            if self.backend.has_game_vm() {
                let slot_i32 = i32::try_from(slot).unwrap_or(0);
                self.call_vm_client_userinfo_changed(slot_i32, outbound);
            } else {
                self.update_headless_player_configstring(slot);
            }
        } else if verb.eq_ignore_ascii_case("disconnect") {
            self.drop_client_slot(slot, "disconnected", outbound);
        } else if verb.eq_ignore_ascii_case("cp") {
            if let Some(client) = self.clients.get_mut(slot) {
                client.got_cp = true;
                client.pure_authentic = 1;
            }
        } else if verb.eq_ignore_ascii_case("vdr") {
            if let Some(client) = self.clients.get_mut(slot) {
                client.got_cp = false;
                client.pure_authentic = 0;
            }
        } else if self.backend.has_game_vm() {
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            self.call_vm_client_command(slot_i32, &cmd_sys, outbound);
        } else if verb.eq_ignore_ascii_case("say") {
            let text = String::from_utf8_lossy(&cmd_sys.args()).into_owned();
            let sender = self
                .clients
                .get(slot)
                .map_or_else(|| "player".to_owned(), |cl| cl.name.clone());
            let chat_cmd = format!("chat \"{sender}: {text}\"");
            self.broadcast_server_command(&chat_cmd);
        }
    }

    fn on_client_enter_world(&mut self, slot: usize, outbound: &mut Vec<OutboundDatagram>) {
        if self.backend.has_game_vm() {
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            self.call_vm_client_begin(slot_i32, outbound);
        } else {
            let spawn_origin = self.spawn_origin_for_slot(slot);
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            if let Some(extra) = self.client_extras.get_mut(slot) {
                let mut ps = PlayerState {
                    client_num: slot_i32,
                    origin: spawn_origin,
                    viewheight: HEADLESS_VIEWHEIGHT,
                    weapon: 1,
                    command_time: self.backend.time_ms(),
                    ..PlayerState::default()
                };
                ps.stats[0] = 100;
                extra.headless_ps = ps;
            }
            self.sync_headless_player_entity(slot);
            self.update_headless_player_configstring(slot);
        }
    }

    // ========================================================================
    // Frame Stepping, Timeouts & Snapshot Broadcast
    // ========================================================================

    fn process_buffered_usercmds(&mut self, outbound: &mut Vec<OutboundDatagram>) {
        let slot_count = self.clients.len();
        for slot in 0..slot_count {
            if self
                .clients
                .get(slot)
                .is_none_or(|cl| cl.state != ClientState::Active)
            {
                continue;
            }
            let cmds: Vec<UserCmd> = self
                .client_extras
                .get_mut(slot)
                .map_or_default(|extra| extra.pending_usercmds.drain(..).collect());

            for cmd in cmds {
                if let Some(client) = self.clients.get_mut(slot) {
                    client.last_usercmd = cmd;
                }
                if self.backend.has_game_vm() {
                    let slot_i32 = i32::try_from(slot).unwrap_or(0);
                    self.call_vm_client_think(slot_i32, outbound);
                } else {
                    self.apply_headless_usercmd(slot, cmd);
                }
            }
        }
    }

    fn apply_headless_usercmd(&mut self, slot: usize, cmd: UserCmd) {
        let dt_sec = f32::from(i16::try_from(self.timer.frame_msec()).unwrap_or(50)) / 1000.0_f32;
        if let Some(extra) = self.client_extras.get_mut(slot) {
            let ps = &mut extra.headless_ps;
            ps.command_time = cmd.server_time;
            for axis in 0..3 {
                let angle_short = i16::try_from(cmd.angles[axis] & 0xffff).unwrap_or(0);
                ps.viewangles[axis] = f32::from(angle_short) * (360.0_f32 / 65536.0_f32);
            }
            let yaw_rad = ps.viewangles[1].to_radians();
            let (sin_y, cos_y) = yaw_rad.sin_cos();
            let fwd = f32::from(cmd.forward_move) / 127.0_f32;
            let right = f32::from(cmd.right_move) / 127.0_f32;
            let up = f32::from(cmd.up_move) / 127.0_f32;

            let vx = (cos_y * fwd + sin_y * right) * HEADLESS_DEFAULT_SPEED;
            let vy = (sin_y * fwd - cos_y * right) * HEADLESS_DEFAULT_SPEED;
            let vz = up * HEADLESS_DEFAULT_SPEED;

            ps.velocity = [vx, vy, vz];
            ps.origin[0] += vx * dt_sec;
            ps.origin[1] += vy * dt_sec;
            ps.origin[2] += vz * dt_sec;
        }
        self.sync_headless_player_entity(slot);
    }

    fn sync_headless_player_entity(&mut self, slot: usize) {
        let Some(ps) = self.client_extras.get(slot).map(|e| e.headless_ps) else {
            return;
        };
        let slot_i32 = i32::try_from(slot).unwrap_or(0);
        let mut ent = EntityState {
            number: slot_i32,
            e_type: 1, // ET_PLAYER
            client_num: slot_i32,
            origin: ps.origin,
            angles: ps.viewangles,
            weapon: ps.weapon,
            ..EntityState::default()
        };
        ent.pos.tr_base = ps.origin;
        ent.pos.tr_delta = ps.velocity;
        ent.apos.tr_base = ps.viewangles;

        if let Some(slot_ent) = self.headless_entities.get_mut(slot) {
            *slot_ent = ent;
        }
        let (world, cm) = self.backend.world_and_clip_mut();
        if let Some(sv_ent) = world.entities.get_mut(slot) {
            sv_ent.origin = ps.origin;
            sv_ent.angles = ps.viewangles;
            sv_ent.mins = HEADLESS_PLAYER_MINS;
            sv_ent.maxs = HEADLESS_PLAYER_MAXS;
            sv_ent.contents = HEADLESS_CONTENTS_BODY;
        }
        world.link_entity(cm, slot);
    }

    fn step_game_frame(&mut self, outbound: &mut Vec<OutboundDatagram>) {
        if !self.backend.has_game_vm() {
            return;
        }
        let world_time = self.backend.time_ms();
        let mut effects = VmSideEffects::default();
        if let Some(mut vm) = self.backend.take_game_vm() {
            let _ = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: None,
                    effects: &mut effects,
                };
                vm.run_frame(&mut host, world_time)
            };
            self.backend.put_game_vm(vm);
        }
        self.apply_vm_side_effects(effects, outbound);
    }

    fn check_timeouts(&mut self, outbound: &mut Vec<OutboundDatagram>) {
        let svs_time = self.timer.svs_time();
        let zombie_timeout_ms = self.timer.zombie_time_secs().saturating_mul(1000);
        let mut timed_out_slots = Vec::new();

        for (slot, client) in self.clients.iter_mut().enumerate() {
            match client.state {
                ClientState::Free => {}
                ClientState::Zombie => {
                    if client.check_zombie_expiry(svs_time, zombie_timeout_ms)
                        && let Some(extra) = self.client_extras.get_mut(slot)
                    {
                        extra.reset();
                    }
                }
                ClientState::Connected | ClientState::Primed | ClientState::Active => {
                    if client.addr.kind == NetAdrType::Bot {
                        continue;
                    }
                    let status = self.timer.check_client_timeout(
                        &mut client.last_packet_time,
                        &mut client.timeout_count,
                    );
                    if status == TimeoutStatus::TimedOut {
                        timed_out_slots.push(slot);
                    }
                }
            }
        }

        for slot in timed_out_slots {
            self.drop_client_slot(slot, "Timed out", outbound);
        }
    }

    fn send_client_messages(&mut self, ticks: u32, outbound: &mut Vec<OutboundDatagram>) {
        let svs_time = self.timer.svs_time();
        let slot_count = self.clients.len();

        for slot in 0..slot_count {
            // Drain any pending NetChan fragments or queued messages first.
            self.flush_client_netchan_queue(slot, svs_time, outbound);

            let should_send = {
                let Some(client) = self.clients.get(slot) else {
                    continue;
                };
                let Some(extra) = self.client_extras.get(slot) else {
                    continue;
                };
                if client.state != ClientState::Active || client.addr.kind == NetAdrType::Bot {
                    continue;
                }
                if client.netchan.unsent_fragments || !extra.netchan_queue.is_empty() {
                    false
                } else if !extra.has_sent_snapshot {
                    ticks > 0
                } else {
                    svs_time.saturating_sub(client.last_snapshot_time) >= client.snapshot_msec
                }
            };

            if !should_send {
                continue;
            }

            self.send_snapshot_to_slot(slot, outbound);
        }
    }

    fn send_snapshot_to_slot(&mut self, slot: usize, outbound: &mut Vec<OutboundDatagram>) {
        let svs_time = self.timer.svs_time();
        let world_time = self.backend.time_ms();
        let snap_flags = self.compute_snap_flags(slot);
        let snapshot = self.build_snapshot_for_slot(slot, world_time, snap_flags);

        let entity_slice = self.snapshot_entities.push_entities(&snapshot.entities);

        let outgoing_seq = self
            .clients
            .get(slot)
            .map_or(1, |cl| cl.netchan.outgoing_sequence);

        let (old_snapshot, last_frame) = self.resolve_delta_base(slot, outgoing_seq);

        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();

        let (last_client_cmd, last_client_cmd_str) = {
            let Some(client) = self.clients.get_mut(slot) else {
                return;
            };
            msg.write_long(client.last_client_command);
            client.write_server_commands_to_msg(&mut msg);
            (
                client.last_client_command,
                client.last_client_command_string.clone(),
            )
        };
        let _ = last_client_cmd;

        write_snapshot_to_msg(
            &mut msg,
            old_snapshot.as_ref(),
            &snapshot,
            last_frame,
            self.backend.baselines(),
        );

        let message_size = msg.cursize();

        if let Some(client) = self.clients.get_mut(slot) {
            client.record_sent_frame(outgoing_seq, snapshot.clone(), svs_time, message_size);
            client.last_snapshot_time = svs_time;
            client.rate_delayed = false;
        }

        if let Some(extra) = self.client_extras.get_mut(slot) {
            extra.snapshot_history.record(SnapshotHistoryEntry {
                sequence: outgoing_seq,
                snapshot,
                entity_slice,
                sent_time_ms: svs_time,
                ack_time_ms: None,
                message_size,
            });
            extra.has_sent_snapshot = true;
        }

        let _ = self.transmit_msg_to_slot(slot, &msg, &last_client_cmd_str, svs_time, outbound);
    }

    fn resolve_delta_base(&self, slot: usize, outgoing_seq: i32) -> (Option<ClientSnapshot>, i32) {
        let Some(client) = self.clients.get(slot) else {
            return (None, 0);
        };
        if client.state != ClientState::Active || client.delta_message <= 0 {
            return (None, 0);
        }
        let delta_offset = outgoing_seq.wrapping_sub(client.delta_message);
        if delta_offset <= 0 || delta_offset >= (PACKET_BACKUP_I32 - 3) {
            return (None, 0);
        }
        let Some(entry) = self
            .client_extras
            .get(slot)
            .and_then(|extra| extra.snapshot_history.get(client.delta_message))
        else {
            return (None, 0);
        };
        if !self.snapshot_entities.is_slice_valid(entry.entity_slice) {
            return (None, 0);
        }
        (Some(entry.snapshot.clone()), delta_offset)
    }

    fn compute_snap_flags(&self, slot: usize) -> i32 {
        let mut flags = self.snap_flag_server_bit;
        if let Some(client) = self.clients.get(slot) {
            if client.rate_delayed {
                flags |= SNAPFLAG_RATE_DELAYED;
            }
            if client.state != ClientState::Active {
                flags |= SNAPFLAG_NOT_ACTIVE;
            }
        }
        flags
    }

    fn build_snapshot_for_slot(
        &self,
        slot: usize,
        world_time: i32,
        snap_flags: i32,
    ) -> ClientSnapshot {
        let cm = self.backend.clip_map();
        let world = self.backend.world();
        let slot_i32 = i32::try_from(slot).unwrap_or(0);

        if let Some(vm) = self.backend.game_vm() {
            let ps = vm.player_state(slot).unwrap_or_else(|| PlayerState {
                client_num: slot_i32,
                ..PlayerState::default()
            });

            let max_ents = usize::try_from(MAX_GENTITIES).unwrap_or(MAX_GENTITIES_USIZE);
            let limit = vm.num_entities().min(world.entities.len()).min(max_ents);
            let shared_ents: Vec<(usize, SharedEntity)> = (0..limit)
                .filter_map(|ent_num| {
                    let svent = vm.shared_entity(ent_num)?;
                    svent.r.linked.then_some((ent_num, svent))
                })
                .collect();

            let inputs: Vec<SnapshotEntityInput<'_>> = shared_ents
                .iter()
                .filter_map(|(ent_num, svent)| {
                    let sv_ent = world.entities.get(*ent_num)?;
                    Some(SnapshotEntityInput {
                        number: *ent_num,
                        state: &svent.s,
                        sv_ent,
                        single_client: svent.r.single_client,
                        sv_flags: svent.r.sv_flags,
                    })
                })
                .collect();

            return build_client_snapshot(cm, ps, &inputs, world_time, snap_flags);
        }

        let ps = self.client_extras.get(slot).map_or_else(
            || PlayerState {
                client_num: slot_i32,
                ..PlayerState::default()
            },
            |extra| extra.headless_ps,
        );

        let limit = self.headless_entities.len().min(world.entities.len());
        let inputs: Vec<SnapshotEntityInput<'_>> = (0..limit)
            .filter_map(|ent_num| {
                let sv_ent = world.entities.get(ent_num)?;
                if !sv_ent.linked {
                    return None;
                }
                let state = self.headless_entities.get(ent_num)?;
                Some(SnapshotEntityInput {
                    number: ent_num,
                    state,
                    sv_ent,
                    single_client: 0,
                    sv_flags: sv_ent.sv_flags,
                })
            })
            .collect();

        build_client_snapshot(cm, ps, &inputs, world_time, snap_flags)
    }

    fn transmit_msg_to_slot(
        &mut self,
        slot: usize,
        msg: &Msg,
        last_client_cmd: &str,
        now_ms: i32,
        outbound: &mut Vec<OutboundDatagram>,
    ) -> Result<(), NetChanError> {
        let (Some(client), Some(extra)) =
            (self.clients.get_mut(slot), self.client_extras.get_mut(slot))
        else {
            return Ok(());
        };

        let mut sink = |_sock: NetSrc, data: &[u8], to: NetAdr| {
            outbound.push(OutboundDatagram {
                to,
                payload: data.to_vec(),
            });
        };

        extra.netchan_queue.transmit(
            &mut client.netchan,
            msg,
            last_client_cmd,
            now_ms,
            &mut sink,
        )?;

        while client.netchan.unsent_fragments {
            let _ = extra.netchan_queue.transmit_next_fragment(
                &mut client.netchan,
                now_ms,
                &mut sink,
            )?;
        }
        Ok(())
    }

    fn flush_client_netchan_queue(
        &mut self,
        slot: usize,
        now_ms: i32,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let (Some(client), Some(extra)) =
            (self.clients.get_mut(slot), self.client_extras.get_mut(slot))
        else {
            return;
        };

        let mut sink = |_sock: NetSrc, data: &[u8], to: NetAdr| {
            outbound.push(OutboundDatagram {
                to,
                payload: data.to_vec(),
            });
        };

        while client.netchan.unsent_fragments || !extra.netchan_queue.is_empty() {
            match extra
                .netchan_queue
                .transmit_next_fragment(&mut client.netchan, now_ms, &mut sink)
            {
                Ok(true) => {}
                Ok(false) | Err(_) => break,
            }
        }
    }

    // ========================================================================
    // Client Drop & Game VM Dispatch Helpers
    // ========================================================================

    fn drop_client_slot(
        &mut self,
        slot: usize,
        reason: &str,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let Some(client_info) = self.clients.get(slot).map(|cl| (cl.state, cl.addr)) else {
            return;
        };
        if matches!(client_info.0, ClientState::Free | ClientState::Zombie) {
            return;
        }

        if self.backend.has_game_vm() {
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            self.call_vm_client_disconnect(slot_i32, outbound);
        } else {
            let (world, _) = self.backend.world_and_clip_mut();
            world.unlink_entity(slot);
            if let Some(ent) = self.headless_entities.get_mut(slot) {
                *ent = EntityState::default();
            }
            let _ = self.backend.set_configstring(CS_PLAYERS + slot, "");
        }

        let _ = self.challenges.remove_addr(client_info.1);

        let svs_time = self.timer.svs_time();
        let last_cmd_str = if let Some(client) = self.clients.get_mut(slot) {
            client.drop_client(reason, svs_time);
            client.last_client_command_string.clone()
        } else {
            String::new()
        };

        // Send final reliable disconnect message to non-bot clients (`SV_SendClientSnapshot`).
        if client_info.1.kind != NetAdrType::Bot {
            let mut msg = Msg::new(MAX_MSGLEN);
            msg.bitstream();
            if let Some(client) = self.clients.get_mut(slot) {
                msg.write_long(client.last_client_command);
                client.write_server_commands_to_msg(&mut msg);
            }
            let _ = self.transmit_msg_to_slot(slot, &msg, &last_cmd_str, svs_time, outbound);
        }
    }

    fn broadcast_server_command(&mut self, cmd: &str) {
        for client in &mut self.clients {
            if matches!(client.state, ClientState::Primed | ClientState::Active) {
                let _ = client.add_server_command(cmd);
            }
        }
    }

    fn send_server_command_to_target(&mut self, client_num: i32, cmd: &str) {
        if client_num < 0 {
            self.broadcast_server_command(cmd);
        } else if let Ok(slot) = usize::try_from(client_num)
            && let Some(client) = self.clients.get_mut(slot)
            && matches!(client.state, ClientState::Primed | ClientState::Active)
        {
            let _ = client.add_server_command(cmd);
        }
    }

    fn apply_vm_side_effects(
        &mut self,
        mut effects: VmSideEffects,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        self.console_log.append(&mut effects.prints);

        for (idx, value) in effects.changed_configstrings {
            for cs_cmd in format_configstring_commands(idx, &value) {
                self.broadcast_server_command(&cs_cmd);
            }
        }

        for (target, cmd) in effects.server_commands {
            self.send_server_command_to_target(target, &cmd);
        }

        for (client_num, reason) in effects.dropped_clients {
            if let Ok(slot) = usize::try_from(client_num) {
                self.drop_client_slot(slot, &reason, outbound);
            }
        }
    }

    fn call_vm_client_connect(&mut self, slot: i32) -> Result<Option<String>, VmError> {
        let mut effects = VmSideEffects::default();
        let result = if let Some(mut vm) = self.backend.take_game_vm() {
            let res = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: None,
                    effects: &mut effects,
                };
                vm.client_connect(&mut host, slot, ConnectTiming::FirstTime, ClientType::Human)
            };
            self.backend.put_game_vm(vm);
            res
        } else {
            Ok(None)
        };
        let mut ignored_outbound = Vec::new();
        self.apply_vm_side_effects(effects, &mut ignored_outbound);
        result
    }

    fn call_vm_client_begin(&mut self, slot: i32, outbound: &mut Vec<OutboundDatagram>) {
        let mut effects = VmSideEffects::default();
        if let Some(mut vm) = self.backend.take_game_vm() {
            let _ = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: None,
                    effects: &mut effects,
                };
                vm.client_begin(&mut host, slot)
            };
            self.backend.put_game_vm(vm);
        }
        self.apply_vm_side_effects(effects, outbound);
    }

    fn call_vm_client_userinfo_changed(&mut self, slot: i32, outbound: &mut Vec<OutboundDatagram>) {
        let mut effects = VmSideEffects::default();
        if let Some(mut vm) = self.backend.take_game_vm() {
            let _ = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: None,
                    effects: &mut effects,
                };
                vm.client_userinfo_changed(&mut host, slot)
            };
            self.backend.put_game_vm(vm);
        }
        self.apply_vm_side_effects(effects, outbound);
    }

    fn call_vm_client_command(
        &mut self,
        slot: i32,
        cmd_sys: &CmdSystem,
        outbound: &mut Vec<OutboundDatagram>,
    ) {
        let mut effects = VmSideEffects::default();
        if let Some(mut vm) = self.backend.take_game_vm() {
            let _ = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: Some(cmd_sys),
                    effects: &mut effects,
                };
                vm.client_command(&mut host, slot)
            };
            self.backend.put_game_vm(vm);
        }
        self.apply_vm_side_effects(effects, outbound);
    }

    fn call_vm_client_think(&mut self, slot: i32, outbound: &mut Vec<OutboundDatagram>) {
        let mut effects = VmSideEffects::default();
        if let Some(mut vm) = self.backend.take_game_vm() {
            let _ = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: None,
                    effects: &mut effects,
                };
                vm.client_think(&mut host, slot)
            };
            self.backend.put_game_vm(vm);
        }
        self.apply_vm_side_effects(effects, outbound);
    }

    fn call_vm_client_disconnect(&mut self, slot: i32, outbound: &mut Vec<OutboundDatagram>) {
        let mut effects = VmSideEffects::default();
        if let Some(mut vm) = self.backend.take_game_vm() {
            let _ = {
                let mut host = LoopbackGameHost {
                    backend: &mut self.backend,
                    clients: &mut self.clients,
                    cmd: None,
                    effects: &mut effects,
                };
                vm.client_disconnect(&mut host, slot)
            };
            self.backend.put_game_vm(vm);
        }
        self.apply_vm_side_effects(effects, outbound);
    }

    // ========================================================================
    // Console Command Application (`sv_ccmds`)
    // ========================================================================

    fn build_client_summaries(&self, now_ms: i32) -> Vec<ClientSlotSummary> {
        let ref_time = self.timer.svs_time().max(now_ms);
        self.clients
            .iter()
            .enumerate()
            .map(|(slot, cl)| ClientSlotSummary {
                slot,
                state: to_slot_state(cl.state),
                name: cl.name.clone(),
                score: self.client_score(slot),
                ping: cl.ping,
                last_msg_ms: ref_time.saturating_sub(cl.last_packet_time).max(0),
                address: cl.addr,
                qport: cl.netchan.qport,
                rate: cl.rate,
                userinfo: cl.userinfo.clone(),
            })
            .collect()
    }

    fn apply_admin_action(
        &mut self,
        action: ServerAdminAction,
        summaries: &[ClientSlotSummary],
    ) -> Vec<String> {
        match action {
            ServerAdminAction::Status => {
                let table = format_status_table(self.backend.map_name(), summaries);
                table.lines().map(str::to_owned).collect()
            }
            ServerAdminAction::ServerInfo => {
                let info = self.backend.build_serverinfo();
                let mut lines = vec!["Server info settings:".to_owned()];
                lines.extend(info_print(info.as_bytes()).lines().map(str::to_owned));
                lines
            }
            ServerAdminAction::SystemInfo => {
                let info = self.backend.build_systeminfo();
                let mut lines = vec!["System info settings:".to_owned()];
                lines.extend(info_print(info.as_bytes()).lines().map(str::to_owned));
                lines
            }
            ServerAdminAction::DumpUser { userinfo, .. } => format_dump_user(&userinfo)
                .lines()
                .map(str::to_owned)
                .collect(),
            ServerAdminAction::Say { message } => {
                let formatted = format_console_say(&message);
                self.broadcast_server_command(&format!("chat \"{formatted}\""));
                vec![formatted]
            }
            ServerAdminAction::Tell {
                slot,
                target_name,
                message,
            } => {
                let formatted = format_console_tell(&message);
                if let Ok(slot_i32) = i32::try_from(slot) {
                    self.send_server_command_to_target(slot_i32, &format!("chat \"{formatted}\""));
                }
                vec![format!("tell {target_name} ({slot}): {formatted}")]
            }
            ServerAdminAction::KickClient { slot, name, reason } => {
                let mut ignored = Vec::new();
                self.drop_client_slot(slot, &reason, &mut ignored);
                vec![format!("{name} {reason}")]
            }
            ServerAdminAction::KickAll { slots, reason }
            | ServerAdminAction::KickBots { slots, reason } => {
                let mut lines = Vec::new();
                let mut ignored = Vec::new();
                for slot in slots {
                    let name = self
                        .clients
                        .get(slot)
                        .map_or_else(|| format!("slot {slot}"), |cl| cl.name.clone());
                    self.drop_client_slot(slot, &reason, &mut ignored);
                    lines.push(format!("{name} {reason}"));
                }
                lines
            }
            ServerAdminAction::BanAddress {
                address,
                subnet,
                kind,
            } => {
                if self.bans.len() < SERVER_MAXBANS {
                    self.bans.push(ServerBan {
                        address,
                        subnet,
                        kind,
                    });
                }
                let verb = match kind {
                    BanKind::Ban => "Banned",
                    BanKind::Exception => "Excepted",
                };
                vec![format!("{verb} {}/{subnet}", address.adr_to_string())]
            }
            ServerAdminAction::Heartbeat => {
                self.timer.force_heartbeat();
                vec!["Heartbeat scheduled.".to_owned()]
            }
            ServerAdminAction::MapRestart { delay_seconds } => {
                self.apply_map_restart(delay_seconds)
            }
            ServerAdminAction::KillServer => self.apply_kill_server(),
            ServerAdminAction::LoadMap(plan) => {
                let summary = format!(
                    "Map load planned: {} ({})",
                    plan.map_name,
                    plan.mode.as_str()
                );
                self.pending_map_load = Some(plan);
                vec![summary]
            }
        }
    }

    fn apply_map_restart(&mut self, delay_seconds: i32) -> Vec<String> {
        self.snap_flag_server_bit ^= SNAPFLAG_SERVERCOUNT;
        if delay_seconds == 0 {
            self.timer.reset_map_time();
            self.backend.set_time_ms(0);
            self.snapshot_entities.clear();
            for extra in &mut self.client_extras {
                extra.snapshot_history.clear();
                extra.has_sent_snapshot = false;
            }
            for client in &mut self.clients {
                if client.state == ClientState::Active {
                    client.delta_message = -1;
                    client.last_snapshot_time = 0;
                }
            }
        }
        vec![format!("Map restart scheduled in {delay_seconds}s.")]
    }

    fn apply_kill_server(&mut self) -> Vec<String> {
        let mut ignored = Vec::new();
        let count = self.clients.len();
        for slot in 0..count {
            self.drop_client_slot(slot, "Server was killed", &mut ignored);
        }
        match &mut self.backend {
            ServerBackend::Spawned(sv) => {
                let _ = sv.shutdown();
            }
            ServerBackend::Direct(sv) => {
                sv.game_vm = None;
                sv.configstrings.clear();
                sv.set_cvar("sv_running", "0");
                sv.state = ServerLifecycleState::Dead;
            }
        }
        vec!["Server killed.".to_owned()]
    }

    // ========================================================================
    // Internal Lookup & Utility Helpers
    // ========================================================================

    fn userinfo_config(&self) -> UserinfoConfig {
        UserinfoConfig {
            sv_fps: self.config.sv_fps,
            lan_force_rate: self.config.lan_force_rate,
        }
    }

    fn is_banned(&self, from: NetAdr) -> bool {
        let is_excepted = self.bans.iter().any(|ban| {
            ban.kind == BanKind::Exception
                && NetAdr::compare_base_adr_mask(ban.address, from, i32::from(ban.subnet))
        });
        if is_excepted {
            return false;
        }
        self.bans.iter().any(|ban| {
            ban.kind == BanKind::Ban
                && NetAdr::compare_base_adr_mask(ban.address, from, i32::from(ban.subnet))
        })
    }

    fn find_reconnect_slot(&self, from: NetAdr, qport: i32) -> Option<usize> {
        let qport_masked = qport & 0xffff;
        self.clients.iter().position(|cl| {
            cl.state != ClientState::Free
                && NetAdr::compare_base_adr(from, cl.netchan.remote_address)
                && ((cl.netchan.qport & 0xffff) == qport_masked
                    || from.port == cl.netchan.remote_address.port)
        })
    }

    fn find_free_slot(&self) -> Option<usize> {
        self.clients
            .iter()
            .position(|cl| cl.state == ClientState::Free)
    }

    fn find_connected_client_slot(&self, from: NetAdr, qport: i32) -> Option<usize> {
        let qport_masked = qport & 0xffff;
        self.clients.iter().position(|cl| {
            cl.state != ClientState::Free
                && NetAdr::compare_base_adr(from, cl.netchan.remote_address)
                && (cl.netchan.qport & 0xffff) == qport_masked
        })
    }

    fn client_score(&self, slot: usize) -> i32 {
        if let Some(vm) = self.backend.game_vm()
            && let Some(ps) = vm.player_state(slot)
        {
            return ps.persistant[0];
        }
        self.client_extras
            .get(slot)
            .map_or(0, |extra| extra.headless_ps.persistant[0])
    }

    fn spawn_origin_for_slot(&self, slot: usize) -> [f32; 3] {
        if !self.spawn_points.is_empty() {
            return self.spawn_points[slot % self.spawn_points.len()];
        }
        let offset = f32::from(u16::try_from(slot).unwrap_or(0)) * 64.0_f32;
        [offset, 0.0, 24.0]
    }

    fn update_headless_player_configstring(&mut self, slot: usize) {
        let Some(name) = self.clients.get(slot).map(|cl| cl.name.clone()) else {
            return;
        };
        let info = format_info_string(&[("n", &name), ("t", "0")], InfoStringKind::Standard);
        if let Ok(true) = self.backend.set_configstring(CS_PLAYERS + slot, &info) {
            for cs_cmd in format_configstring_commands(CS_PLAYERS + slot, &info) {
                self.broadcast_server_command(&cs_cmd);
            }
        }
    }
}

// ============================================================================
// Pure Helper Functions
// ============================================================================

fn initialize_direct_game_vm(
    backend: &mut ServerBackend,
    checksum_feed: i32,
) -> Result<Vec<String>, LocalServerError> {
    if !backend.has_game_vm() {
        return Ok(Vec::new());
    }
    let mut empty_clients = Vec::new();
    let mut effects = VmSideEffects::default();

    if let Some(mut vm) = backend.take_game_vm() {
        let init_res = {
            let mut host = LoopbackGameHost {
                backend,
                clients: &mut empty_clients,
                cmd: None,
                effects: &mut effects,
            };
            vm.init(&mut host, 0, checksum_feed, RestartMode::Full)
        };
        backend.put_game_vm(vm);
        let _ = init_res?;
        if let Some(first_err) = effects.errors.first() {
            return Err(LocalServerError::GameError(first_err.clone()));
        }

        for _ in 0..SV_WARMUP_FRAMES {
            if let Some(mut vm) = backend.take_game_vm() {
                let t = backend.time_ms();
                let frame_res = {
                    let mut host = LoopbackGameHost {
                        backend,
                        clients: &mut empty_clients,
                        cmd: None,
                        effects: &mut effects,
                    };
                    vm.run_frame(&mut host, t)
                };
                backend.put_game_vm(vm);
                let _ = frame_res?;
                if let Some(first_err) = effects.errors.first() {
                    return Err(LocalServerError::GameError(first_err.clone()));
                }
            }
            let next_t = backend.time_ms().saturating_add(SV_WARMUP_FRAME_MSEC);
            backend.set_time_ms(next_t);
        }
    }

    if let ServerBackend::Direct(sv) = backend {
        sv.create_baselines();
    }
    let serverinfo = backend.build_serverinfo();
    let systeminfo = backend.build_systeminfo();
    let _ = backend.set_configstring(CS_SERVERINFO, &serverinfo);
    let _ = backend.set_configstring(CS_SYSTEMINFO, &systeminfo);
    Ok(effects.prints)
}

fn apply_config_to_spawned(spawned: &mut SpawnedServer, config: &LocalServerConfig) {
    spawned.set_cvar("sv_hostname", &config.hostname);
    spawned.set_cvar("sv_maxclients", &config.max_clients.to_string());
    spawned.set_cvar("g_gametype", &config.gametype.to_string());
    spawned.set_cvar("sv_cheats", config.allow_cheats.as_cvar_str());
    spawned.set_cvar("sv_fps", &config.sv_fps.to_string());
    spawned.set_cvar("sv_pure", config.pure_mode.as_cvar_str());
    if let Some(pw) = config.effective_password() {
        spawned.set_cvar("g_password", pw);
        spawned.set_cvar("g_needpass", "1");
    } else {
        spawned.set_cvar("g_password", "");
        spawned.set_cvar("g_needpass", "0");
    }

    let serverinfo = spawned.build_serverinfo();
    let systeminfo = spawned.build_systeminfo();
    let _ = spawned.set_configstring(CS_SERVERINFO, &serverinfo);
    let _ = spawned.set_configstring(CS_SYSTEMINFO, &systeminfo);
}

fn seed_direct_cvars(direct: &mut DirectServerState, config: &LocalServerConfig, checksum: i32) {
    let max_clients_str = config.max_clients.to_string();
    let gametype_str = config.gametype.to_string();
    let protocol_str = config.protocol.to_string();
    let fps_str = config.sv_fps.to_string();
    let server_id_str = config.server_id.to_string();
    let checksum_str = checksum.to_string();
    let need_pass = if config.effective_password().is_some() {
        "1"
    } else {
        "0"
    };

    direct.seed_cvar("capturelimit", "8", CVAR_SERVERINFO);
    direct.seed_cvar("dmflags", "0", CVAR_SERVERINFO);
    direct.seed_cvar("fraglimit", "20", CVAR_SERVERINFO);
    direct.seed_cvar("gamename", "Quake3Arena", CVAR_SERVERINFO | CVAR_ROM);
    direct.seed_cvar("protocol", &protocol_str, CVAR_SERVERINFO | CVAR_ROM);
    direct.seed_cvar("timelimit", "0", CVAR_SERVERINFO);
    direct.seed_cvar("version", "ioquake3-rs 1.36", CVAR_SERVERINFO | CVAR_ROM);
    direct.seed_cvar("g_gametype", &gametype_str, CVAR_SERVERINFO | CVAR_LATCH);
    direct.seed_cvar("sv_keywords", "", CVAR_SERVERINFO);
    direct.seed_cvar("mapname", &config.map_name, CVAR_SERVERINFO | CVAR_ROM);
    direct.seed_cvar("sv_privateClients", "0", CVAR_SERVERINFO);
    direct.seed_cvar(
        "sv_hostname",
        &config.hostname,
        CVAR_SERVERINFO | CVAR_ARCHIVE,
    );
    direct.seed_cvar(
        "sv_maxclients",
        &max_clients_str,
        CVAR_SERVERINFO | CVAR_LATCH,
    );
    direct.seed_cvar("sv_minRate", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    direct.seed_cvar("sv_maxRate", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    direct.seed_cvar("sv_dlRate", "100", CVAR_ARCHIVE | CVAR_SERVERINFO);
    direct.seed_cvar("sv_minPing", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    direct.seed_cvar("sv_maxPing", "0", CVAR_ARCHIVE | CVAR_SERVERINFO);
    direct.seed_cvar("sv_floodProtect", "1", CVAR_ARCHIVE | CVAR_SERVERINFO);
    direct.seed_cvar("sv_allowDownload", "0", CVAR_SERVERINFO);
    direct.seed_cvar("g_needpass", need_pass, CVAR_SERVERINFO);

    direct.seed_cvar(
        "sv_cheats",
        config.allow_cheats.as_cvar_str(),
        CVAR_SYSTEMINFO | CVAR_ROM,
    );
    direct.seed_cvar("sv_serverid", &server_id_str, CVAR_SYSTEMINFO | CVAR_ROM);
    direct.seed_cvar("sv_pure", config.pure_mode.as_cvar_str(), CVAR_SYSTEMINFO);
    direct.seed_cvar("sv_paks", "", CVAR_SYSTEMINFO | CVAR_ROM);
    direct.seed_cvar("sv_pakNames", "", CVAR_SYSTEMINFO | CVAR_ROM);
    direct.seed_cvar("sv_referencedPaks", "", CVAR_SYSTEMINFO | CVAR_ROM);
    direct.seed_cvar("sv_referencedPakNames", "", CVAR_SYSTEMINFO | CVAR_ROM);

    direct.seed_cvar("sv_fps", &fps_str, 0);
    direct.seed_cvar("sv_mapChecksum", &checksum_str, CVAR_ROM);
    direct.seed_cvar("nextmap", "map_restart 0", 0);
    direct.seed_cvar("cl_paused", "0", 0);
    direct.seed_cvar("sv_running", "1", 0);
    direct.seed_cvar("bot_enable", "0", CVAR_LATCH);
    direct.seed_cvar("g_log", "", 0);
    direct.seed_cvar("g_password", config.effective_password().unwrap_or(""), 0);
}

fn compute_checksum_feed(map_checksum: i32, server_id: i32) -> i32 {
    let mut seed = [0_u8; 8];
    seed[..4].copy_from_slice(&map_checksum.to_le_bytes());
    seed[4..].copy_from_slice(&server_id.to_le_bytes());
    i32::from_ne_bytes(md4::block_checksum(&seed).to_ne_bytes())
}

fn history_slot(sequence: i32) -> usize {
    let mask = i32::try_from(PACKET_MASK).unwrap_or(31);
    usize::try_from(sequence & mask).unwrap_or(0)
}

const fn to_slot_state(state: ClientState) -> ClientSlotState {
    match state {
        ClientState::Free => ClientSlotState::Free,
        ClientState::Zombie => ClientSlotState::Zombie,
        ClientState::Connected => ClientSlotState::Connected,
        ClientState::Primed => ClientSlotState::Primed,
        ClientState::Active => ClientSlotState::Active,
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

fn parse_spawn_points(entity_string: &str) -> Vec<[f32; 3]> {
    let mut points = Vec::new();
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
        let mut is_spawn = false;
        let mut origin: Option<[f32; 3]> = None;

        while cursor.is_some() {
            let key_bytes = parser.parse(&mut cursor);
            if key_bytes.is_empty() || key_bytes == b"}" {
                break;
            }
            let val_bytes = parser.parse(&mut cursor);
            let key = String::from_utf8_lossy(&key_bytes);
            let val = String::from_utf8_lossy(&val_bytes);
            if key.eq_ignore_ascii_case("classname")
                && (val.eq_ignore_ascii_case("info_player_deathmatch")
                    || val.eq_ignore_ascii_case("info_player_start"))
            {
                is_spawn = true;
            } else if key.eq_ignore_ascii_case("origin") {
                origin = parse_vec3_str(&val);
            }
        }

        if is_spawn && let Some(pos) = origin {
            points.push(pos);
        }
    }

    points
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

fn parse_vec3_str(text: &str) -> Option<[f32; 3]> {
    let mut parts = text.split_whitespace();
    let x = parts.next()?.parse::<f32>().ok()?;
    let y = parts.next()?.parse::<f32>().ok()?;
    let z = parts.next()?.parse::<f32>().ok()?;
    Some([x, y, z])
}

const _: usize = MAX_RELIABLE_COMMANDS;
