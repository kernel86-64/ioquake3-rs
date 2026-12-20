//! Embedded non-blocking UDP listen server (`SV_SpawnServer` / `NET_OpenIP`)
//! for locally hosted Quake III Arena matches (`MULTIPLAYER -> CREATE`,
//! `SKIRMISH`, and console `map` / `devmap`).
//!
//! Wraps [`NativeDedicatedRunner`] from `ioq3-server` on `0.0.0.0:27960` (with
//! authentic `NET_OpenIP` sequential port fallback `27960..27970` so our client
//! and vanilla Quake III 1.32c can coexist on the same host without colliding),
//! advertising **protocol 68** in `infoResponse` / `statusResponse` while
//! accepting both vanilla Q3A 1.32c (protocol 68, Legacy XOR netchan) and
//! ioquake3 (protocol 71, Modern checksum netchan) clients simultaneously.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use ioq3_qcommon::pak::PakSet;
use ioq3_server::dedicated::{
    DEFAULT_SERVER_PORT, DedicatedError, DedicatedTickStats, PORT_FALLBACK_ATTEMPTS,
};
use ioq3_server::sv_bot_chat::{BotChatPace, BotChatPolicy};
use ioq3_server::sv_ccmds::{GT_FFA, GT_SINGLE_PLAYER, MAX_CLIENTS};
use ioq3_server::sv_client::ProtocolCompat;
use ioq3_server::sv_loopback::{CheatPolicy, DEFAULT_HOSTNAME, LocalServerConfig, PureMode};
use ioq3_server::sv_main::{DEFAULT_SV_FPS, StatusPlayer};
use ioq3_server::sv_native_game::{
    NativeDedicatedRunner, NativeGameConfig, PROTOCOL_LEGACY_68, ProtocolPolicy,
};

use crate::console::ConsoleState;

/// Default maximum client slots when `sv_maxclients` is unset or invalid.
const DEFAULT_LISTEN_MAX_CLIENTS: usize = 8;

/// Configuration for spawning an embedded client [`ListenServer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ListenServerConfig {
    /// Local interface address to bind (`net_ip`, default `0.0.0.0`).
    pub(crate) bind_ip: IpAddr,
    /// Preferred UDP listening port (`net_port`, default `27960`).
    pub(crate) base_port: u16,
    /// Sequential port probe count on `AddrInUse` (`NET_OpenIP` probes 10 ports).
    pub(crate) port_fallback_attempts: u16,
    /// Advertised server hostname (`sv_hostname`).
    pub(crate) hostname: String,
    /// Maximum client slots (`sv_maxclients`, clamped `1..=64`).
    pub(crate) max_clients: usize,
    /// Active Quake III gametype (`g_gametype`, default `0` = FFA).
    pub(crate) gametype: i32,
    /// Match frag limit (`fraglimit`).
    pub(crate) frag_limit: i32,
    /// Match time limit in minutes (`timelimit`).
    pub(crate) time_limit_minutes: i32,
    /// CTF capture limit (`capturelimit`).
    pub(crate) capture_limit: i32,
    /// Server tick rate in Hz (`sv_fps`, default `20`).
    pub(crate) sv_fps: i32,
    /// Whether cheats (`sv_cheats`) are permitted.
    pub(crate) allow_cheats: CheatPolicy,
    /// Whether `sv_pure` is enforced (defaults to disabled for cross-play).
    pub(crate) pure_mode: PureMode,
    /// Optional server join password (`g_password`).
    pub(crate) password: Option<String>,
    /// Active mod directory (`fs_game`; empty for `baseq3`).
    pub(crate) fs_game: String,
    /// Local host player name (`name` when `dedicated == 0`).
    pub(crate) host_player_name: Option<String>,
    /// Optional remote admin password (`rconPassword`).
    pub(crate) rcon_password: Option<String>,
    /// Fixed-cadence `pmove_fixed` toggle (`1` = 125 Hz physics independent of display FPS).
    pub(crate) pmove_fixed: i32,
    /// Fixed-cadence `pmove_msec` step in milliseconds (`8..=33`, default `8` = 125 Hz).
    pub(crate) pmove_msec: i32,
}

impl Default for ListenServerConfig {
    fn default() -> Self {
        Self {
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            base_port: DEFAULT_SERVER_PORT,
            port_fallback_attempts: PORT_FALLBACK_ATTEMPTS,
            hostname: DEFAULT_HOSTNAME.to_owned(),
            max_clients: DEFAULT_LISTEN_MAX_CLIENTS,
            gametype: GT_FFA,
            frag_limit: 20,
            time_limit_minutes: 0,
            capture_limit: 8,
            sv_fps: DEFAULT_SV_FPS,
            allow_cheats: CheatPolicy::Disabled,
            pure_mode: PureMode::Disabled,
            password: None,
            fs_game: String::new(),
            host_player_name: None,
            rcon_password: None,
            pmove_fixed: 1,
            pmove_msec: 8,
        }
    }
}

impl ListenServerConfig {
    /// Snapshot live hosting cvars from the client [`ConsoleState`].
    #[must_use]
    pub(crate) fn from_console(console: &ConsoleState, allow_cheats: CheatPolicy) -> Self {
        let bind_ip = parse_net_ip(&console.cvar_string("net_ip"));
        let raw_port = console.cvar_int("net_port");
        let base_port = u16::try_from(raw_port)
            .ok()
            .filter(|&port| port > 0)
            .unwrap_or(DEFAULT_SERVER_PORT);

        let raw_hostname = console.cvar_string("sv_hostname");
        let hostname = if raw_hostname.trim().is_empty() {
            DEFAULT_HOSTNAME.to_owned()
        } else {
            raw_hostname
        };

        let raw_max = console.cvar_int("sv_maxclients");
        let max_clients = usize::try_from(raw_max)
            .ok()
            .filter(|&n| n > 0)
            .map_or(DEFAULT_LISTEN_MAX_CLIENTS, |n| n.clamp(1, MAX_CLIENTS));

        let gametype = console.cvar_int("g_gametype");
        let frag_limit = console.cvar_int("fraglimit").max(0);
        let time_limit_minutes = console.cvar_int("timelimit").max(0);
        let capture_limit = console.cvar_int("capturelimit").max(0);

        let raw_fps = console.cvar_int("sv_fps");
        let sv_fps = if raw_fps > 0 {
            raw_fps.clamp(1, 1000)
        } else {
            DEFAULT_SV_FPS
        };

        let password = normalize_optional_secret(&console.cvar_string("g_password"));
        let rcon_password = normalize_optional_secret(&console.cvar_string("rconPassword"));
        let fs_game = console.cvar_string("fs_game").trim().to_owned();
        let pmove_fixed = i32::from(console.cvar_int("pmove_fixed") != 0);
        let pmove_msec = console.cvar_int("pmove_msec").clamp(8, 33);

        Self {
            bind_ip,
            base_port,
            port_fallback_attempts: PORT_FALLBACK_ATTEMPTS,
            hostname,
            max_clients,
            gametype,
            frag_limit,
            time_limit_minutes,
            capture_limit,
            sv_fps,
            allow_cheats,
            // Native listen server does not ship a pure pak checksum manifest; keep
            // `sv_pure 0` so vanilla Quake III 1.32c LAN clients are never kicked
            // for unpure paks when joining.
            pure_mode: PureMode::Disabled,
            password,
            fs_game,
            // Local host joins as real client slot 0 over loopback UDP (`MpWorldClient`),
            // never via a fake shadow `StatusPlayer` entry.
            host_player_name: None,
            rcon_password,
            pmove_fixed,
            pmove_msec,
        }
    }
}

/// Embedded non-blocking UDP listen server hosted inside the `ioquake3` client.
#[derive(Debug)]
pub(crate) struct ListenServer {
    runner: NativeDedicatedRunner,
    bound_addr: SocketAddr,
    host_player_name: Option<String>,
    last_host_score: i32,
}

impl ListenServer {
    /// Spawn a live non-blocking UDP listen server for `map_name` from `bsp_bytes`.
    ///
    /// Binds `config.bind_ip:config.base_port` (default `0.0.0.0:27960`), falling
    /// back across `config.port_fallback_attempts` sequential ports on `AddrInUse`
    /// so vanilla Q3A and our client can run side by side on the same PC.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError`] if the BSP cannot be loaded or no UDP port in the
    /// fallback range can be bound.
    pub(crate) fn start(
        map_name: &str,
        bsp_bytes: &[u8],
        config: &ListenServerConfig,
    ) -> Result<Self, DedicatedError> {
        let local_cfg = LocalServerConfig {
            max_clients: config.max_clients.clamp(1, MAX_CLIENTS),
            sv_fps: config.sv_fps.max(1),
            hostname: config.hostname.clone(),
            map_name: map_name.to_owned(),
            password: config.password.clone(),
            allow_cheats: config.allow_cheats,
            gametype: config.gametype,
            protocol: PROTOCOL_LEGACY_68,
            protocol_compat: ProtocolCompat::Legacy,
            pure_mode: config.pure_mode,
            ..LocalServerConfig::default()
        };

        let game_cfg = NativeGameConfig {
            map_name: map_name.to_owned(),
            gametype: config.gametype,
            frag_limit: config.frag_limit,
            time_limit_minutes: config.time_limit_minutes,
            max_clients: config.max_clients.clamp(1, MAX_CLIENTS),
            bot_count: 0,
            ..NativeGameConfig::default()
        };

        let mut runner = NativeDedicatedRunner::bind_native_with_port_fallback(
            config.bind_ip,
            config.base_port,
            config.port_fallback_attempts,
            map_name,
            bsp_bytes,
            local_cfg,
            game_cfg,
        )?;
        runner
            .server_mut()
            .set_protocol_policy(ProtocolPolicy::CrossPlay68And71);
        runner.server_mut().set_game_limits(
            config.frag_limit,
            config.time_limit_minutes,
            config.capture_limit,
        );
        runner
            .server_mut()
            .set_pmove_params(config.pmove_fixed, config.pmove_msec);
        if !config.fs_game.is_empty() {
            runner.server_mut().set_fs_game(&config.fs_game);
        }
        if let Some(ref host_name) = config.host_player_name {
            runner
                .server_mut()
                .set_local_host_player(Some(StatusPlayer {
                    score: 0,
                    ping: 0,
                    name: host_name.clone(),
                }));
        }
        if let Some(ref rcon_pw) = config.rcon_password {
            runner.set_rcon_password(Some(rcon_pw.clone()));
        }

        let bound_addr = runner.local_addr()?;
        Ok(Self {
            runner,
            bound_addr,
            host_player_name: config.host_player_name.clone(),
            last_host_score: 0,
        })
    }

    /// Actual bound local UDP socket address (`0.0.0.0:<port>`).
    #[must_use]
    pub(crate) const fn bound_addr(&self) -> SocketAddr {
        self.bound_addr
    }

    /// Actual bound UDP port (`net_port`).
    #[must_use]
    pub(crate) const fn bound_port(&self) -> u16 {
        self.bound_addr.port()
    }

    /// Number of remote UDP clients currently in `CS_ACTIVE`.
    #[must_use]
    pub(crate) fn active_remote_clients(&self) -> usize {
        self.runner.server().active_client_count()
    }

    /// Number of connected slots inside the underlying server (remote humans + bots).
    #[must_use]
    pub(crate) fn connected_slots(&self) -> usize {
        self.runner.server().connected_client_count()
    }

    /// Mirror a bot added in the client (`addbot`) onto the listen server so LAN
    /// queries and joining players see the bot in the match.
    pub(crate) fn add_bot(&mut self, name: &str) -> Option<usize> {
        self.runner.server_mut().add_bot(name)
    }

    /// Attach `paks` so listen-server bots speak authentic Q3A `botfiles/` chat lines.
    pub(crate) fn enable_bot_chat_from_paks(&mut self, paks: Arc<PakSet>) -> bool {
        self.runner.enable_bot_chat_from_paks(paks)
    }

    /// Spawn a bot with explicit model and skill onto the listen server.
    pub(crate) fn add_bot_with_spec(
        &mut self,
        name: &str,
        model: &str,
        skill: f32,
    ) -> Option<usize> {
        self.runner
            .server_mut()
            .add_bot_with_model_and_skill(name, model, skill)
    }

    /// Execute an operator command (e.g. `kick`, `map_restart 0`) on the listen server.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError`] if command dispatch fails.
    pub(crate) fn execute_command(
        &mut self,
        cmd: &str,
        now_ms: i32,
    ) -> Result<Vec<String>, DedicatedError> {
        self.runner.execute_command(cmd, now_ms)
    }

    /// Synchronize live host metadata (`sv_hostname`, `g_gametype`, limits,
    /// `g_password`, `fs_game`, local host name & score) from the client console.
    pub(crate) fn sync_from_client(&mut self, console: &ConsoleState, host_score: i32) {
        let server = self.runner.server_mut();

        let hostname = console.cvar_string("sv_hostname");
        if !hostname.trim().is_empty() {
            server.set_hostname(&hostname);
        }

        let gametype = console.cvar_int("g_gametype");
        if gametype != GT_SINGLE_PLAYER {
            server.set_gametype(gametype);
        }

        server.set_game_limits(
            console.cvar_int("fraglimit"),
            console.cvar_int("timelimit"),
            console.cvar_int("capturelimit"),
        );
        server.set_force_respawn_secs(console.cvar_int("g_forcerespawn"));
        server.set_pmove_params(
            console.cvar_int("pmove_fixed"),
            console.cvar_int("pmove_msec"),
        );
        let chat_policy = if console.cvar_int("bot_nochat") != 0 {
            BotChatPolicy::Muted
        } else {
            BotChatPolicy::Enabled
        };
        let chat_pace = if console.cvar_int("bot_fastchat") != 0 {
            BotChatPace::Fast
        } else {
            BotChatPace::Standard
        };
        server.configure_bot_chat(chat_policy, chat_pace);

        let password = normalize_optional_secret(&console.cvar_string("g_password"));
        server.set_password(password);

        let fs_game = console.cvar_string("fs_game");
        server.set_fs_game(&fs_game);

        if self.host_player_name.is_some() {
            let raw_name = console.cvar_string("name");
            let trimmed = raw_name.trim();
            let effective_name = if trimmed.is_empty() {
                "UnnamedPlayer"
            } else {
                trimmed
            };
            let name_changed = self.host_player_name.as_deref() != Some(effective_name);
            if name_changed || self.last_host_score != host_score {
                let updated = effective_name.to_owned();
                self.host_player_name = Some(updated.clone());
                self.last_host_score = host_score;
                server.set_local_host_player(Some(StatusPlayer {
                    score: host_score,
                    ping: 0,
                    name: updated,
                }));
            }
        }
    }

    /// Drain incoming UDP packets (`getinfo`, `getstatus`, `getchallenge`, `connect`,
    /// client `NetChan` moves) and step server simulation without blocking.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError`] on fatal UDP socket I/O errors.
    pub(crate) fn poll_and_step(
        &mut self,
        now_ms: i32,
        dt_ms: i32,
    ) -> Result<DedicatedTickStats, DedicatedError> {
        self.runner.poll_and_step(now_ms, dt_ms)
    }
}

/// Return `true` if a `map`/`devmap`/`spmap`/`spdevmap` command should open a
/// LAN-discoverable UDP listen server (`MULTIPLAYER -> CREATE`, `SKIRMISH`,
/// console `map`/`devmap`). Single-player campaign commands (`spmap`/`spdevmap`
/// or `g_gametype == GT_SINGLE_PLAYER`) return `false`, matching authentic
/// `SVC_Info` in `code/server/sv_main.c`.
#[must_use]
pub(crate) fn should_start_listen_server(raw_cmd: &str, console: &ConsoleState) -> bool {
    let verb = raw_cmd.split_whitespace().next().unwrap_or("");
    if verb.eq_ignore_ascii_case("spmap") || verb.eq_ignore_ascii_case("spdevmap") {
        return false;
    }
    console.cvar_int("g_gametype") != GT_SINGLE_PLAYER
}

/// Return `true` when `raw_cmd` invokes `devmap` or `spdevmap`.
#[must_use]
pub(crate) fn is_devmap_command(raw_cmd: &str) -> bool {
    let verb = raw_cmd.split_whitespace().next().unwrap_or("");
    verb.eq_ignore_ascii_case("devmap") || verb.eq_ignore_ascii_case("spdevmap")
}

fn parse_net_ip(raw: &str) -> IpAddr {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed == "0.0.0.0" {
        return IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        return IpAddr::V4(Ipv4Addr::LOCALHOST);
    }
    trimmed
        .parse::<IpAddr>()
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

fn normalize_optional_secret(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(test)]
pub(crate) use tests::test_arena_bsp;

#[cfg(test)]
mod tests {
    use std::io;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
    use std::thread;
    use std::time::{Duration, Instant};

    use ioq3_qcommon::msg::UserCmd;
    use ioq3_qcommon::net::MAX_MSGLEN;
    use ioq3_qcommon::q_shared::info_value_for_key;
    use ioq3_server::sv_ccmds::GT_SINGLE_PLAYER;
    use ioq3_server::sv_loopback::CheatPolicy;
    use ioq3_server::sv_main::{format_oob_connect_packet, format_oob_packet};

    use crate::console::ConsoleState;
    use crate::crossplay::{
        CrossPlayProtocol, parse_info_response_packet, parse_status_response_packet,
        scan_lan_servers,
    };
    use crate::net_client::{
        BindScope, ClientUserInfo, NetServerEvent, NetSessionState, ProtocolMode, UdpClientSession,
    };

    use super::{ListenServer, ListenServerConfig, is_devmap_command, should_start_listen_server};

    pub(crate) fn test_arena_bsp() -> Vec<u8> {
        const HEADER_LUMPS: usize = 17;
        const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;
        const LUMP_ENTITIES: usize = 0;
        const LUMP_SHADERS: usize = 1;
        const LUMP_PLANES: usize = 2;
        const LUMP_NODES: usize = 3;
        const LUMP_LEAFS: usize = 4;
        const LUMP_LEAFBRUSHES: usize = 6;
        const LUMP_MODELS: usize = 7;
        const LUMP_BRUSHES: usize = 8;
        const LUMP_BRUSHSIDES: usize = 9;
        const LUMP_VISIBILITY: usize = 16;

        let mut lumps: [Vec<u8>; HEADER_LUMPS] = std::array::from_fn(|_| Vec::new());

        let entities = concat!(
            "{\n",
            "\"classname\" \"worldspawn\"\n",
            "\"message\" \"LAN Test Arena\"\n",
            "}\n",
            "{\n",
            "\"classname\" \"info_player_deathmatch\"\n",
            "\"origin\" \"0 0 64\"\n",
            "\"angle\" \"90\"\n",
            "}\n",
            "{\n",
            "\"classname\" \"info_player_deathmatch\"\n",
            "\"origin\" \"128 0 64\"\n",
            "\"angle\" \"180\"\n",
            "}\n\0",
        );
        lumps[LUMP_ENTITIES].extend_from_slice(entities.as_bytes());

        // Shader 0: solid world floor.
        let mut shader = [0_u8; 72];
        let name = b"textures/base_floor/metal";
        shader[..name.len()].copy_from_slice(name);
        shader[68..72].copy_from_slice(&1_i32.to_le_bytes()); // CONTENTS_SOLID
        lumps[LUMP_SHADERS].extend_from_slice(&shader);

        // Floor brush: [-1024..1024, -1024..1024, -64..0]
        let planes: [([f32; 3], f32); 6] = [
            ([-1.0, 0.0, 0.0], 1024.0),
            ([1.0, 0.0, 0.0], 1024.0),
            ([0.0, -1.0, 0.0], 1024.0),
            ([0.0, 1.0, 0.0], 1024.0),
            ([0.0, 0.0, -1.0], 64.0),
            ([0.0, 0.0, 1.0], 0.0),
        ];
        for (idx, (normal, dist)) in planes.iter().enumerate() {
            for c in normal {
                lumps[LUMP_PLANES].extend_from_slice(&c.to_le_bytes());
            }
            lumps[LUMP_PLANES].extend_from_slice(&dist.to_le_bytes());
            let plane_idx = i32::try_from(idx).expect("plane idx");
            lumps[LUMP_BRUSHSIDES].extend_from_slice(&plane_idx.to_le_bytes());
            lumps[LUMP_BRUSHSIDES].extend_from_slice(&0_i32.to_le_bytes());
        }
        // Brush 0: firstSide=0, numSides=6, shaderNum=0.
        lumps[LUMP_BRUSHES].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_BRUSHES].extend_from_slice(&6_i32.to_le_bytes());
        lumps[LUMP_BRUSHES].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_LEAFBRUSHES].extend_from_slice(&0_i32.to_le_bytes());

        // Single leaf (cluster=0, area=0, mins/maxs, leafbrushes=0..1).
        lumps[LUMP_LEAFS].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_LEAFS].extend_from_slice(&0_i32.to_le_bytes());
        for c in [-1024_i32, -1024, -64, 1024, 1024, 512] {
            lumps[LUMP_LEAFS].extend_from_slice(&c.to_le_bytes());
        }
        for v in [0_i32, 0, 0, 1] {
            lumps[LUMP_LEAFS].extend_from_slice(&v.to_le_bytes());
        }

        // Single node splitting to leaf 0 on both sides.
        lumps[LUMP_NODES].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_NODES].extend_from_slice(&(-1_i32).to_le_bytes());
        lumps[LUMP_NODES].extend_from_slice(&(-1_i32).to_le_bytes());
        for c in [-1024_i32, -1024, -64, 1024, 1024, 512] {
            lumps[LUMP_NODES].extend_from_slice(&c.to_le_bytes());
        }

        // World model 0.
        for c in [-1024.0_f32, -1024.0, -64.0, 1024.0, 1024.0, 512.0] {
            lumps[LUMP_MODELS].extend_from_slice(&c.to_le_bytes());
        }
        for v in [0_i32, 0, 0, 1] {
            lumps[LUMP_MODELS].extend_from_slice(&v.to_le_bytes());
        }

        // Visibility: 1 cluster, 1 byte per cluster, bit 0 visible.
        lumps[LUMP_VISIBILITY].extend_from_slice(&1_i32.to_le_bytes());
        lumps[LUMP_VISIBILITY].extend_from_slice(&1_i32.to_le_bytes());
        lumps[LUMP_VISIBILITY].push(0xff);

        let mut bsp = Vec::with_capacity(HEADER_SIZE + 512);
        bsp.extend_from_slice(b"IBSP");
        bsp.extend_from_slice(&46_i32.to_le_bytes());

        let mut offset = HEADER_SIZE;
        let mut dir = Vec::with_capacity(HEADER_LUMPS * 8);
        for lump in &lumps {
            let off_i32 = i32::try_from(offset).expect("offset fits i32");
            let len_i32 = i32::try_from(lump.len()).expect("len fits i32");
            dir.extend_from_slice(&off_i32.to_le_bytes());
            dir.extend_from_slice(&len_i32.to_le_bytes());
            offset += lump.len();
        }
        bsp.extend_from_slice(&dir);
        for lump in &lumps {
            bsp.extend_from_slice(lump);
        }
        bsp
    }

    fn query_oob_sync(
        server: &mut ListenServer,
        target: SocketAddr,
        request: &str,
    ) -> Option<Vec<u8>> {
        let client = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
            .expect("bind test querier socket");
        client
            .set_read_timeout(Some(Duration::from_millis(40)))
            .expect("set read timeout");
        let pkt = format_oob_packet(request);
        client.send_to(&pkt, target).expect("send OOB query");

        let mut buf = vec![0_u8; MAX_MSGLEN];
        for step in 0..10 {
            let now_ms = 100 + step * 20;
            let _ = server.poll_and_step(now_ms, 20).expect("step server");
            match client.recv_from(&mut buf) {
                Ok((len, _)) => {
                    buf.truncate(len);
                    return Some(buf);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(err) => panic!("unexpected recv error: {err}"),
            }
        }
        None
    }

    #[test]
    fn listen_server_binds_wildcard_and_falls_back_when_base_port_is_occupied() {
        let bsp = test_arena_bsp();
        // Occupy a free port on 0.0.0.0 to simulate vanilla Quake III already holding net_port.
        let blocker = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
            .expect("bind blocker socket");
        let occupied_port = blocker.local_addr().expect("blocker addr").port();

        let cfg = ListenServerConfig {
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            base_port: occupied_port,
            port_fallback_attempts: 10,
            hostname: "Rust LAN Host".to_owned(),
            max_clients: 12,
            gametype: 0,
            ..ListenServerConfig::default()
        };

        let server = ListenServer::start("q3dm17", &bsp, &cfg)
            .expect("listen server should fall back past occupied port");
        let bound = server.bound_addr();
        assert_eq!(
            bound.ip(),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            "listen server must bind 0.0.0.0 so LAN broadcasts reach it"
        );
        assert!(
            bound.port() > occupied_port && bound.port() < occupied_port.saturating_add(10),
            "listen server must probe past occupied port {occupied_port}, got {}",
            bound.port()
        );

        let freed_port = bound.port();
        drop(server);

        // Dropping ListenServer must immediately release the UDP port so rebinding succeeds.
        let rebound = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::UNSPECIFIED,
            freed_port,
        )))
        .expect("port must be freed immediately after listen server disconnect");
        assert_eq!(
            rebound.local_addr().expect("rebound addr").port(),
            freed_port
        );
        drop(blocker);
    }

    #[test]
    fn listen_server_answers_vanilla_q3_getinfo_and_getstatus_with_protocol_68() {
        let bsp = test_arena_bsp();
        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_hostname", "Vanilla Discovery Test");
        console.set_cvar_external("sv_maxclients", "12");
        console.set_cvar_external("g_gametype", "3");
        console.set_cvar_external("fraglimit", "30");
        console.set_cvar_external("timelimit", "15");
        console.set_cvar_external("name", "RangerHost");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0; // ephemeral port for deterministic parallel test runs
        assert_eq!(cfg.allow_cheats, CheatPolicy::Disabled);
        assert!(
            cfg.host_player_name.is_none(),
            "from_console must not register a fake local_host shadow entry"
        );
        let mut server =
            ListenServer::start("q3dm17", &bsp, &cfg).expect("start listen server on q3dm17");
        server.sync_from_client(&console, 0);
        let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        // Connect the local host player over loopback UDP as real client slot 0.
        let mut sim_ms = 100_i32;
        let host_info = ClientUserInfo {
            name: "RangerHost".to_owned(),
            model: "sarge".to_owned(),
            rate: 25_000,
            snaps: 20,
            handicap: 100,
        };
        let mut host_client =
            UdpClientSession::connect_addr(target, host_info, BindScope::LoopbackOnly, sim_ms)
                .expect("connect local host client");
        let (got_gs, got_snap) =
            drive_udp_client_to_active(&mut server, &mut host_client, "q3dm17", &mut sim_ms);
        assert!(got_gs && got_snap, "local host client must enter Active");

        // 1. Vanilla Q3A `CL_LocalServers_f` sends `\xff\xff\xff\xffgetinfo xxx`.
        let info_pkt =
            query_oob_sync(&mut server, target, "getinfo xxx").expect("must answer getinfo");
        let body = std::str::from_utf8(&info_pkt[4..]).expect("UTF-8 infoResponse");
        let (header, info_str) = body.split_once('\n').expect("infoResponse header newline");
        assert_eq!(header, "infoResponse");

        let kv = |key: &[u8]| {
            String::from_utf8(
                info_value_for_key(info_str.as_bytes(), key).expect("valid infostring"),
            )
            .expect("utf8 value")
        };
        assert_eq!(kv(b"challenge"), "xxx");
        assert_eq!(kv(b"gamename"), "Quake3Arena");
        assert_eq!(
            kv(b"protocol"),
            "68",
            "vanilla Q3A 1.32c requires protocol 68"
        );
        assert_eq!(kv(b"hostname"), "Vanilla Discovery Test");
        assert_eq!(kv(b"mapname"), "q3dm17");
        assert_eq!(
            kv(b"clients"),
            "1",
            "real local host slot 0 counts as 1 client"
        );
        assert_eq!(kv(b"g_humanplayers"), "1");
        assert_eq!(kv(b"sv_maxclients"), "12");
        assert_eq!(kv(b"gametype"), "3");
        assert_eq!(kv(b"pure"), "0");

        let parsed_entry =
            parse_info_response_packet(&info_pkt, target, 1).expect("parse infoResponse");
        assert_eq!(parsed_entry.protocol, 68);
        assert_eq!(parsed_entry.hostname, "Vanilla Discovery Test");
        assert_eq!(parsed_entry.mapname, "q3dm17");
        assert_eq!(parsed_entry.clients, 1);
        assert_eq!(parsed_entry.max_clients, 12);
        assert_eq!(parsed_entry.gametype, 3);

        // 2. Vanilla Q3A `getstatus <challenge>` query lists the real slot-0 host.
        let status_pkt = query_oob_sync(&mut server, target, "getstatus lan_st_9")
            .expect("must answer getstatus");
        let parsed_status =
            parse_status_response_packet(&status_pkt, target, 1).expect("parse statusResponse");
        assert_eq!(parsed_status.challenge.as_deref(), Some("lan_st_9"));
        assert_eq!(parsed_status.server.protocol, 68);
        assert_eq!(parsed_status.server.hostname, "Vanilla Discovery Test");
        assert_eq!(parsed_status.server.mapname, "q3dm17");
        assert_eq!(parsed_status.players.len(), 1);
        assert_eq!(parsed_status.players[0].score, 0);
        assert_eq!(parsed_status.players[0].name, "RangerHost");

        // 3. Adding a bot increases client count while keeping human_players at 1.
        assert!(
            server.add_bot("Sarge").is_some(),
            "add bot to listen server"
        );
        let info_pkt2 = query_oob_sync(&mut server, target, "getinfo after_bot")
            .expect("must answer getinfo after add_bot");
        let body2 = std::str::from_utf8(&info_pkt2[4..]).expect("UTF-8 infoResponse");
        let (_, info_str2) = body2.split_once('\n').expect("newline");
        assert_eq!(
            info_value_for_key(info_str2.as_bytes(), b"clients").expect("clients"),
            b"2"
        );
        assert_eq!(
            info_value_for_key(info_str2.as_bytes(), b"g_humanplayers").expect("humanplayers"),
            b"1"
        );
        host_client.disconnect();
    }

    fn drive_udp_client_to_active(
        server: &mut ListenServer,
        client: &mut UdpClientSession,
        expected_map: &str,
        sim_ms: &mut i32,
    ) -> (bool, bool) {
        let mut got_gamestate = false;
        let mut got_snapshot = false;
        for _ in 0..40 {
            *sim_ms = sim_ms.saturating_add(50);
            let _ = server
                .poll_and_step(*sim_ms, 50)
                .expect("step listen server");
            for ev in client.poll(*sim_ms) {
                match ev {
                    NetServerEvent::GamestateReceived { .. } => {
                        assert_eq!(client.server_map_name(), Some(expected_map));
                        got_gamestate = true;
                    }
                    NetServerEvent::SnapshotPacket { .. } => {
                        got_snapshot = true;
                    }
                    NetServerEvent::Disconnected(reason) => {
                        panic!("unexpected disconnect: {reason}");
                    }
                    _ => {}
                }
            }
            if client.state() == NetSessionState::Active {
                let cmd = UserCmd {
                    server_time: *sim_ms,
                    ..UserCmd::default()
                };
                let _ = client.send_usercmds(
                    client.server_id(),
                    client.incoming_sequence(),
                    client.server_command_sequence(),
                    &[cmd],
                    &[],
                );
            }
            if client.state() == NetSessionState::Active && got_gamestate && got_snapshot {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        (got_gamestate, got_snapshot)
    }

    #[test]
    fn lan_scanner_discovers_listen_server_and_vanilla_protocol_68_client_joins() {
        let bsp = test_arena_bsp();
        let cfg = ListenServerConfig {
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            base_port: 0,
            hostname: "Q3A 1.32c Joinable LAN".to_owned(),
            max_clients: 8,
            gametype: 0,
            host_player_name: Some("HostPlayer".to_owned()),
            ..ListenServerConfig::default()
        };
        let mut server =
            ListenServer::start("q3dm1", &bsp, &cfg).expect("start joinable listen server");
        let server_addr =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        let scan_target = server_addr;
        let scanner_handle = thread::spawn(move || scan_lan_servers(&[scan_target], 350));
        let scan_start = Instant::now();
        let mut sim_ms = 100_i32;
        while !scanner_handle.is_finished() && scan_start.elapsed() < Duration::from_secs(2) {
            let _ = server.poll_and_step(sim_ms, 20).expect("step server");
            sim_ms = sim_ms.saturating_add(20);
            thread::sleep(Duration::from_millis(10));
        }
        let discovered = scanner_handle
            .join()
            .expect("scanner thread")
            .expect("scan_lan_servers succeeds");
        assert_eq!(
            discovered.len(),
            1,
            "LAN scanner must discover our hosted game"
        );
        assert_eq!(
            discovered[0].protocol,
            CrossPlayProtocol::Quake3Legacy68.version()
        );
        assert_eq!(discovered[0].hostname, "Q3A 1.32c Joinable LAN");
        assert_eq!(discovered[0].mapname, "q3dm1");
        assert_eq!(discovered[0].clients, 1);

        let userinfo = ClientUserInfo {
            name: "VanillaQ3Player".to_owned(),
            model: "visor".to_owned(),
            rate: 25_000,
            snaps: 20,
            handicap: 100,
        };
        let mut client =
            UdpClientSession::connect_addr(server_addr, userinfo, BindScope::LoopbackOnly, sim_ms)
                .expect("start protocol 68 UDP client");

        let (got_gamestate, got_snapshot) =
            drive_udp_client_to_active(&mut server, &mut client, "q3dm1", &mut sim_ms);

        assert_eq!(
            client.protocol_mode(),
            ProtocolMode::Legacy68,
            "client must negotiate legacy Protocol 68 with listen server"
        );
        assert!(
            got_gamestate,
            "vanilla protocol-68 client must receive SVC_GAMESTATE from listen server"
        );
        assert!(
            got_snapshot,
            "vanilla protocol-68 client must receive live SVC_SNAPSHOTs from listen server"
        );
        assert_eq!(client.state(), NetSessionState::Active);
        assert_eq!(server.active_remote_clients(), 1);

        client.disconnect();
        let _ = server
            .poll_and_step(sim_ms + 50, 50)
            .expect("drain disconnect");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "end-to-end ServerBrowserNet discovery plus raw vanilla 1.32c wire handshake test"
    )]
    fn server_browser_localservers_discovers_listen_server_and_vanilla_132c_raw_handshake_succeeds()
    {
        use ioq3_q3ui::server_browser::ServerBrowserState;

        use crate::server_browser::ServerBrowserNet;

        let bsp = test_arena_bsp();
        let mut console = ConsoleState::new();
        // Simulate `MULTIPLAYER -> CREATE` cvar writes before `wait ; wait ; map q3dm17`.
        console.set_cvar_external("sv_hostname", "LAN Match Room");
        console.set_cvar_external("sv_maxclients", "8");
        console.set_cvar_external("g_gametype", "0");
        console.set_cvar_external("name", "ArenaHost");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server = ListenServer::start("q3dm17", &bsp, &cfg).expect("start listen server");
        let server_addr =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        // Connect real local host client into slot 0 over loopback UDP.
        let mut sim_ms = 200_i32;
        let host_info = ClientUserInfo {
            name: "ArenaHost".to_owned(),
            model: "sarge".to_owned(),
            rate: 25_000,
            snaps: 20,
            handicap: 100,
        };
        let mut host_client =
            UdpClientSession::connect_addr(server_addr, host_info, BindScope::LoopbackOnly, sim_ms)
                .expect("connect local host client");
        let (got_gs, got_snap) =
            drive_udp_client_to_active(&mut server, &mut host_client, "q3dm17", &mut sim_ms);
        assert!(got_gs && got_snap, "local host must be active in slot 0");

        // 1. Discover through our real `ServerBrowserNet` (`CL_LocalServers_f`).
        let mut browser_net = ServerBrowserNet::new();
        let mut browser_state = ServerBrowserState::new();
        browser_net.start_local_servers_on_targets(&mut browser_state, &[server_addr]);

        for _ in 0..20 {
            sim_ms = sim_ms.saturating_add(20);
            let _ = server.poll_and_step(sim_ms, 20).expect("step server");
            let summary = browser_net.poll(&mut browser_state, sim_ms);
            if summary.info_responses > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(
            browser_state.local_servers.len(),
            1,
            "ServerBrowserNet localservers must discover our hosted listen server"
        );
        let entry = &browser_state.local_servers[0];
        assert_eq!(entry.host_name, "LAN Match Room");
        assert_eq!(entry.map_name, "q3dm17");
        assert_eq!(entry.protocol, 68);
        assert_eq!(entry.clients, 1);
        assert_eq!(entry.max_clients, 8);

        // 2. Simulate exact vanilla Quake III 1.32c raw wire handshake:
        //    - `\xff\xff\xff\xffgetchallenge` (zero arguments, exact 1.32c format!)
        //    - Huffman-compressed `connect` with `\protocol\68\challenge\<c>\qport\...\name\...`
        //    - Verify `connectResponse` + initial `SVC_GAMESTATE` packet!
        let vanilla = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
            .expect("bind raw vanilla 1.32c client socket");
        vanilla
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("set read timeout");

        let getchal = format_oob_packet("getchallenge");
        vanilla
            .send_to(&getchal, server_addr)
            .expect("send getchallenge");

        let mut buf = vec![0_u8; MAX_MSGLEN];
        let mut challenge_token: Option<i32> = None;
        for _ in 0..10 {
            sim_ms = sim_ms.saturating_add(20);
            let _ = server.poll_and_step(sim_ms, 20).expect("step server");
            if let Ok((len, _)) = vanilla.recv_from(&mut buf) {
                let text = std::str::from_utf8(&buf[4..len]).expect("UTF-8 challengeResponse");
                if let Some(rest) = text.strip_prefix("challengeResponse ") {
                    challenge_token = rest.split_whitespace().next().and_then(|t| t.parse().ok());
                    break;
                }
            }
        }
        let chal =
            challenge_token.expect("vanilla 1.32c getchallenge must receive challengeResponse");

        let userinfo = format!(
            "\\protocol\\68\\qport\\27965\\challenge\\{chal}\\rate\\25000\\snaps\\20\\name\\Vanilla132c\\model\\sarge"
        );
        let connect_pkt = format_oob_connect_packet(&userinfo);
        vanilla
            .send_to(&connect_pkt, server_addr)
            .expect("send Huffman connect");

        let mut got_connect_response = false;
        let mut got_netchan_gamestate = false;
        for _ in 0..20 {
            sim_ms = sim_ms.saturating_add(20);
            let _ = server.poll_and_step(sim_ms, 20).expect("step server");
            while let Ok((len, _)) = vanilla.recv_from(&mut buf) {
                if buf[..len].starts_with(b"\xff\xff\xff\xffconnectResponse") {
                    got_connect_response = true;
                } else if len >= 4 && !buf[..len].starts_with(&[0xff, 0xff, 0xff, 0xff]) {
                    got_netchan_gamestate = true;
                }
            }
            if got_connect_response && got_netchan_gamestate {
                break;
            }
        }
        assert!(
            got_connect_response,
            "vanilla 1.32c Huffman connect must receive connectResponse"
        );
        assert!(
            got_netchan_gamestate,
            "vanilla 1.32c client must receive NetChan SVC_GAMESTATE packet"
        );
        host_client.disconnect();
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "comprehensive end-to-end two-client listen-server parity test covering spawn physics, CS_PLAYERS, mutual 3D visibility, TAB scores, chat, and combat"
    )]
    fn two_clients_host_mpworld_and_vanilla_q3a_protocol68_see_each_other_move_score_and_frag() {
        use ioq3_cgame::cg_snapshot::{
            CS_PLAYERS, ET_PLAYER, ServerCmdEvent, TR_INTERPOLATE, parse_server_command,
        };
        use ioq3_cgame::cl_parse::ClientMessageParser;
        use ioq3_game::bg_pmove::BUTTON_ATTACK;
        use ioq3_game::bg_public::PMF_TIME_KNOCKBACK;
        use ioq3_renderer::Q3Renderer;
        use ioq3_renderer::gl_state::MockGl;

        use crate::mp_world::{MpFrameEvent, MpWorldClient, MpWorldConfig};

        let bsp = test_arena_bsp();
        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_hostname", "Vanilla Parity Host");
        console.set_cvar_external("sv_maxclients", "8");
        console.set_cvar_external("g_gametype", "0");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server =
            ListenServer::start("q3dm17", &bsp, &cfg).expect("start listen server for two clients");
        let server_addr =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        let mut sim_ms = 500_i32;

        // Client A: Local Rust host using real `MpWorldClient` over loopback UDP.
        let host_session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "RustHost".to_owned(),
                model: "sarge".to_owned(),
                rate: 25_000,
                snaps: 20,
                handicap: 100,
            },
            BindScope::LoopbackOnly,
            sim_ms,
        )
        .expect("connect Client A (RustHost)");
        let mut renderer_a = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut client_a =
            MpWorldClient::new(host_session, MpWorldConfig::default(), &mut renderer_a);

        // Client B: Simulated vanilla Q3A 1.32c Protocol 68 client (`UdpClientSession` + `ClientMessageParser`).
        let mut client_b = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "VanillaQ3".to_owned(),
                model: "visor".to_owned(),
                rate: 25_000,
                snaps: 20,
                handicap: 100,
            },
            BindScope::LoopbackOnly,
            sim_ms,
        )
        .expect("connect Client B (VanillaQ3)");
        let mut parser_b = ClientMessageParser::new();
        let mut b_configstrings: Vec<String> = vec![String::new(); 1024];
        let mut b_server_cmds: Vec<String> = Vec::new();
        let mut b_first_snap_time: Option<i32> = None;
        let mut b_latest_snap = None;

        // Drive BOTH clients through full handshake + first active snapshot (within < 500ms!).
        let mut a_chat_seen = Vec::new();
        let clip_map = ioq3_qcommon::cm_load::ClipMap::load(&bsp).expect("load test ClipMap");
        let step_both = |server: &mut ListenServer,
                         client_a: &mut MpWorldClient,
                         renderer_a: &mut Q3Renderer<MockGl>,
                         client_b: &mut UdpClientSession,
                         parser_b: &mut ClientMessageParser,
                         b_cs: &mut [String],
                         b_cmds: &mut Vec<String>,
                         b_first: &mut Option<i32>,
                         b_snap: &mut Option<ioq3_cgame::cl_parse::ParsedSnapshot>,
                         a_chats: &mut Vec<String>,
                         cmd_a: Option<UserCmd>,
                         cmd_b: Option<UserCmd>,
                         b_reliable: &[(i32, &str)],
                         sim_ms: &mut i32| {
            *sim_ms = sim_ms.saturating_add(50);
            let _ = server
                .poll_and_step(*sim_ms, 50)
                .expect("step listen server");

            let poll_a = client_a.poll_incoming(*sim_ms);
            for ev in poll_a.events {
                if let MpFrameEvent::Chat(text) = ev {
                    a_chats.push(text);
                }
            }
            if client_a.is_ready_to_render_world() {
                let mut noop =
                    |ps: &mut ioq3_qcommon::player_state::PlayerState,
                     cmd: &UserCmd,
                     _cm: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                        ps.command_time = cmd.server_time;
                    };
                let _ = client_a.render_world_predicted(*sim_ms, &clip_map, &mut noop, renderer_a);
            }
            if client_a.state() == NetSessionState::Active {
                let mut ca = cmd_a.unwrap_or_default();
                ca.server_time = *sim_ms;
                let _ = client_a.push_local_usercmd(ca, *sim_ms);
            }
            client_a.flush_outgoing_packet(*sim_ms);

            for ev in client_b.poll(*sim_ms) {
                match ev {
                    NetServerEvent::GamestateReceived {
                        server_message_sequence,
                        raw_payload,
                    }
                    | NetServerEvent::SnapshotPacket {
                        server_message_sequence,
                        raw_payload,
                    } => {
                        if let Ok(outcome) =
                            parser_b.parse_server_message(&raw_payload, server_message_sequence)
                        {
                            if outcome.received_gamestate {
                                for (idx, slot) in b_cs.iter_mut().enumerate() {
                                    if let Some(val) = parser_b.game_state.configstring(idx)
                                        && !val.is_empty()
                                    {
                                        val.clone_into(slot);
                                    }
                                }
                            }
                            for (_seq, text) in outcome.server_commands {
                                if let ServerCmdEvent::ConfigString { index, value } =
                                    parse_server_command(&text)
                                    && let Some(slot) = b_cs.get_mut(index)
                                {
                                    *slot = value;
                                }
                                b_cmds.push(text);
                            }
                            if let Some(snap) = outcome.snapshot {
                                if b_first.is_none() {
                                    *b_first = Some(snap.server_time);
                                }
                                *b_snap = Some(snap);
                            }
                        }
                    }
                    NetServerEvent::Disconnected(reason) => {
                        panic!("Client B disconnected unexpectedly: {reason}");
                    }
                    _ => {}
                }
            }
            if client_b.state() == NetSessionState::Active {
                let mut cb = cmd_b.unwrap_or_default();
                cb.server_time = b_snap
                    .as_ref()
                    .map_or(*sim_ms, |s| s.server_time.saturating_add(50));
                let _ = client_b.send_usercmds(
                    client_b.server_id(),
                    client_b.incoming_sequence(),
                    client_b.server_command_sequence(),
                    &[cb],
                    b_reliable,
                );
            }
            thread::sleep(Duration::from_millis(2));
        };

        for _ in 0..25 {
            step_both(
                &mut server,
                &mut client_a,
                &mut renderer_a,
                &mut client_b,
                &mut parser_b,
                &mut b_configstrings,
                &mut b_server_cmds,
                &mut b_first_snap_time,
                &mut b_latest_snap,
                &mut a_chat_seen,
                None,
                None,
                &[],
                &mut sim_ms,
            );
            if client_a.is_ready_to_render_world() && b_latest_snap.is_some() {
                break;
            }
        }

        assert!(
            client_a.is_ready_to_render_world(),
            "Client A (local host MpWorldClient) must reach active snapshot"
        );
        assert_eq!(client_b.protocol_mode(), ProtocolMode::Legacy68);
        let first_snap_b = b_latest_snap
            .clone()
            .expect("Client B (vanilla Q3A Protocol 68) must receive first snapshot immediately");

        // 1. Verify first-snapshot physics parity (NO 5-second floor sliding!).
        assert!(
            (first_snap_b.server_time - first_snap_b.ps.command_time).abs() <= 200,
            "first snapshot ps.command_time ({}) must match snap.server_time ({})",
            first_snap_b.ps.command_time,
            first_snap_b.server_time
        );
        assert_eq!(first_snap_b.ps.gravity, 800, "gravity must be 800");
        assert_eq!(first_snap_b.ps.speed, 320, "speed must be 320");
        assert_eq!(
            first_snap_b.ps.pm_flags & PMF_TIME_KNOCKBACK,
            0,
            "PMF_TIME_KNOCKBACK must NEVER be stuck on spawn (causes zero ground friction!)"
        );
        assert_eq!(first_snap_b.ps.pm_time, 0, "pm_time must be 0 on spawn");

        // 2. Verify BOTH clients have CS_PLAYERS + 0 and CS_PLAYERS + 1 populated!
        let a_cs0 = client_a.cgame().configstrings.get(CS_PLAYERS).unwrap_or("");
        let a_cs1 = client_a
            .cgame()
            .configstrings
            .get(CS_PLAYERS + 1)
            .unwrap_or("");
        assert!(
            a_cs0.contains("n\\RustHost\\t\\0\\model\\"),
            "Client A must see CS_PLAYERS+0 for RustHost, got {a_cs0:?}"
        );
        assert!(
            a_cs1.contains("n\\VanillaQ3\\t\\0\\model\\"),
            "Client A must see CS_PLAYERS+1 for VanillaQ3, got {a_cs1:?}"
        );
        assert!(
            b_configstrings[CS_PLAYERS].contains("n\\RustHost\\t\\0\\model\\"),
            "Client B must see CS_PLAYERS+0 for RustHost, got {:?}",
            b_configstrings[CS_PLAYERS]
        );
        assert!(
            b_configstrings[CS_PLAYERS + 1].contains("n\\VanillaQ3\\t\\0\\model\\"),
            "Client B must see CS_PLAYERS+1 for VanillaQ3, got {:?}",
            b_configstrings[CS_PLAYERS + 1]
        );

        // 3. Walk both players forward and verify immediate controlled movement, friction stop,
        //    AND mutual ET_PLAYER EntityState visibility with live updated origins!
        let a_start = client_a.current_player_state().expect("Client A ps").origin;
        let b_start = first_snap_b.ps.origin;

        let forward_cmd = UserCmd {
            forward_move: 127,
            ..UserCmd::default()
        };
        for _ in 0..12 {
            step_both(
                &mut server,
                &mut client_a,
                &mut renderer_a,
                &mut client_b,
                &mut parser_b,
                &mut b_configstrings,
                &mut b_server_cmds,
                &mut b_first_snap_time,
                &mut b_latest_snap,
                &mut a_chat_seen,
                Some(forward_cmd),
                Some(forward_cmd),
                &[],
                &mut sim_ms,
            );
        }

        // Release keys and step 12 ticks: ground friction must stop both players cleanly (no ice slide!).
        for _ in 0..12 {
            step_both(
                &mut server,
                &mut client_a,
                &mut renderer_a,
                &mut client_b,
                &mut parser_b,
                &mut b_configstrings,
                &mut b_server_cmds,
                &mut b_first_snap_time,
                &mut b_latest_snap,
                &mut a_chat_seen,
                None,
                None,
                &[],
                &mut sim_ms,
            );
        }

        let a_snap = client_a
            .parser()
            .latest_snapshot()
            .expect("Client A latest snapshot");
        let b_snap = b_latest_snap.as_ref().expect("Client B latest snapshot");

        let a_disp = (a_snap.ps.origin[0] - a_start[0]).hypot(a_snap.ps.origin[1] - a_start[1]);
        let b_disp = (b_snap.ps.origin[0] - b_start[0]).hypot(b_snap.ps.origin[1] - b_start[1]);
        assert!(
            a_disp > 30.0 && a_disp < 500.0,
            "Client A must move cleanly without runaway sliding (disp={a_disp:.1})"
        );
        assert!(
            b_disp > 30.0 && b_disp < 500.0,
            "Client B must move cleanly without runaway sliding (disp={b_disp:.1})"
        );
        let b_horiz_speed = b_snap.ps.velocity[0].hypot(b_snap.ps.velocity[1]);
        assert!(
            b_horiz_speed < 5.0,
            "Client B must decelerate cleanly to rest via ground friction (speed={b_horiz_speed:.1})"
        );

        let b_seen_by_a = a_snap
            .entities
            .iter()
            .find(|e| e.number == 1 && e.e_type == ET_PLAYER)
            .expect("Client A snapshot MUST contain Client B as ET_PLAYER");
        assert_eq!(b_seen_by_a.client_num, 1);
        assert_eq!(b_seen_by_a.pos.tr_type, TR_INTERPOLATE);
        assert_eq!(b_seen_by_a.apos.tr_type, TR_INTERPOLATE);
        assert_ne!(
            b_seen_by_a.solid, 0,
            "ET_PLAYER must carry encoded solid bbox"
        );
        let b_track_err = (b_seen_by_a.pos.tr_base[0] - b_snap.ps.origin[0])
            .hypot(b_seen_by_a.pos.tr_base[1] - b_snap.ps.origin[1]);
        assert!(
            b_track_err < 16.0,
            "Client A must see Client B's live moved origin (err={b_track_err:.1})"
        );

        let a_seen_by_b = b_snap
            .entities
            .iter()
            .find(|e| e.number == 0 && e.e_type == ET_PLAYER)
            .expect("Client B snapshot MUST contain Client A as ET_PLAYER");
        assert_eq!(a_seen_by_b.client_num, 0);
        assert_eq!(a_seen_by_b.pos.tr_type, TR_INTERPOLATE);
        assert_eq!(a_seen_by_b.apos.tr_type, TR_INTERPOLATE);
        assert_ne!(a_seen_by_b.solid, 0);
        let a_track_err = (a_seen_by_b.pos.tr_base[0] - a_snap.ps.origin[0])
            .hypot(a_seen_by_b.pos.tr_base[1] - a_snap.ps.origin[1]);
        assert!(
            a_track_err < 16.0,
            "Client B must see Client A's live moved origin (err={a_track_err:.1})"
        );

        // 4. Both clients request `score` + send chat (`say`) -> verify authentic 14-field `scores 2 ...`!
        client_a.send_reliable_command("score");
        let b_req: [(i32, &str); 2] = [(1, "score"), (2, "say \"hello from vanilla\"")];
        for tick in 0..8 {
            let rel: &[(i32, &str)] = if tick == 0 { &b_req } else { &[] };
            step_both(
                &mut server,
                &mut client_a,
                &mut renderer_a,
                &mut client_b,
                &mut parser_b,
                &mut b_configstrings,
                &mut b_server_cmds,
                &mut b_first_snap_time,
                &mut b_latest_snap,
                &mut a_chat_seen,
                None,
                None,
                rel,
                &mut sim_ms,
            );
        }

        // Verify Client B received authentic 14-field `scores 2 ...` parsing cleanly via `parse_server_command`.
        let b_scores_event = b_server_cmds
            .iter()
            .rev()
            .find_map(|cmd| match parse_server_command(cmd) {
                ev @ ServerCmdEvent::Scores { .. } => Some(ev),
                _ => None,
            })
            .expect("Client B must receive authentic `scores` command in response to `score`");
        let ServerCmdEvent::Scores {
            num_scores, rows, ..
        } = b_scores_event
        else {
            unreachable!();
        };
        assert_eq!(
            num_scores, 2,
            "scoreboard must list BOTH players (client 0 & 1)"
        );
        assert_eq!(rows.len(), 2);
        let row_clients: Vec<i32> = rows.iter().map(|r| r.client).collect();
        assert!(
            row_clients.contains(&0) && row_clients.contains(&1),
            "scores rows must contain both client 0 and client 1, got {row_clients:?}"
        );
        assert!(
            a_chat_seen
                .iter()
                .any(|c| c.contains("VanillaQ3") && c.contains("hello from vanilla")),
            "Client A must receive Client B's chat message, got {a_chat_seen:?}"
        );
        assert_eq!(
            client_a.cgame().scoreboard.entries.len(),
            2,
            "Client A MpWorldClient scoreboard must list BOTH host and vanilla Q3A player"
        );

        // 5. Place Client A directly facing Client B at close range and fire until Client A frags Client B!
        {
            let game = server.runner.server_mut().game_mut();
            if let Some(ps0) = game.player_state_mut(0) {
                ps0.origin = [0.0, 0.0, 24.0];
                ps0.velocity = [0.0; 3];
                ps0.delta_angles = [0; 3];
                ps0.viewangles = [0.0, 0.0, 0.0];
                ps0.stats[0] = 100;
            }
            if let Some(ps1) = game.player_state_mut(1) {
                ps1.origin = [64.0, 0.0, 24.0];
                ps1.velocity = [0.0; 3];
                ps1.stats[0] = 20;
            }
        }
        let fire_cmd = UserCmd {
            buttons: BUTTON_ATTACK,
            weapon: 2, // WP_MACHINEGUN
            ..UserCmd::default()
        };
        for _ in 0..12 {
            step_both(
                &mut server,
                &mut client_a,
                &mut renderer_a,
                &mut client_b,
                &mut parser_b,
                &mut b_configstrings,
                &mut b_server_cmds,
                &mut b_first_snap_time,
                &mut b_latest_snap,
                &mut a_chat_seen,
                Some(fire_cmd),
                None,
                &[],
                &mut sim_ms,
            );
            if server.runner.server().game().client_frags(0) >= 1 {
                break;
            }
        }
        assert!(
            server.runner.server().game().client_frags(0) >= 1,
            "Client A must be able to shoot and frag Client B"
        );

        // Re-request `score` from Client B and verify updated frag score!
        b_server_cmds.clear();
        let score_only: [(i32, &str); 1] = [(3, "score")];
        for tick in 0..6 {
            let rel: &[(i32, &str)] = if tick == 0 { &score_only } else { &[] };
            step_both(
                &mut server,
                &mut client_a,
                &mut renderer_a,
                &mut client_b,
                &mut parser_b,
                &mut b_configstrings,
                &mut b_server_cmds,
                &mut b_first_snap_time,
                &mut b_latest_snap,
                &mut a_chat_seen,
                None,
                None,
                rel,
                &mut sim_ms,
            );
        }
        let updated_scores = b_server_cmds
            .iter()
            .rev()
            .find_map(|cmd| match parse_server_command(cmd) {
                ServerCmdEvent::Scores { rows, .. } => Some(rows),
                _ => None,
            })
            .expect("Client B must receive updated `scores` after frag");
        let host_row = updated_scores
            .iter()
            .find(|r| r.client == 0)
            .expect("client 0 row");
        assert!(
            host_row.score >= 1,
            "updated scoreboard must reflect Client A's frag (score={})",
            host_row.score
        );

        client_a.disconnect();
        client_b.disconnect();
    }

    #[test]
    fn single_player_campaign_commands_suppress_lan_listen_server() {
        let mut console = ConsoleState::new();
        assert!(should_start_listen_server("map q3dm17", &console));
        assert!(should_start_listen_server("devmap q3dm1", &console));
        assert!(!should_start_listen_server("spmap q3dm1", &console));
        assert!(!should_start_listen_server("spdevmap q3dm1", &console));
        assert!(is_devmap_command("devmap q3dm1"));
        assert!(!is_devmap_command("map q3dm1"));

        console.set_cvar_external("g_gametype", &GT_SINGLE_PLAYER.to_string());
        assert!(
            !should_start_listen_server("map q3dm1", &console),
            "GT_SINGLE_PLAYER must not advertise on LAN"
        );
    }

    fn test_bhop_arena_bsp() -> Vec<u8> {
        const HEADER_LUMPS: usize = 17;
        const HEADER_SIZE: usize = 8 + HEADER_LUMPS * 8;
        const LUMP_ENTITIES: usize = 0;
        const LUMP_SHADERS: usize = 1;
        const LUMP_PLANES: usize = 2;
        const LUMP_NODES: usize = 3;
        const LUMP_LEAFS: usize = 4;
        const LUMP_LEAFBRUSHES: usize = 6;
        const LUMP_MODELS: usize = 7;
        const LUMP_BRUSHES: usize = 8;
        const LUMP_BRUSHSIDES: usize = 9;
        const LUMP_VISIBILITY: usize = 16;

        let mut lumps: [Vec<u8>; HEADER_LUMPS] = std::array::from_fn(|_| Vec::new());

        let entities = concat!(
            "{\n",
            "\"classname\" \"worldspawn\"\n",
            "\"message\" \"Bhop Physics Arena\"\n",
            "}\n",
            "{\n",
            "\"classname\" \"info_player_deathmatch\"\n",
            "\"origin\" \"0 0 24\"\n",
            "\"angle\" \"0\"\n",
            "}\n\0",
        );
        lumps[LUMP_ENTITIES].extend_from_slice(entities.as_bytes());

        let mut shader = [0_u8; 72];
        let name = b"textures/base_floor/metal";
        shader[..name.len()].copy_from_slice(name);
        shader[68..72].copy_from_slice(&1_i32.to_le_bytes()); // CONTENTS_SOLID
        lumps[LUMP_SHADERS].extend_from_slice(&shader);

        // Huge flat floor brush: [-16384..16384, -16384..16384, -64..0]
        let planes: [([f32; 3], f32); 6] = [
            ([-1.0, 0.0, 0.0], 16384.0),
            ([1.0, 0.0, 0.0], 16384.0),
            ([0.0, -1.0, 0.0], 16384.0),
            ([0.0, 1.0, 0.0], 16384.0),
            ([0.0, 0.0, -1.0], 64.0),
            ([0.0, 0.0, 1.0], 0.0),
        ];
        for (idx, (normal, dist)) in planes.iter().enumerate() {
            for c in normal {
                lumps[LUMP_PLANES].extend_from_slice(&c.to_le_bytes());
            }
            lumps[LUMP_PLANES].extend_from_slice(&dist.to_le_bytes());
            let plane_idx = i32::try_from(idx).expect("plane idx");
            lumps[LUMP_BRUSHSIDES].extend_from_slice(&plane_idx.to_le_bytes());
            lumps[LUMP_BRUSHSIDES].extend_from_slice(&0_i32.to_le_bytes());
        }
        lumps[LUMP_BRUSHES].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_BRUSHES].extend_from_slice(&6_i32.to_le_bytes());
        lumps[LUMP_BRUSHES].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_LEAFBRUSHES].extend_from_slice(&0_i32.to_le_bytes());

        lumps[LUMP_LEAFS].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_LEAFS].extend_from_slice(&0_i32.to_le_bytes());
        for c in [-16384_i32, -16384, -64, 16384, 16384, 1024] {
            lumps[LUMP_LEAFS].extend_from_slice(&c.to_le_bytes());
        }
        for v in [0_i32, 0, 0, 1] {
            lumps[LUMP_LEAFS].extend_from_slice(&v.to_le_bytes());
        }

        lumps[LUMP_NODES].extend_from_slice(&0_i32.to_le_bytes());
        lumps[LUMP_NODES].extend_from_slice(&(-1_i32).to_le_bytes());
        lumps[LUMP_NODES].extend_from_slice(&(-1_i32).to_le_bytes());
        for c in [-16384_i32, -16384, -64, 16384, 16384, 1024] {
            lumps[LUMP_NODES].extend_from_slice(&c.to_le_bytes());
        }

        for c in [-16384.0_f32, -16384.0, -64.0, 16384.0, 16384.0, 1024.0] {
            lumps[LUMP_MODELS].extend_from_slice(&c.to_le_bytes());
        }
        for v in [0_i32, 0, 0, 1] {
            lumps[LUMP_MODELS].extend_from_slice(&v.to_le_bytes());
        }

        lumps[LUMP_VISIBILITY].extend_from_slice(&1_i32.to_le_bytes());
        lumps[LUMP_VISIBILITY].extend_from_slice(&1_i32.to_le_bytes());
        lumps[LUMP_VISIBILITY].push(0xff);

        let mut bsp = Vec::with_capacity(HEADER_SIZE + 512);
        bsp.extend_from_slice(b"IBSP");
        bsp.extend_from_slice(&46_i32.to_le_bytes());

        let mut offset = HEADER_SIZE;
        let mut dir = Vec::with_capacity(HEADER_LUMPS * 8);
        for lump in &lumps {
            let off_i32 = i32::try_from(offset).expect("offset fits i32");
            let len_i32 = i32::try_from(lump.len()).expect("len fits i32");
            dir.extend_from_slice(&off_i32.to_le_bytes());
            dir.extend_from_slice(&len_i32.to_le_bytes());
            offset += lump.len();
        }
        bsp.extend_from_slice(&dir);
        for lump in &lumps {
            bsp.extend_from_slice(lump);
        }
        bsp
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "reproduces and verifies 125 FPS strafe-jump bhop parity between offline pmove and live ListenServer + MpWorldClient"
    )]
    fn listen_server_mpworld_strafe_jump_bhop_parity_125fps() {
        use ioq3_cgame::cg_runtime::PredictionMode;
        use ioq3_cgame::cl_input::angle_to_short;
        use ioq3_game::bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove};
        use ioq3_game::bg_public::{MASK_PLAYERSOLID, PM_NORMAL, Pmove};
        use ioq3_qcommon::cm_load::ClipMap;
        use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
        use ioq3_qcommon::player_state::PlayerState;
        use ioq3_renderer::Q3Renderer;
        use ioq3_renderer::gl_state::MockGl;
        use ioq3_server::sv_native_game::ServerGameBackend;

        use crate::mp_world::{MpNetCvars, MpWorldClient, MpWorldConfig};

        struct TestClipHost<'a> {
            clip: &'a ClipMap,
        }
        impl PmoveHost for TestClipHost<'_> {
            fn trace(
                &mut self,
                start: [f32; 3],
                end: [f32; 3],
                mins: [f32; 3],
                maxs: [f32; 3],
                _pass: i32,
                mask: i32,
            ) -> (TraceResult, i32) {
                let tr = box_trace(self.clip, start, end, mins, maxs, 0, mask, false);
                let ent = if tr.fraction < 1.0 || tr.startsolid || tr.allsolid {
                    ENTITYNUM_WORLD
                } else {
                    ENTITYNUM_NONE
                };
                (tr, ent)
            }
            fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
                self.clip.point_contents(point, 0)
            }
        }

        /// Compute optimal Q3A strafe-jump yaw for `W + D` (side = -1) or `W + A` (side = +1)
        /// given current horizontal velocity.
        fn optimal_strafe_yaw(vel: [f32; 3], side: f32) -> f32 {
            let speed = vel[0].hypot(vel[1]);
            if speed < 50.0 {
                return 0.0;
            }
            let vel_angle = vel[1].atan2(vel[0]);
            // Wish vector in local coords for W+D (right=127) is -45 deg from view yaw;
            // for W+A (right=-127) is +45 deg from view yaw.
            // Optimal Q3A air acceleration angle between wishdir and velocity is
            // acos((wishspeed - accel_add) / speed), slightly past cos_theta = 320 / speed.
            let target_cos = ((320.0_f32 - 320.0_f32 * 0.008_f32) / speed).clamp(-0.99, 0.99);
            let opt_angle = target_cos.acos() + 0.02_f32;
            // wishdir angle = yaw + side * 45 deg. We want wishdir_angle = vel_angle + side * opt_angle
            // => yaw = vel_angle + side * (opt_angle - 45 deg).
            let yaw_rad = vel_angle + side * (opt_angle - std::f32::consts::FRAC_PI_4);
            yaw_rad.to_degrees()
        }

        let bsp = test_bhop_arena_bsp();
        let clip_map = ClipMap::load(&bsp).expect("load bhop ClipMap");

        // 1. Offline pmove baseline at 125 FPS (dt = 8ms) across 5 strafe-jumps.
        let dt_ms = 8_i32;
        let mut offline_pm = Pmove {
            ps: PlayerState {
                origin: [0.0, 0.0, 24.0],
                gravity: 800,
                speed: 320,
                viewheight: 26,
                pm_type: PM_NORMAL,
                ground_entity_num: ENTITYNUM_WORLD,
                command_time: 1000,
                stats: [100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..PlayerState::default()
            },
            tracemask: MASK_PLAYERSOLID,
            ..Pmove::default()
        };
        let mut offline_time = 1000_i32;
        let mut offline_jumps = 0_u32;
        let mut offline_was_grounded = true;
        let mut offline_side = -1.0_f32;
        let mut offline_jump_speeds = Vec::new();
        for frame in 0..500_i32 {
            offline_time += dt_ms;
            let grounded = offline_pm.ps.ground_entity_num != ENTITYNUM_NONE;
            if grounded && !offline_was_grounded {
                offline_side = -offline_side;
            }
            let speed = offline_pm.ps.velocity[0].hypot(offline_pm.ps.velocity[1]);
            // Run forward for 20 frames (160ms) to reach ~320 u/s, then bhop!
            let want_jump = frame >= 20 && grounded;
            let yaw = if frame < 20 {
                0.0
            } else {
                optimal_strafe_yaw(offline_pm.ps.velocity, offline_side)
            };
            offline_pm.cmd = UserCmd {
                server_time: offline_time,
                angles: [0, angle_to_short(yaw), 0],
                forward_move: 127,
                right_move: if frame < 20 {
                    0
                } else if offline_side < 0.0 {
                    127
                } else {
                    -127
                },
                up_move: if want_jump { 127 } else { 0 },
                ..UserCmd::default()
            };
            let prev_g = offline_pm.ps.ground_entity_num;
            pmove(&mut offline_pm, &mut TestClipHost { clip: &clip_map });
            if prev_g != ENTITYNUM_NONE && offline_pm.ps.ground_entity_num == ENTITYNUM_NONE {
                offline_jumps += 1;
                offline_jump_speeds.push((offline_jumps, speed));
                if offline_jumps >= 6 {
                    break;
                }
            }
            offline_was_grounded = grounded;
        }
        let offline_final_speed = offline_pm.ps.velocity[0].hypot(offline_pm.ps.velocity[1]);
        assert!(
            offline_final_speed > 500.0,
            "offline pmove baseline must accelerate >500 u/s, got {offline_final_speed:.1}"
        );

        // 2. Live loopback ListenServer + MpWorldClient at 125 FPS (dt = 8ms, cl_maxpackets = 125, sv_fps = 20).
        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_hostname", "Bhop Parity Host");
        console.set_cvar_external("sv_maxclients", "8");
        console.set_cvar_external("g_gametype", "0");
        console.set_cvar_external("sv_fps", "20");
        console.set_cvar_external("pmove_fixed", "0");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server =
            ListenServer::start("bhop_arena", &bsp, &cfg).expect("start bhop listen server");
        let server_addr =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        let mut sim_ms = 500_i32;
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "BhopPlayer".to_owned(),
                model: "sarge".to_owned(),
                rate: 25_000,
                snaps: 20,
                handicap: 100,
            },
            BindScope::LoopbackOnly,
            sim_ms,
        )
        .expect("connect bhop host client");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        mp.set_net_cvars(MpNetCvars {
            max_packets: 125,
            packet_dup: 1,
            time_nudge_ms: 0,
            error_decay_ms: 100,
            prediction_mode: PredictionMode::Enabled,
        });

        // Fast-pump handshake just like `start_and_connect_listen_server`.
        for step in 0..32_i32 {
            let step_dt = if step == 0 { 20 } else { 10 };
            sim_ms += step_dt;
            let _ = server.poll_and_step(sim_ms, step_dt).expect("handshake sv");
            let _ = mp.poll_incoming(sim_ms);
            if mp.state() == NetSessionState::Active && !mp.is_ready_to_render_world() {
                let _ = mp.push_local_usercmd(UserCmd::default(), sim_ms);
            }
            mp.flush_outgoing_packet(sim_ms);
            if mp.is_ready_to_render_world() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            mp.is_ready_to_render_world(),
            "mp client must become active"
        );

        let mut live_jumps = 0_u32;
        let mut live_was_grounded = true;
        let mut live_side = -1.0_f32;
        let mut live_pred_jump_speeds = Vec::new();
        let mut live_sv_jump_speeds = Vec::new();
        let mut repeated_cmd_times = 0_u32;
        let mut sv_executed_steps = 0_u32;
        let mut total_client_frames = 0_u32;
        let mut max_sv_cmd_jump = 0_i32;
        let mut prev_client_cmd_time = i32::MIN;
        let mut prev_sv_cmd_time = server
            .runner
            .server()
            .game()
            .player_state(0)
            .map_or(0, |ps| ps.command_time);
        let mut max_vel_err = 0.0_f32;

        for frame in 0..600_i32 {
            sim_ms += dt_ms;
            total_client_frames += 1;

            // Exact `platform.rs` frame order:
            let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv tick");
            let _ = mp.poll_incoming(sim_ms);

            // Inspect predicted state to choose strafe direction + jump on landing (like human eyes).
            let cur_ps = mp
                .cgame()
                .last_predicted_ps
                .or_else(|| mp.current_player_state().copied())
                .expect("player state");
            let grounded = cur_ps.ground_entity_num != ENTITYNUM_NONE;
            if grounded && !live_was_grounded {
                live_side = -live_side;
            }
            let want_jump = frame >= 20 && grounded;
            let yaw = if frame < 20 {
                0.0
            } else {
                optimal_strafe_yaw(cur_ps.velocity, live_side)
            };
            let cmd = UserCmd {
                server_time: 0,
                angles: [0, angle_to_short(yaw), 0],
                forward_move: 127,
                right_move: if frame < 20 {
                    0
                } else if live_side < 0.0 {
                    127
                } else {
                    -127
                },
                up_move: if want_jump { 127 } else { 0 },
                ..UserCmd::default()
            };
            let stamped = mp.push_local_usercmd(cmd, sim_ms);
            if stamped.server_time == prev_client_cmd_time {
                repeated_cmd_times += 1;
            }
            prev_client_cmd_time = stamped.server_time;

            mp.flush_outgoing_packet(sim_ms);
            let _ = server.poll_and_step(sim_ms, 0).expect("sv immediate poll");

            let sv_ps = server
                .runner
                .server()
                .game()
                .player_state(0)
                .copied()
                .expect("sv ps");
            let sv_step = sv_ps.command_time - prev_sv_cmd_time;
            if sv_step > 0 {
                sv_executed_steps += 1;
            }
            if sv_step > max_sv_cmd_jump {
                max_sv_cmd_jump = sv_step;
            }
            prev_sv_cmd_time = sv_ps.command_time;

            let mut predictor = |ps: &mut PlayerState, cmd: &UserCmd, clip: Option<&ClipMap>| {
                if let Some(cm) = clip {
                    let mut pm = Pmove {
                        ps: *ps,
                        cmd: *cmd,
                        tracemask: MASK_PLAYERSOLID,
                        ..Pmove::default()
                    };
                    pmove(&mut pm, &mut TestClipHost { clip: cm });
                    *ps = pm.ps;
                }
            };
            let _ = mp.render_world_predicted(sim_ms, &clip_map, &mut predictor, &mut renderer);

            let pred_ps = mp
                .cgame()
                .last_predicted_ps
                .expect("predicted ps after render");
            let pred_speed = pred_ps.velocity[0].hypot(pred_ps.velocity[1]);
            let sv_speed = sv_ps.velocity[0].hypot(sv_ps.velocity[1]);
            if sv_ps.command_time == pred_ps.command_time {
                let vel_err = (pred_ps.velocity[0] - sv_ps.velocity[0])
                    .hypot(pred_ps.velocity[1] - sv_ps.velocity[1]);
                max_vel_err = max_vel_err.max(vel_err);
            }

            if live_was_grounded && pred_ps.ground_entity_num == ENTITYNUM_NONE {
                live_jumps += 1;
                live_pred_jump_speeds.push((live_jumps, frame, pred_speed));
                live_sv_jump_speeds.push((live_jumps, frame, sv_speed));
                if live_jumps >= 6 {
                    break;
                }
            }
            live_was_grounded = pred_ps.ground_entity_num != ENTITYNUM_NONE;
        }

        let final_sv_ps = server
            .runner
            .server()
            .game()
            .player_state(0)
            .copied()
            .expect("final sv ps");
        let final_pred_ps = mp.cgame().last_predicted_ps.expect("final pred ps");
        let final_sv_speed = final_sv_ps.velocity[0].hypot(final_sv_ps.velocity[1]);
        let final_pred_speed = final_pred_ps.velocity[0].hypot(final_pred_ps.velocity[1]);

        mp.disconnect();

        assert_eq!(live_jumps, 6, "must complete 5 full strafe-jump cycles");
        assert!(
            live_sv_jump_speeds
                .windows(2)
                .all(|w| w[1].2 > w[0].2 + 40.0),
            "every strafe-jump must accelerate cleanly: sv={live_sv_jump_speeds:?}, offline={offline_jump_speeds:?}"
        );
        assert!(
            final_sv_speed > 500.0,
            "live ListenServer authoritative speed must accelerate >500 u/s across 5 strafe-jumps, got {final_sv_speed:.1}"
        );
        assert!(
            final_pred_speed > 500.0,
            "live MpWorldClient predicted speed must accelerate >500 u/s across 5 strafe-jumps, got {final_pred_speed:.1}"
        );
        assert!(
            (final_sv_speed - final_pred_speed).abs() < 1.0 && max_vel_err < 1.0,
            "client-predicted and server-authoritative velocity must match (sv={final_sv_speed:.2}, pred={final_pred_speed:.2}, max_err={max_vel_err:.2})"
        );
        assert_eq!(
            repeated_cmd_times, 0,
            "125 FPS strafe-jumping must not stall/overwrite cl.serverTime"
        );
        assert_eq!(
            sv_executed_steps, total_client_frames,
            "server must execute every single 125 FPS usercmd immediately with zero dropped commands"
        );
        assert!(
            max_sv_cmd_jump <= 12,
            "server must not execute spurious 50ms friction spikes (max_sv_cmd_jump={max_sv_cmd_jump})"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "verifies 250 FPS (4ms) zero-stall strafe-jumping and zero-drop mid-match respawn command_time continuity"
    )]
    fn listen_server_mpworld_strafe_jump_250fps_and_respawn_zero_friction_spikes() {
        use ioq3_cgame::cg_runtime::PredictionMode;
        use ioq3_cgame::cl_input::angle_to_short;
        use ioq3_game::bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove};
        use ioq3_game::bg_public::{MASK_PLAYERSOLID, Pmove};
        use ioq3_qcommon::cm_load::ClipMap;
        use ioq3_qcommon::cm_trace::{TraceResult, box_trace};
        use ioq3_qcommon::player_state::PlayerState;
        use ioq3_renderer::Q3Renderer;
        use ioq3_renderer::gl_state::MockGl;
        use ioq3_server::sv_native_game::ServerGameBackend;

        use crate::mp_world::{MpNetCvars, MpWorldClient, MpWorldConfig};

        struct TestClipHost<'a> {
            clip: &'a ClipMap,
        }
        impl PmoveHost for TestClipHost<'_> {
            fn trace(
                &mut self,
                start: [f32; 3],
                end: [f32; 3],
                mins: [f32; 3],
                maxs: [f32; 3],
                _pass: i32,
                mask: i32,
            ) -> (TraceResult, i32) {
                let tr = box_trace(self.clip, start, end, mins, maxs, 0, mask, false);
                let ent = if tr.fraction < 1.0 || tr.startsolid || tr.allsolid {
                    ENTITYNUM_WORLD
                } else {
                    ENTITYNUM_NONE
                };
                (tr, ent)
            }
            fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
                self.clip.point_contents(point, 0)
            }
        }

        fn optimal_strafe_yaw_4ms(vel: [f32; 3], side: f32) -> f32 {
            let speed = vel[0].hypot(vel[1]);
            if speed < 50.0 {
                return 0.0;
            }
            let vel_angle = vel[1].atan2(vel[0]);
            let target_cos = ((320.0_f32 - 320.0_f32 * 0.004_f32) / speed).clamp(-0.99, 0.99);
            let opt_angle = target_cos.acos() + 0.02_f32;
            (vel_angle + side * (opt_angle - std::f32::consts::FRAC_PI_4)).to_degrees()
        }

        let bsp = test_bhop_arena_bsp();
        let clip_map = ClipMap::load(&bsp).expect("load bhop ClipMap");
        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_fps", "20");
        console.set_cvar_external("pmove_fixed", "0");
        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server = ListenServer::start("bhop_250", &bsp, &cfg).expect("start 250fps server");
        let server_addr =
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));

        let mut sim_ms = 500_i32;
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "Fast250".to_owned(),
                model: "sarge".to_owned(),
                rate: 25_000,
                snaps: 20,
                handicap: 100,
            },
            BindScope::LoopbackOnly,
            sim_ms,
        )
        .expect("connect 250fps host client");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        mp.set_net_cvars(MpNetCvars {
            max_packets: 125,
            packet_dup: 1,
            time_nudge_ms: 0,
            error_decay_ms: 100,
            prediction_mode: PredictionMode::Enabled,
        });

        for step in 0..32_i32 {
            let step_dt = if step == 0 { 20 } else { 10 };
            sim_ms += step_dt;
            let _ = server.poll_and_step(sim_ms, step_dt).expect("handshake");
            let _ = mp.poll_incoming(sim_ms);
            if mp.state() == NetSessionState::Active && !mp.is_ready_to_render_world() {
                let _ = mp.push_local_usercmd(UserCmd::default(), sim_ms);
            }
            mp.flush_outgoing_packet(sim_ms);
            if mp.is_ready_to_render_world() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(mp.is_ready_to_render_world());

        let dt_ms = 4_i32;
        let mut jumps = 0_u32;
        let mut was_grounded = true;
        let mut side = -1.0_f32;
        let mut repeated_cmd_times = 0_u32;
        let mut max_sv_cmd_jump = 0_i32;
        let mut prev_client_time = i32::MIN;
        let mut prev_sv_time = server
            .runner
            .server()
            .game()
            .player_state(0)
            .map_or(0, |ps| ps.command_time);
        let mut max_vel_err = 0.0_f32;

        for frame in 0..1200_i32 {
            sim_ms += dt_ms;
            let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv tick");
            let _ = mp.poll_incoming(sim_ms);
            let cur_ps = mp
                .cgame()
                .last_predicted_ps
                .or_else(|| mp.current_player_state().copied())
                .expect("ps");
            let grounded = cur_ps.ground_entity_num != ENTITYNUM_NONE;
            if grounded && !was_grounded {
                side = -side;
            }
            let want_jump = frame >= 40 && grounded;
            let yaw = if frame < 40 {
                0.0
            } else {
                optimal_strafe_yaw_4ms(cur_ps.velocity, side)
            };
            let stamped = mp.push_local_usercmd(
                UserCmd {
                    angles: [0, angle_to_short(yaw), 0],
                    forward_move: 127,
                    right_move: if frame < 40 {
                        0
                    } else if side < 0.0 {
                        127
                    } else {
                        -127
                    },
                    up_move: if want_jump { 127 } else { 0 },
                    ..UserCmd::default()
                },
                sim_ms,
            );
            if stamped.server_time == prev_client_time {
                repeated_cmd_times += 1;
            }
            prev_client_time = stamped.server_time;
            mp.flush_outgoing_packet(sim_ms);
            let _ = server.poll_and_step(sim_ms, 0).expect("sv immediate");

            let sv_ps = server
                .runner
                .server()
                .game()
                .player_state(0)
                .copied()
                .expect("sv ps");
            max_sv_cmd_jump = max_sv_cmd_jump.max(sv_ps.command_time - prev_sv_time);
            prev_sv_time = sv_ps.command_time;

            let mut predictor = |ps: &mut PlayerState, cmd: &UserCmd, clip: Option<&ClipMap>| {
                if let Some(cm) = clip {
                    let mut pm = Pmove {
                        ps: *ps,
                        cmd: *cmd,
                        tracemask: MASK_PLAYERSOLID,
                        ..Pmove::default()
                    };
                    pmove(&mut pm, &mut TestClipHost { clip: cm });
                    *ps = pm.ps;
                }
            };
            let _ = mp.render_world_predicted(sim_ms, &clip_map, &mut predictor, &mut renderer);
            let pred_ps = mp.cgame().last_predicted_ps.expect("pred ps");
            if sv_ps.command_time == pred_ps.command_time {
                let err = (pred_ps.velocity[0] - sv_ps.velocity[0])
                    .hypot(pred_ps.velocity[1] - sv_ps.velocity[1]);
                max_vel_err = max_vel_err.max(err);
            }
            if was_grounded && pred_ps.ground_entity_num == ENTITYNUM_NONE {
                jumps += 1;
                if jumps >= 6 {
                    break;
                }
            }
            was_grounded = pred_ps.ground_entity_num != ENTITYNUM_NONE;
        }

        let sv_speed = server
            .runner
            .server()
            .game()
            .player_state(0)
            .map_or(0.0, |ps| ps.velocity[0].hypot(ps.velocity[1]));
        mp.disconnect();

        assert_eq!(
            repeated_cmd_times, 0,
            "250 FPS must never stall cl.serverTime"
        );
        assert!(
            max_sv_cmd_jump <= 8,
            "250 FPS must never incur >8ms server steps (got {max_sv_cmd_jump})"
        );
        assert!(
            sv_speed > 500.0,
            "250 FPS strafe-jumping must accelerate >500 u/s (got {sv_speed:.1})"
        );
        assert!(
            max_vel_err < 1.0,
            "250 FPS prediction must match server velocity (err={max_vel_err:.2})"
        );
    }

    fn connect_high_fps_test_pair(
        bsp: &[u8],
        name: &str,
    ) -> (
        ListenServer,
        crate::mp_world::MpWorldClient,
        ioq3_renderer::Q3Renderer<ioq3_renderer::gl_state::MockGl>,
        i32,
    ) {
        use ioq3_cgame::cg_runtime::PredictionMode;
        use ioq3_renderer::Q3Renderer;
        use ioq3_renderer::gl_state::MockGl;

        use crate::mp_world::{MpNetCvars, MpWorldClient, MpWorldConfig};

        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_hostname", name);
        console.set_cvar_external("sv_maxclients", "8");
        console.set_cvar_external("g_gametype", "0");
        console.set_cvar_external("sv_fps", "20");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server = ListenServer::start(name, bsp, &cfg).expect("start");
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));
        let mut sim_ms = 500_i32;
        let session = UdpClientSession::connect_addr(
            addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            sim_ms,
        )
        .expect("connect");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        mp.set_net_cvars(MpNetCvars {
            max_packets: 125,
            packet_dup: 1,
            time_nudge_ms: 0,
            error_decay_ms: 100,
            prediction_mode: PredictionMode::Enabled,
        });
        for step in 0..32_i32 {
            let d = if step == 0 { 20 } else { 10 };
            sim_ms += d;
            let _ = server.poll_and_step(sim_ms, d).expect("hs");
            let _ = mp.poll_incoming(sim_ms);
            if mp.state() == NetSessionState::Active && !mp.is_ready_to_render_world() {
                let _ = mp.push_local_usercmd(UserCmd::default(), sim_ms);
            }
            mp.flush_outgoing_packet(sim_ms);
            if mp.is_ready_to_render_world() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            mp.pmove_params(),
            (1, 8),
            "{name}: ListenServer must advertise pmove_fixed=1 pmove_msec=8"
        );
        (server, mp, renderer, sim_ms)
    }

    fn run_pmove_step(
        ps: &mut ioq3_qcommon::player_state::PlayerState,
        cmd: &UserCmd,
        clip: Option<&ioq3_qcommon::cm_load::ClipMap>,
        pmove_fixed: i32,
        pmove_msec: i32,
    ) {
        use ioq3_game::bg_pmove::{ENTITYNUM_NONE, ENTITYNUM_WORLD, PmoveHost, pmove};
        use ioq3_game::bg_public::{MASK_PLAYERSOLID, Pmove};
        use ioq3_qcommon::cm_load::ClipMap;
        use ioq3_qcommon::cm_trace::{TraceResult, box_trace};

        struct LocalClipHost<'a> {
            clip: &'a ClipMap,
        }
        impl PmoveHost for LocalClipHost<'_> {
            fn trace(
                &mut self,
                start: [f32; 3],
                end: [f32; 3],
                mins: [f32; 3],
                maxs: [f32; 3],
                _pass: i32,
                mask: i32,
            ) -> (TraceResult, i32) {
                let tr = box_trace(self.clip, start, end, mins, maxs, 0, mask, false);
                let ent = if tr.fraction < 1.0 || tr.startsolid || tr.allsolid {
                    ENTITYNUM_WORLD
                } else {
                    ENTITYNUM_NONE
                };
                (tr, ent)
            }
            fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
                self.clip.point_contents(point, 0)
            }
        }

        if let Some(cm) = clip {
            let mut pm = Pmove {
                ps: *ps,
                cmd: *cmd,
                tracemask: MASK_PLAYERSOLID,
                pmove_fixed,
                pmove_msec,
                ..Pmove::default()
            };
            pmove(&mut pm, &mut LocalClipHost { clip: cm });
            *ps = pm.ps;
        }
    }

    #[derive(Default)]
    struct JumpParityMetrics {
        jump_takeoff_ms: Option<i32>,
        jump_land_ms: Option<i32>,
        max_z: f32,
        base_z: f32,
        jump_sound_count: u32,
        jump_air_transitions: u32,
        was_grounded: bool,
        max_pos_err: f32,
        max_err_decay: f32,
        mismatch_frames: u32,
    }

    impl JumpParityMetrics {
        fn observe(
            &mut self,
            elapsed: i32,
            mp: &crate::mp_world::MpWorldClient,
            sv: &ioq3_qcommon::player_state::PlayerState,
        ) {
            use ioq3_cgame::cg_weapons::CgameEffect;
            use ioq3_game::bg_pmove::ENTITYNUM_NONE;

            let pred = mp.cgame().last_predicted_ps.expect("pred");
            if elapsed < 250 {
                self.base_z = pred.origin[2];
                return;
            }
            self.max_z = self.max_z.max(pred.origin[2] - self.base_z);
            let grounded = pred.ground_entity_num != ENTITYNUM_NONE;
            if self.was_grounded && !grounded {
                self.jump_air_transitions += 1;
                self.jump_takeoff_ms.get_or_insert(elapsed);
            }
            if !self.was_grounded && grounded && self.jump_takeoff_ms.is_some() {
                self.jump_land_ms.get_or_insert(elapsed);
            }
            self.was_grounded = grounded;
            let e = mp.cgame().predict.error_decay.error;
            self.max_err_decay = self
                .max_err_decay
                .max((e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt());
            if pred.command_time == sv.command_time {
                let dx = pred.origin[0] - sv.origin[0];
                let dy = pred.origin[1] - sv.origin[1];
                let dz = pred.origin[2] - sv.origin[2];
                self.max_pos_err = self.max_pos_err.max((dx * dx + dy * dy + dz * dz).sqrt());
            } else {
                self.mismatch_frames += 1;
            }
            for fx in &mp.cgame().last_effects {
                if matches!(
                    fx,
                    CgameEffect::PlaySound {
                        path: "*jump1.wav",
                        ..
                    }
                ) {
                    self.jump_sound_count += 1;
                }
            }
        }
    }

    fn assert_single_jump_parity(
        bsp: &[u8],
        clip_map: &ioq3_qcommon::cm_load::ClipMap,
        label: &str,
        dt_pattern: &[i32],
    ) {
        use ioq3_cgame::cl_input::angle_to_short;
        use ioq3_server::sv_native_game::ServerGameBackend;

        use crate::mp_world::MpZoomState;

        let (mut server, mut mp, mut renderer, mut sim_ms) =
            connect_high_fps_test_pair(bsp, "jump_parity");
        let start_ms = sim_ms;
        let mut metrics = JumpParityMetrics {
            max_z: f32::NEG_INFINITY,
            was_grounded: true,
            ..JumpParityMetrics::default()
        };
        let mut frame = 0_usize;

        while sim_ms - start_ms < 2000 {
            let dt_ms = dt_pattern[frame % dt_pattern.len()];
            frame += 1;
            sim_ms += dt_ms;
            let elapsed = sim_ms - start_ms;

            let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv");
            let _ = mp.poll_incoming(sim_ms);
            mp.set_zoom(MpZoomState::Normal, 22.5, sim_ms);

            let cmd = UserCmd {
                angles: [0, angle_to_short(0.0), 0],
                forward_move: 127,
                up_move: if (300..380).contains(&elapsed) {
                    127
                } else {
                    0
                },
                ..UserCmd::default()
            };
            let _ = mp.push_local_usercmd(cmd, sim_ms);
            mp.flush_outgoing_packet(sim_ms);
            let _ = server.poll_and_step(sim_ms, 0).expect("sv0");

            let (pmove_fixed, pmove_msec) = mp.pmove_params();
            let mut predictor =
                |ps: &mut ioq3_qcommon::player_state::PlayerState,
                 c: &UserCmd,
                 clip: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                    run_pmove_step(ps, c, clip, pmove_fixed, pmove_msec);
                };
            let _ = mp.render_world_predicted(sim_ms, clip_map, &mut predictor, &mut renderer);

            let sv = server
                .runner
                .server()
                .game()
                .player_state(0)
                .copied()
                .expect("sv");
            metrics.observe(elapsed, &mp, &sv);
        }

        let air_ms =
            metrics.jump_land_ms.expect("landed") - metrics.jump_takeoff_ms.expect("took off");
        mp.disconnect();

        assert!(
            (704..=728).contains(&air_ms),
            "{label}: jump hang time must stay ~712ms, got {air_ms}ms"
        );
        assert!(
            (47.5..=49.5).contains(&metrics.max_z),
            "{label}: jump peak height must stay ~48.5u, got {:.2}",
            metrics.max_z
        );
        assert_eq!(
            metrics.jump_air_transitions, 1,
            "{label}: 1 Space -> 1 jump"
        );
        assert_eq!(
            metrics.jump_sound_count, 1,
            "{label}: 1 Space -> 1 jump sfx"
        );
        assert_eq!(metrics.mismatch_frames, 0, "{label}: zero cmd mismatches");
        assert!(
            metrics.max_pos_err < 0.01,
            "{label}: pos err {:.4}",
            metrics.max_pos_err
        );
        assert!(
            metrics.max_err_decay < 0.01,
            "{label}: err decay {:.4}",
            metrics.max_err_decay
        );
    }

    fn assert_high_fps_bhop_parity(
        bsp: &[u8],
        clip_map: &ioq3_qcommon::cm_load::ClipMap,
        label: &str,
        dt_ms: i32,
    ) {
        use ioq3_cgame::cl_input::angle_to_short;
        use ioq3_game::bg_pmove::ENTITYNUM_NONE;
        use ioq3_server::sv_native_game::ServerGameBackend;

        let (mut server, mut mp, mut renderer, mut sim_ms) =
            connect_high_fps_test_pair(bsp, "bhop_highfps");
        let start_ms = sim_ms;
        let mut side = -1.0_f32;
        let mut was_grounded = true;
        let mut jumps = 0_u32;
        let mut max_vel_err = 0.0_f32;

        while sim_ms - start_ms < 4500 {
            sim_ms += dt_ms;
            let elapsed = sim_ms - start_ms;

            let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv");
            let _ = mp.poll_incoming(sim_ms);

            let cur_ps = mp
                .cgame()
                .last_predicted_ps
                .or_else(|| mp.current_player_state().copied())
                .expect("ps");
            let grounded = cur_ps.ground_entity_num != ENTITYNUM_NONE;
            if grounded && !was_grounded {
                side = -side;
            }
            let speed = cur_ps.velocity[0].hypot(cur_ps.velocity[1]);
            let yaw = if elapsed < 160 || speed < 50.0 {
                0.0
            } else {
                let vel_angle = cur_ps.velocity[1].atan2(cur_ps.velocity[0]);
                let target_cos = ((320.0_f32 - 320.0_f32 * 0.008_f32) / speed).clamp(-0.99, 0.99);
                let opt_delta = target_cos.acos() + 0.02_f32;
                (vel_angle + side * opt_delta - side * std::f32::consts::FRAC_PI_4).to_degrees()
            };
            let cmd = UserCmd {
                angles: [0, angle_to_short(yaw), 0],
                forward_move: 127,
                right_move: if elapsed < 160 {
                    0
                } else if side < 0.0 {
                    127
                } else {
                    -127
                },
                up_move: if elapsed >= 160 && grounded { 127 } else { 0 },
                ..UserCmd::default()
            };
            let _ = mp.push_local_usercmd(cmd, sim_ms);
            mp.flush_outgoing_packet(sim_ms);
            let _ = server.poll_and_step(sim_ms, 0).expect("sv0");

            let (pmove_fixed, pmove_msec) = mp.pmove_params();
            let mut predictor =
                |ps: &mut ioq3_qcommon::player_state::PlayerState,
                 c: &UserCmd,
                 clip: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                    run_pmove_step(ps, c, clip, pmove_fixed, pmove_msec);
                };
            let _ = mp.render_world_predicted(sim_ms, clip_map, &mut predictor, &mut renderer);

            let pred = mp.cgame().last_predicted_ps.expect("pred");
            let sv = server
                .runner
                .server()
                .game()
                .player_state(0)
                .copied()
                .expect("sv");
            if pred.command_time == sv.command_time {
                let err =
                    (pred.velocity[0] - sv.velocity[0]).hypot(pred.velocity[1] - sv.velocity[1]);
                max_vel_err = max_vel_err.max(err);
            }
            if was_grounded && pred.ground_entity_num == ENTITYNUM_NONE {
                jumps += 1;
                if jumps >= 5 {
                    break;
                }
            }
            was_grounded = pred.ground_entity_num != ENTITYNUM_NONE;
        }

        let sv_speed = server
            .runner
            .server()
            .game()
            .player_state(0)
            .map_or(0.0, |ps| ps.velocity[0].hypot(ps.velocity[1]));
        mp.disconnect();

        assert!(
            sv_speed > 650.0,
            "{label}: strafe-jumping at high FPS must accelerate >650 u/s (got {sv_speed:.1})"
        );
        assert!(
            max_vel_err < 1.0,
            "{label}: client prediction must match server velocity (err={max_vel_err:.2})"
        );
    }

    #[test]
    fn listen_server_pmove_fixed_jump_and_bhop_parity_125_to_1000fps() {
        let bsp = test_bhop_arena_bsp();
        let clip_map = ioq3_qcommon::cm_load::ClipMap::load(&bsp).expect("parse clipmap");

        for &(label, dt_pattern) in &[
            ("125fps", &[8_i32][..]),
            ("250fps", &[4_i32][..]),
            ("500fps", &[2_i32][..]),
            ("1000fps", &[1_i32][..]),
            ("1000fps+jitter", &[0_i32, 1, 1, 0, 1, 2][..]),
        ] {
            assert_single_jump_parity(&bsp, &clip_map, label, dt_pattern);
        }

        assert_high_fps_bhop_parity(&bsp, &clip_map, "500fps bhop", 2);
        assert_high_fps_bhop_parity(&bsp, &clip_map, "1000fps bhop", 1);
    }

    #[test]
    fn listen_server_machinegun_sustained_fire_rotates_sounds_without_gaps_125_to_1000fps() {
        use ioq3_cgame::cg_weapons::CgameEffect;
        use ioq3_game::bg_pmove::BUTTON_ATTACK;
        use std::collections::HashSet;

        let bsp = test_bhop_arena_bsp();
        let clip_map = ioq3_qcommon::cm_load::ClipMap::load(&bsp).expect("parse clipmap");

        for &(label, dt_ms) in &[("125fps", 8_i32), ("1000fps", 1_i32)] {
            let (mut server, mut mp, mut renderer, mut sim_ms) =
                connect_high_fps_test_pair(&bsp, "mg_fire_test");
            let start_ms = sim_ms;
            let mut shot_events: Vec<(i32, &'static str)> = Vec::new();

            while sim_ms - start_ms < 2_000 {
                sim_ms += dt_ms;
                let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv");
                let _ = mp.poll_incoming(sim_ms);

                let cmd = UserCmd {
                    buttons: BUTTON_ATTACK,
                    weapon: 2, // WP_MACHINEGUN
                    ..UserCmd::default()
                };
                let _ = mp.push_local_usercmd(cmd, sim_ms);
                mp.flush_outgoing_packet(sim_ms);
                let _ = server.poll_and_step(sim_ms, 0).expect("sv0");

                let (pmove_fixed, pmove_msec) = mp.pmove_params();
                let mut predictor =
                    |ps: &mut ioq3_qcommon::player_state::PlayerState,
                     c: &UserCmd,
                     clip: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                        run_pmove_step(ps, c, clip, pmove_fixed, pmove_msec);
                    };
                let _ = mp.render_world_predicted(sim_ms, &clip_map, &mut predictor, &mut renderer);

                for effect in &mp.cgame().last_effects {
                    if let CgameEffect::PlaySound { path, .. } = effect
                        && path.contains("machgf")
                    {
                        shot_events.push((sim_ms - start_ms, *path));
                    }
                }
            }
            mp.disconnect();

            assert!(
                (17..=22).contains(&shot_events.len()),
                "{label}: holding MG fire for 2s must emit ~20 steady shots (got {}: {shot_events:?})",
                shot_events.len()
            );
            let distinct: HashSet<&str> = shot_events.iter().map(|&(_, p)| p).collect();
            assert_eq!(
                distinct.len(),
                4,
                "{label}: MG must rotate across all 4 machgf1b..4b.wav variants (got {distinct:?})"
            );
            for pair in shot_events.windows(2) {
                let gap = pair[1].0 - pair[0].0;
                assert!(
                    (80..=130).contains(&gap),
                    "{label}: MG shot spacing must stay ~100ms without stutter/double-fire (gap={gap}ms between {:?} and {:?}; all={shot_events:?})",
                    pair[0],
                    pair[1]
                );
                assert_ne!(
                    pair[0].1, pair[1].1,
                    "{label}: consecutive MG shots must not repeat the same machgf variant"
                );
            }
        }
    }

    fn connect_pmove_fixed_zero_test_pair(
        bsp: &[u8],
        name: &str,
    ) -> (
        ListenServer,
        crate::mp_world::MpWorldClient,
        ioq3_renderer::Q3Renderer<ioq3_renderer::gl_state::MockGl>,
        i32,
    ) {
        use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

        use ioq3_cgame::cg_runtime::PredictionMode;
        use ioq3_renderer::Q3Renderer;
        use ioq3_renderer::gl_state::MockGl;

        use crate::console::ConsoleState;
        use crate::mp_world::{MpNetCvars, MpWorldClient, MpWorldConfig};
        use crate::net_client::{BindScope, ClientUserInfo, NetSessionState, UdpClientSession};

        let mut console = ConsoleState::new();
        console.set_cvar_external("sv_fps", "20");
        console.set_cvar_external("pmove_fixed", "0");

        let mut cfg = ListenServerConfig::from_console(&console, CheatPolicy::Disabled);
        cfg.base_port = 0;
        let mut server = ListenServer::start(name, bsp, &cfg).expect("start pmove_fixed=0 server");
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, server.bound_port()));
        let mut sim_ms = 500_i32;
        let session = UdpClientSession::connect_addr(
            addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            sim_ms,
        )
        .expect("connect");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut mp = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        mp.set_net_cvars(MpNetCvars {
            max_packets: 125,
            packet_dup: 1,
            time_nudge_ms: 0,
            error_decay_ms: 100,
            prediction_mode: PredictionMode::Enabled,
        });
        for step in 0..32_i32 {
            let d = if step == 0 { 20 } else { 10 };
            sim_ms += d;
            let _ = server.poll_and_step(sim_ms, d).expect("hs");
            let _ = mp.poll_incoming(sim_ms);
            if mp.state() == NetSessionState::Active && !mp.is_ready_to_render_world() {
                let _ = mp.push_local_usercmd(UserCmd::default(), sim_ms);
            }
            mp.flush_outgoing_packet(sim_ms);
            if mp.is_ready_to_render_world() {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            mp.pmove_params().0,
            0,
            "{name}: simulated internet server must advertise pmove_fixed=0"
        );
        (server, mp, renderer, sim_ms)
    }

    #[test]
    fn pmove_fixed_zero_internet_server_high_fps_jump_bhop_and_live_mouse_look() {
        use ioq3_server::sv_native_game::ServerGameBackend;

        use crate::mp_world::MpFreelook;

        let bsp = test_bhop_arena_bsp();
        let clip_map = ioq3_qcommon::cm_load::ClipMap::load(&bsp).expect("parse clipmap");

        // 1. Single-jump parity at 144 FPS (7ms), 500 FPS (2ms), and 1000 FPS (1ms) on a
        //    `pmove_fixed 0` internet server: decoupled 125 Hz UserCmd cadence preserves
        //    exact Q3A ~48.5u jump height and ~712ms hang time without fast-fall or double-jump.
        for &(label, dt_ms) in &[("144fps", 7_i32), ("500fps", 2_i32), ("1000fps", 1_i32)] {
            let (mut server, mut mp, mut renderer, mut sim_ms) =
                connect_pmove_fixed_zero_test_pair(&bsp, "inet_jump");
            let start_ms = sim_ms;
            let mut metrics = JumpParityMetrics {
                max_z: f32::NEG_INFINITY,
                was_grounded: true,
                ..JumpParityMetrics::default()
            };
            let mut live_yaws = Vec::new();

            while sim_ms - start_ms < 2_200 {
                sim_ms += dt_ms;
                let elapsed = sim_ms - start_ms;
                let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv");
                let _ = mp.poll_incoming(sim_ms);
                if (100..150).contains(&elapsed) {
                    mp.apply_mouse_look(-5, 0, 5.0, 0.022, 0.022, MpFreelook::Enabled);
                }
                let cmd = UserCmd {
                    angles: mp.viewangles_shorts(),
                    forward_move: 127,
                    up_move: if (300..360).contains(&elapsed) {
                        127
                    } else {
                        0
                    },
                    ..UserCmd::default()
                };
                let _ = mp.push_local_usercmd(cmd, sim_ms);
                mp.flush_outgoing_packet(sim_ms);
                let _ = server.poll_and_step(sim_ms, 0).expect("sv0");
                let sv_ps = server
                    .runner
                    .server()
                    .game()
                    .player_state(0)
                    .copied()
                    .expect("sv ps");
                let (pf, pm) = mp.pmove_params();
                let mut predictor =
                    |ps: &mut ioq3_qcommon::player_state::PlayerState,
                     c: &UserCmd,
                     clip: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                        run_pmove_step(ps, c, clip, pf, pm);
                    };
                let _ = mp.render_world_predicted(sim_ms, &clip_map, &mut predictor, &mut renderer);
                if (100..150).contains(&elapsed)
                    && let Some(ps) = mp.cgame().last_predicted_ps
                {
                    live_yaws.push(ps.viewangles[1]);
                }
                metrics.observe(elapsed, &mp, &sv_ps);
            }

            // Every physics UserCmd emitted into `cmd_history` must step by exact 8ms (125 Hz).
            let cmds = mp.usercmd_history();
            assert!(cmds.len() >= 100);
            for pair in cmds.windows(2).skip(4) {
                let step = pair[1].server_time - pair[0].server_time;
                assert_eq!(
                    step, 8,
                    "{label}: decoupled UserCmd cadence must emit pure 8ms steps on pmove_fixed=0 (got {step})"
                );
            }
            mp.disconnect();

            let hang_ms = metrics.jump_land_ms.unwrap_or(0) - metrics.jump_takeoff_ms.unwrap_or(0);
            assert_eq!(
                metrics.jump_air_transitions, 1,
                "{label} (pmove_fixed=0): single Space press must trigger exactly 1 jump"
            );
            assert!(
                (45.0..=52.0).contains(&metrics.max_z),
                "{label} (pmove_fixed=0): jump apex must match 125 Hz Q3A ~48.5u (got {:.2})",
                metrics.max_z
            );
            assert!(
                (650..=780).contains(&hang_ms),
                "{label} (pmove_fixed=0): jump hang time must match 125 Hz Q3A ~712ms (got {hang_ms}ms)"
            );
            let yaw_steps = live_yaws
                .windows(2)
                .filter(|w| (w[1] - w[0]).abs() > 0.1)
                .count();
            assert!(
                yaw_steps * 10 >= live_yaws.len() * 8,
                "{label}: mouse look must update smoothly on every display frame between 8ms physics ticks ({yaw_steps}/{})",
                live_yaws.len()
            );
        }
    }

    #[test]
    fn pmove_fixed_zero_internet_server_1000fps_bhop_accelerates_above_650() {
        use ioq3_cgame::cl_input::angle_to_short;
        use ioq3_game::bg_pmove::ENTITYNUM_NONE;

        let bsp = test_bhop_arena_bsp();
        let clip_map = ioq3_qcommon::cm_load::ClipMap::load(&bsp).expect("parse clipmap");
        let (mut server, mut mp, mut renderer, mut sim_ms) =
            connect_pmove_fixed_zero_test_pair(&bsp, "inet_bhop_1000fps");
        let dt_ms = 1_i32;
        let start_ms = sim_ms;
        let mut was_grounded = true;
        let mut side = -1.0_f32;
        let mut jumps = 0_u32;
        let mut max_speed = 0.0_f32;
        while sim_ms - start_ms < 5_000 {
            sim_ms += dt_ms;
            let elapsed = sim_ms - start_ms;
            let _ = server.poll_and_step(sim_ms, dt_ms).expect("sv");
            let _ = mp.poll_incoming(sim_ms);
            let cur_ps = mp
                .cgame()
                .last_predicted_ps
                .or_else(|| mp.current_player_state().copied())
                .expect("ps");
            let grounded = cur_ps.ground_entity_num != ENTITYNUM_NONE;
            if grounded && !was_grounded {
                side = -side;
            }
            let want_jump = elapsed >= 200 && grounded;
            let speed = cur_ps.velocity[0].hypot(cur_ps.velocity[1]);
            let yaw = if elapsed < 200 || speed < 50.0 {
                0.0
            } else {
                let vel_angle = cur_ps.velocity[1].atan2(cur_ps.velocity[0]);
                let target_cos = ((320.0_f32 - 320.0_f32 * 0.008_f32) / speed).clamp(-0.99, 0.99);
                let opt_delta = target_cos.acos() + 0.02_f32;
                (vel_angle + side * opt_delta - side * std::f32::consts::FRAC_PI_4).to_degrees()
            };
            let _ = mp.push_local_usercmd(
                UserCmd {
                    angles: [0, angle_to_short(yaw), 0],
                    forward_move: 127,
                    right_move: if elapsed < 200 {
                        0
                    } else if side < 0.0 {
                        127
                    } else {
                        -127
                    },
                    up_move: if want_jump { 127 } else { 0 },
                    ..UserCmd::default()
                },
                sim_ms,
            );
            mp.flush_outgoing_packet(sim_ms);
            let _ = server.poll_and_step(sim_ms, 0).expect("sv0");
            let (pf, pm) = mp.pmove_params();
            let mut predictor =
                |ps: &mut ioq3_qcommon::player_state::PlayerState,
                 c: &UserCmd,
                 clip: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                    run_pmove_step(ps, c, clip, pf, pm);
                };
            let _ = mp.render_world_predicted(sim_ms, &clip_map, &mut predictor, &mut renderer);
            let pred_ps = mp.cgame().last_predicted_ps.expect("pred");
            max_speed = max_speed.max(pred_ps.velocity[0].hypot(pred_ps.velocity[1]));
            if was_grounded && pred_ps.ground_entity_num == ENTITYNUM_NONE {
                jumps += 1;
                if jumps >= 5 {
                    break;
                }
            }
            was_grounded = pred_ps.ground_entity_num != ENTITYNUM_NONE;
        }
        mp.disconnect();
        assert!(
            jumps >= 4 && max_speed > 650.0,
            "1000 FPS bhop on pmove_fixed=0 internet server must accelerate > 650 u/s (jumps={jumps}, max_speed={max_speed:.1})"
        );
    }

    fn assert_recorded_demo_plays_back(demo_path: &std::path::Path, expected_map: &str) {
        use ioq3_cgame::cg_runtime::CgRuntimeConfig;
        use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
        use ioq3_renderer::Q3Renderer;
        use ioq3_renderer::gl_state::MockGl;

        use crate::demo_play::{ClientDemoPlayer, DemoMode, DemoStepOutcome};

        let paks = PakSet::open(std::path::Path::new(DEFAULT_BASEDIR)).expect("open PakSet");
        let mut play_renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let path_str = demo_path.to_string_lossy().into_owned();
        let mut player = ClientDemoPlayer::open_from_paks_or_disk(
            &path_str,
            DemoMode::RealTime,
            &paks,
            CgRuntimeConfig::default(),
            &mut play_renderer,
        )
        .expect("open recorded demo via ClientDemoPlayer");
        assert_eq!(player.map_name(), expected_map);

        let mut rendered_frames = 0_usize;
        let mut saw_eof = false;
        for _ in 0..200 {
            match player.step_and_render(16, &mut play_renderer) {
                DemoStepOutcome::Playing { .. } => rendered_frames += 1,
                DemoStepOutcome::Finished { .. } => {
                    saw_eof = true;
                    break;
                }
            }
        }
        assert!(
            rendered_frames >= 5 && saw_eof,
            "recorded demo must play back smoothly to EOF (rendered={rendered_frames}, eof={saw_eof})"
        );
    }

    #[test]
    fn live_mp_demo_record_and_playback_round_trip() {
        let bsp = test_bhop_arena_bsp();
        let clip_map = ioq3_qcommon::cm_load::ClipMap::load(&bsp).expect("parse clipmap");
        let (mut server, mut mp, mut renderer, mut sim_ms) =
            connect_high_fps_test_pair(&bsp, "demo_rec_arena");

        let unique_id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let temp_dir = std::env::temp_dir().join(format!(
            "ioq3_live_demo_rec_{}_{}",
            std::process::id(),
            unique_id
        ));
        let demos_dir = temp_dir.join("demos");

        // 1. Start auto-named recording (`demo0000.dm_68`).
        let recorded_path = mp
            .start_demo_recording(&demos_dir, None)
            .expect("start_demo_recording");
        assert!(
            recorded_path.ends_with("demo0000.dm_68"),
            "auto-named protocol 68 demo must be demo0000.dm_68 (got {})",
            recorded_path.display()
        );
        let initial_bytes = mp
            .demo_recording_status()
            .expect("recording status active")
            .1;
        assert!(
            initial_bytes > 0,
            "synthetic gamestate must be buffered immediately"
        );

        // 2. Drive ~800ms of live gameplay (run forward + jump) so server replies with
        //    the requested non-delta keyframe + delta snapshots.
        let start_ms = sim_ms;
        while sim_ms - start_ms < 800 {
            sim_ms += 8;
            let elapsed = sim_ms - start_ms;
            let _ = server.poll_and_step(sim_ms, 8).expect("sv step");
            let _ = mp.poll_incoming(sim_ms);
            let cmd = UserCmd {
                forward_move: 127,
                up_move: if (200..280).contains(&elapsed) {
                    127
                } else {
                    0
                },
                ..UserCmd::default()
            };
            let _ = mp.push_local_usercmd(cmd, sim_ms);
            mp.flush_outgoing_packet(sim_ms);
            let _ = server.poll_and_step(sim_ms, 0).expect("sv0");
            let (pf, pm) = mp.pmove_params();
            let mut predictor =
                |ps: &mut ioq3_qcommon::player_state::PlayerState,
                 c: &UserCmd,
                 clip: Option<&ioq3_qcommon::cm_load::ClipMap>| {
                    run_pmove_step(ps, c, clip, pf, pm);
                };
            let _ = mp.render_world_predicted(sim_ms, &clip_map, &mut predictor, &mut renderer);
        }

        let (active_name, active_bytes) = mp
            .demo_recording_status()
            .expect("recording status still active");
        assert_eq!(active_name, "demo0000.dm_68");
        assert!(
            active_bytes > initial_bytes,
            "live snapshots must stream into demo buffer ({active_bytes} > {initial_bytes})"
        );

        // 3. Finalize recording and verify on-disk file has valid (-1, -1) EOF trailer.
        let (final_path, packets_written) = mp
            .stop_demo_recording()
            .expect("stop_demo_recording")
            .expect("active recording stopped");
        assert_eq!(final_path, recorded_path);
        assert!(
            packets_written >= 10,
            "must record synthetic gamestate + >= 9 live server snapshots (got {packets_written})"
        );
        assert!(mp.demo_recording_status().is_none());
        mp.disconnect();

        let disk_bytes = std::fs::read(&final_path).expect("read recorded .dm_68");
        assert!(disk_bytes.len() > 16);
        assert_eq!(
            &disk_bytes[disk_bytes.len() - 8..],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            "recorded .dm_68 must end with authentic Q3 (-1, -1) EOF trailer"
        );

        // 4. Play the recorded `.dm_68` file back through `ClientDemoPlayer`.
        assert_recorded_demo_plays_back(&final_path, "demo_rec_arena");
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
