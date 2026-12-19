//! Dedicated UDP server runner, CLI bootstrap, and live socket match host
//! (`code/server/sv_main.c`, `code/sys/sys_main.c`).
//!
//! Bridges [`LocalServer`] with a real non-blocking `std::net::UdpSocket`,
//! Quake III command-line argument parsing (`+set`, `+map`, `+exec`, `--port`,
//! `--bind`, etc.), remote `rcon` administration, and periodic master-server
//! heartbeats (`heartbeat QuakeArena-1\n` / `heartbeat flatline\n`).

use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::path::PathBuf;

use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType};
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::player_state::PlayerState;

use crate::sv_ccmds::{GT_FFA, MAX_CLIENTS, MapCommandMode, parse_map_command};
use crate::sv_game::{ClientType, ConnectTiming, RestartMode};
use crate::sv_init::ServerLifecycleState;
use crate::sv_loopback::{
    CheatPolicy, DEFAULT_HOSTNAME, LocalServer, LocalServerConfig, LocalServerError,
    OutboundDatagram, PureMode,
};
pub use crate::sv_main::MASTER_HEARTBEAT_MSEC;
use crate::sv_main::{
    AddressRateLimiter, DEFAULT_SV_FPS, LEGACY_HEARTBEAT_FOR_MASTER, OOB_ADDR_RATE_BURST,
    OOB_ADDR_RATE_PERIOD_MS, OobRequest, RateBucket, RateDecision, format_heartbeat_packet,
    format_oob_packet, is_oob_packet, parse_oob_packet,
};
use crate::sv_native_game::{
    NativeGameBackend, NativeGameConfig, NativeGameSideEffects, NativeWorldEntity,
    ServerGameBackend,
};
use crate::sv_qvm_game::{QvmGameConfig, QvmGameServer, pak_set_has_qagame_qvm};

/// Default Quake III dedicated server UDP port (`PORT_SERVER` in `qcommon.h`).
pub const DEFAULT_SERVER_PORT: u16 = 27960;

/// Default number of sequential UDP ports probed when the preferred port is
/// already occupied (`for (i = 0; i < 10; i++)` in `code/qcommon/net_ip.c:NET_OpenIP`).
pub const PORT_FALLBACK_ATTEMPTS: u16 = 10;

/// Default Quake III master server UDP port (`PORT_MASTER` in `qcommon.h`).
pub const DEFAULT_MASTER_PORT: u16 = 27950;

/// Default maximum client slots used by [`DedicatedLaunchArgs::default`].
pub const DEFAULT_MAX_CLIENTS: usize = 8;

/// Maximum supported `sv_fps` value so `1000 / sv_fps >= 1` ms.
pub const MAX_SV_FPS: i32 = 1_000;

/// Master-server heartbeat token emitted during normal operation (`"QuakeArena-1"`).
pub const HEARTBEAT_TOKEN: &str = LEGACY_HEARTBEAT_FOR_MASTER;

/// Master-server heartbeat token emitted on clean server shutdown (`"flatline"`).
pub const FLATLINE_TOKEN: &str = "flatline";

/// Maximum UDP receive buffer size matching Quake III's `MAX_MSGLEN`.
pub const MAX_UDP_PACKET_SIZE: usize = MAX_MSGLEN;

const MAX_PACKETS_PER_POLL: usize = 2_048;
const RCON_OUTPUT_MAX_BYTES: usize = 1_024 - 16;

// ============================================================================
// SocketAddr <-> NetAdr Conversions
// ============================================================================

/// Convert a `std::net::SocketAddr` (IPv4 or IPv6) into a Quake III [`NetAdr`].
///
/// Stores the port in network byte order (`to_be`), matching Quake III's
/// `netadr_t` representation used by [`NetAdr::adr_to_string_with_port`].
#[must_use]
pub fn socket_addr_to_net_adr(addr: SocketAddr) -> NetAdr {
    match addr {
        SocketAddr::V4(v4) => NetAdr {
            kind: NetAdrType::Ip,
            ip: v4.ip().octets(),
            ip6: [0; 16],
            port: v4.port().to_be(),
            scope_id: 0,
        },
        SocketAddr::V6(v6) => NetAdr {
            kind: NetAdrType::Ip6,
            ip: [0; 4],
            ip6: v6.ip().octets(),
            port: v6.port().to_be(),
            scope_id: u64::from(v6.scope_id()),
        },
    }
}

/// Convert a Quake III [`NetAdr`] into a `std::net::SocketAddr` for UDP I/O.
///
/// Decodes the network-byte-order `port` field via `u16::from_be`. Returns
/// `None` for non-UDP address kinds (`Bad`, `Bot`, `Loopback`, `Unspec`).
#[must_use]
pub fn net_adr_to_socket_addr(adr: NetAdr) -> Option<SocketAddr> {
    let host_port = u16::from_be(adr.port);
    match adr.kind {
        NetAdrType::Ip => Some(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::from(adr.ip),
            host_port,
        ))),
        NetAdrType::Broadcast => Some(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::BROADCAST,
            host_port,
        ))),
        NetAdrType::Ip6 | NetAdrType::Multicast6 => Some(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::from(adr.ip6),
            host_port,
            0,
            u32::try_from(adr.scope_id).unwrap_or(0),
        ))),
        NetAdrType::Bad | NetAdrType::Bot | NetAdrType::Loopback | NetAdrType::Unspec => None,
    }
}

// ============================================================================
// Error Type
// ============================================================================

/// Errors produced while parsing startup arguments, binding UDP sockets, or
/// stepping [`DedicatedServerRunner`].
#[derive(Debug)]
pub enum DedicatedError {
    /// Failed to bind or configure the non-blocking server UDP socket.
    BindFailed {
        /// Bind address that could not be opened.
        addr: SocketAddr,
        /// Underlying OS socket error.
        source: io::Error,
    },
    /// UDP socket I/O failed during packet receive, send, or address query.
    IoError(io::Error),
    /// Underlying [`LocalServer`] construction or console command failed.
    ServerError(LocalServerError),
    /// Dedicated server CLI startup arguments were malformed or out of range.
    InvalidArgs(String),
}

impl fmt::Display for DedicatedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BindFailed { addr, source } => {
                write!(f, "failed to bind dedicated UDP socket on {addr}: {source}")
            }
            Self::IoError(err) => write!(f, "dedicated UDP socket I/O error: {err}"),
            Self::ServerError(err) => write!(f, "dedicated server error: {err}"),
            Self::InvalidArgs(msg) => write!(f, "invalid dedicated server arguments: {msg}"),
        }
    }
}

impl std::error::Error for DedicatedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BindFailed { source, .. } => Some(source),
            Self::IoError(err) => Some(err),
            Self::ServerError(err) => Some(err),
            Self::InvalidArgs(_) => None,
        }
    }
}

impl From<io::Error> for DedicatedError {
    fn from(err: io::Error) -> Self {
        Self::IoError(err)
    }
}

impl From<LocalServerError> for DedicatedError {
    fn from(err: LocalServerError) -> Self {
        Self::ServerError(err)
    }
}

// ============================================================================
// CLI Startup Argument Parsing (`DedicatedLaunchArgs`)
// ============================================================================

/// Server game backend selection controlled by `--vm-game` / `sv_vm_game`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum VmGameMode {
    /// Default native 100%-Rust server game backend (`sv_vm_game 0`).
    #[default]
    Native,
    /// Load and run `vm/qagame.qvm` from the active [`PakSet`] (`--vm-game` / `sv_vm_game 1`).
    Qvm,
}

impl VmGameMode {
    /// Integer representation (`0` for native, `1` for QVM) for `sv_vm_game`.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::Native => 0,
            Self::Qvm => 1,
        }
    }

    /// String representation (`"0"` or `"1"`) for the `sv_vm_game` cvar.
    #[must_use]
    pub const fn as_cvar_str(self) -> &'static str {
        match self {
            Self::Native => "0",
            Self::Qvm => "1",
        }
    }

    /// Whether the QVM game backend is selected.
    #[must_use]
    pub const fn is_qvm(self) -> bool {
        matches!(self, Self::Qvm)
    }
}

/// Parsed Quake III dedicated server startup arguments combining classic
/// `+set` / `+map` / `+exec` console prefixes with modern `--flag` options.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DedicatedLaunchArgs {
    /// Local IPv4 or IPv6 bind address (`--bind` / `+set net_ip`).
    pub bind_ip: IpAddr,
    /// Local UDP listening port (`--port` / `+set net_port`).
    pub port: u16,
    /// Initial map name requested via `+map` / `+devmap` / `+spmap` / `+spdevmap`.
    pub map: Option<String>,
    /// Maximum client slots (`--maxclients` / `+set sv_maxclients`, `1..=64`).
    pub max_clients: usize,
    /// Server hostname (`--hostname` / `+set sv_hostname`).
    pub hostname: String,
    /// Server simulation tick rate in Hz (`--sv-fps` / `+set sv_fps`).
    pub sv_fps: i32,
    /// Optional base directory path containing `baseq3/*.pk3` (`--basedir` / `+set fs_basepath`).
    pub basedir: Option<PathBuf>,
    /// Optional remote administration password (`--rcon-password` / `+set rconPassword`).
    pub rcon_password: Option<String>,
    /// Optional join password (`+set g_password`).
    pub password: Option<String>,
    /// Active Quake III gametype (`+set g_gametype`, default `0` = FFA).
    pub gametype: i32,
    /// Whether `sv_cheats` is enabled (`+devmap` / `+set sv_cheats`).
    pub cheats: CheatPolicy,
    /// Whether `sv_pure` is enabled (`+set sv_pure`).
    pub pure_mode: PureMode,
    /// Game backend selection (`--vm-game` / `+set sv_vm_game`, defaults to [`VmGameMode::Native`]).
    pub vm_game: VmGameMode,
    /// Optional active mod directory (`+set fs_game <mod>`; `None` for vanilla `baseq3`).
    pub fs_game: Option<String>,
    /// Config scripts requested via `+exec <cfg>` in CLI order.
    pub exec_configs: Vec<String>,
    /// All `+set` / `+seta` / `+sets` / `+setu` key/value pairs in CLI order.
    pub cvars: Vec<(String, String)>,
    /// Additional non-`set` `+command ...` startup statements in CLI order.
    pub startup_commands: Vec<String>,
    /// Configured master server endpoint strings (`--master` / `+set sv_master1..5`).
    pub master_servers: Vec<String>,
}

impl Default for DedicatedLaunchArgs {
    fn default() -> Self {
        Self {
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_SERVER_PORT,
            map: None,
            max_clients: DEFAULT_MAX_CLIENTS,
            hostname: DEFAULT_HOSTNAME.to_owned(),
            sv_fps: DEFAULT_SV_FPS,
            basedir: None,
            rcon_password: None,
            password: None,
            gametype: GT_FFA,
            cheats: CheatPolicy::Disabled,
            pure_mode: PureMode::Disabled,
            vm_game: VmGameMode::Native,
            fs_game: None,
            exec_configs: Vec::new(),
            cvars: Vec::new(),
            startup_commands: Vec::new(),
            master_servers: Vec::new(),
        }
    }
}

impl DedicatedLaunchArgs {
    /// Parse a shell-style command line string supporting double and single quotes.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::InvalidArgs`] if quotes are unterminated, a
    /// required flag or `+` command value is missing, an option is unknown, or
    /// a numeric/IP value fails validation.
    pub fn parse_command_line(cmdline: &str) -> Result<Self, DedicatedError> {
        let tokens = tokenize_command_line(cmdline)?;
        Self::parse_args(tokens)
    }

    /// Parse an iterator of CLI argument tokens (excluding `argv[0]`).
    ///
    /// Supports both `--flag value` and `--flag=value` syntax alongside Quake III
    /// `+set <cvar> <val>`, `+map <mapname>`, `+devmap <mapname>`, and `+exec <cfg>`.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::InvalidArgs`] if any option is unrecognized,
    /// missing its argument, or contains an out-of-range or unparseable value.
    pub fn parse_args<I, S>(args: I) -> Result<Self, DedicatedError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let tokens: Vec<String> = args
            .into_iter()
            .map(|tok| tok.as_ref().to_owned())
            .collect();
        let mut parsed = Self::default();
        let mut idx = 0_usize;

        while let Some(token) = tokens.get(idx) {
            if token.starts_with("--") {
                idx = parsed.parse_long_flag(&tokens, idx)?;
            } else if token.starts_with('+') {
                idx = parsed.parse_plus_command(&tokens, idx)?;
            } else {
                return Err(DedicatedError::InvalidArgs(format!(
                    "unexpected argument {token:?}; expected '--flag' or '+command'"
                )));
            }
        }

        Ok(parsed)
    }

    /// Parse dedicated server arguments from the current process environment
    /// (`std::env::args().skip(1)`).
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::InvalidArgs`] if the process command line is invalid.
    pub fn parse_from_env() -> Result<Self, DedicatedError> {
        Self::parse_args(std::env::args().skip(1))
    }

    /// Return the combined local UDP bind [`SocketAddr`] (`bind_ip:port`).
    #[must_use]
    pub const fn bind_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_ip, self.port)
    }

    /// Look up the last value assigned to `name` via `+set` (case-insensitive).
    #[must_use]
    pub fn cvar(&self, name: &str) -> Option<&str> {
        self.cvars
            .iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, val)| val.as_str())
    }

    /// Build a [`LocalServerConfig`] reflecting the parsed CLI arguments.
    #[must_use]
    pub fn to_local_server_config(&self) -> LocalServerConfig {
        LocalServerConfig {
            max_clients: self.max_clients,
            sv_fps: self.sv_fps,
            hostname: self.hostname.clone(),
            map_name: self.map.clone().unwrap_or_default(),
            password: self.password.clone(),
            allow_cheats: self.cheats,
            gametype: self.gametype,
            pure_mode: self.pure_mode,
            ..LocalServerConfig::default()
        }
    }

    /// Build a [`NativeGameConfig`] reflecting the parsed CLI arguments.
    #[must_use]
    pub fn to_native_game_config(&self) -> NativeGameConfig {
        NativeGameConfig {
            map_name: self.map.clone().unwrap_or_default(),
            gametype: self.gametype,
            max_clients: self.max_clients,
            ..NativeGameConfig::default()
        }
    }

    /// Build a [`QvmGameConfig`] reflecting the parsed CLI arguments.
    #[must_use]
    pub fn to_qvm_game_config(&self) -> QvmGameConfig {
        QvmGameConfig {
            map_name: self.map.clone().unwrap_or_default(),
            gametype: self.gametype,
            max_clients: self.max_clients,
            sv_fps: self.sv_fps,
            hostname: self.hostname.clone(),
            allow_cheats: self.cheats,
            password: self.password.clone(),
            fs_game: self.fs_game.clone().unwrap_or_default(),
            ..QvmGameConfig::default()
        }
    }

    /// Return whether these launch arguments should run the `vm/qagame.qvm`
    /// backend against `paks`.
    ///
    /// Returns `true` when `--vm-game` / `+set sv_vm_game 1` is active, or
    /// when a custom `fs_game` mod is configured and `paks` provides
    /// `vm/qagame.qvm` (unless `sv_vm_game 0` was explicitly set). Defaults to
    /// `false` so standard launches use the native Rust backend.
    #[must_use]
    pub fn should_use_qvm_game(&self, paks: &PakSet) -> bool {
        if self.vm_game.is_qvm() {
            return true;
        }
        if self.cvar("sv_vm_game").is_some() {
            return false;
        }
        self.fs_game.is_some() && pak_set_has_qagame_qvm(paks)
    }

    fn parse_long_flag(&mut self, tokens: &[String], idx: usize) -> Result<usize, DedicatedError> {
        let token = &tokens[idx];
        let (flag, inline_val) = match token.split_once('=') {
            Some((name, val)) => (name, Some(val)),
            None => (token.as_str(), None),
        };

        if flag == "--vm-game" {
            return self.parse_vm_game_flag(tokens, idx, inline_val);
        }

        let (value, next_idx) = if let Some(val) = inline_val {
            (val.to_owned(), idx + 1)
        } else {
            let Some(next) = tokens.get(idx + 1) else {
                return Err(DedicatedError::InvalidArgs(format!(
                    "missing value for {flag}"
                )));
            };
            (next.clone(), idx + 2)
        };

        match flag {
            "--port" => {
                self.port = parse_port(&value, flag)?;
            }
            "--bind" => {
                self.bind_ip = parse_ip_addr(&value, flag)?;
            }
            "--maxclients" => {
                self.max_clients = parse_max_clients(&value, flag)?;
            }
            "--hostname" => {
                if value.is_empty() {
                    return Err(DedicatedError::InvalidArgs(
                        "--hostname cannot be empty".to_owned(),
                    ));
                }
                self.hostname = value;
            }
            "--sv-fps" => {
                self.sv_fps = parse_sv_fps(&value, flag)?;
            }
            "--basedir" => {
                if value.is_empty() {
                    return Err(DedicatedError::InvalidArgs(
                        "--basedir cannot be empty".to_owned(),
                    ));
                }
                self.basedir = Some(PathBuf::from(value));
            }
            "--rcon-password" => {
                self.rcon_password = (!value.is_empty()).then_some(value);
            }
            "--master" => {
                if value.is_empty() {
                    return Err(DedicatedError::InvalidArgs(
                        "--master cannot be empty".to_owned(),
                    ));
                }
                self.master_servers.push(value);
            }
            _ => {
                return Err(DedicatedError::InvalidArgs(format!(
                    "unknown option {flag:?}"
                )));
            }
        }

        Ok(next_idx)
    }

    fn parse_vm_game_flag(
        &mut self,
        tokens: &[String],
        idx: usize,
        inline_val: Option<&str>,
    ) -> Result<usize, DedicatedError> {
        if let Some(val) = inline_val {
            self.vm_game = parse_vm_game_mode(val, "--vm-game")?;
            return Ok(idx + 1);
        }
        if let Some(next) = tokens.get(idx + 1)
            && !is_directive_token(next)
            && let Ok(mode) = parse_vm_game_mode(next, "--vm-game")
        {
            self.vm_game = mode;
            return Ok(idx + 2);
        }
        self.vm_game = VmGameMode::Qvm;
        Ok(idx + 1)
    }

    fn parse_plus_command(
        &mut self,
        tokens: &[String],
        idx: usize,
    ) -> Result<usize, DedicatedError> {
        let raw_cmd = &tokens[idx];
        let cmd_name = &raw_cmd[1..];
        if cmd_name.is_empty() {
            return Err(DedicatedError::InvalidArgs(
                "empty '+' startup command".to_owned(),
            ));
        }

        let lower = cmd_name.to_ascii_lowercase();
        match lower.as_str() {
            "set" | "seta" | "sets" | "setu" => self.parse_plus_set(tokens, idx),
            "map" | "devmap" | "spmap" | "spdevmap" => self.parse_plus_map(tokens, idx, &lower),
            "exec" => self.parse_plus_exec(tokens, idx),
            _ => {
                let mut cursor = idx + 1;
                let mut command_line = cmd_name.to_owned();
                while let Some(arg) = tokens.get(cursor) {
                    if is_directive_token(arg) {
                        break;
                    }
                    command_line.push(' ');
                    command_line.push_str(arg);
                    cursor += 1;
                }
                self.startup_commands.push(command_line);
                Ok(cursor)
            }
        }
    }

    fn parse_plus_set(&mut self, tokens: &[String], idx: usize) -> Result<usize, DedicatedError> {
        let Some(cvar_name) = tokens.get(idx + 1) else {
            return Err(DedicatedError::InvalidArgs(format!(
                "missing cvar name after {}",
                tokens[idx]
            )));
        };
        if cvar_name.is_empty() || is_directive_token(cvar_name) {
            return Err(DedicatedError::InvalidArgs(format!(
                "invalid cvar name {cvar_name:?} after {}",
                tokens[idx]
            )));
        }

        let Some(first_val) = tokens.get(idx + 2) else {
            return Err(DedicatedError::InvalidArgs(format!(
                "missing value for cvar {cvar_name:?}"
            )));
        };
        if is_directive_token(first_val) {
            return Err(DedicatedError::InvalidArgs(format!(
                "missing value for cvar {cvar_name:?} before {first_val:?}"
            )));
        }

        let mut value = first_val.clone();
        let mut cursor = idx + 3;
        while let Some(extra) = tokens.get(cursor) {
            if is_directive_token(extra) {
                break;
            }
            value.push(' ');
            value.push_str(extra);
            cursor += 1;
        }

        self.apply_known_cvar(cvar_name, &value)?;
        self.cvars.push((cvar_name.clone(), value));
        Ok(cursor)
    }

    fn parse_plus_map(
        &mut self,
        tokens: &[String],
        idx: usize,
        cmd_lower: &str,
    ) -> Result<usize, DedicatedError> {
        let Some(map_name) = tokens.get(idx + 1) else {
            return Err(DedicatedError::InvalidArgs(format!(
                "missing map name after +{cmd_lower}"
            )));
        };
        if map_name.is_empty() || is_directive_token(map_name) {
            return Err(DedicatedError::InvalidArgs(format!(
                "invalid map name {map_name:?} after +{cmd_lower}"
            )));
        }

        let mode = MapCommandMode::from_command_name(cmd_lower).unwrap_or(MapCommandMode::Map);
        let plan = parse_map_command(&[map_name.as_str()], mode)
            .map_err(|err| DedicatedError::InvalidArgs(err.to_string()))?;

        self.map = Some(plan.map_name);
        if plan.cheats {
            self.cheats = CheatPolicy::Enabled;
        }
        if let Some(gametype) = plan.forced_gametype {
            self.gametype = gametype;
        }
        if let Some(max_clients) = plan.latched_max_clients {
            self.max_clients = max_clients;
        }

        Ok(idx + 2)
    }

    fn parse_plus_exec(&mut self, tokens: &[String], idx: usize) -> Result<usize, DedicatedError> {
        let Some(cfg_name) = tokens.get(idx + 1) else {
            return Err(DedicatedError::InvalidArgs(
                "missing config file after +exec".to_owned(),
            ));
        };
        if cfg_name.is_empty() || is_directive_token(cfg_name) {
            return Err(DedicatedError::InvalidArgs(format!(
                "invalid config file {cfg_name:?} after +exec"
            )));
        }
        self.exec_configs.push(cfg_name.clone());
        Ok(idx + 2)
    }

    fn apply_known_cvar(&mut self, name: &str, value: &str) -> Result<(), DedicatedError> {
        match name.to_ascii_lowercase().as_str() {
            "sv_hostname" => {
                if !value.is_empty() {
                    value.clone_into(&mut self.hostname);
                }
            }
            "sv_maxclients" => {
                self.max_clients = parse_max_clients(value, "sv_maxclients")?;
            }
            "sv_fps" => {
                self.sv_fps = parse_sv_fps(value, "sv_fps")?;
            }
            "net_port" | "net_port6" => {
                self.port = parse_port(value, name)?;
            }
            "net_ip" | "net_ip6" => {
                if !value.is_empty() {
                    self.bind_ip = parse_ip_addr(value, name)?;
                }
            }
            "fs_basepath" => {
                if !value.is_empty() {
                    self.basedir = Some(PathBuf::from(value));
                }
            }
            "rconpassword" | "sv_rconpassword" => {
                self.rcon_password = (!value.is_empty()).then(|| value.to_owned());
            }
            "g_password" => {
                let active = !value.is_empty() && !value.eq_ignore_ascii_case("none");
                self.password = active.then(|| value.to_owned());
            }
            "g_gametype" => {
                self.gametype = value.parse::<i32>().map_err(|err| {
                    DedicatedError::InvalidArgs(format!("invalid g_gametype {value:?}: {err}"))
                })?;
            }
            "sv_pure" => {
                let raw = value.parse::<i32>().map_err(|err| {
                    DedicatedError::InvalidArgs(format!("invalid sv_pure {value:?}: {err}"))
                })?;
                self.pure_mode = if raw == 0 {
                    PureMode::Disabled
                } else {
                    PureMode::Enabled
                };
            }
            "sv_cheats" => {
                let raw = value.parse::<i32>().map_err(|err| {
                    DedicatedError::InvalidArgs(format!("invalid sv_cheats {value:?}: {err}"))
                })?;
                self.cheats = if raw == 0 {
                    CheatPolicy::Disabled
                } else {
                    CheatPolicy::Enabled
                };
            }
            "sv_vm_game" => {
                self.vm_game = parse_vm_game_mode(value, "sv_vm_game")?;
            }
            "fs_game" => {
                let is_mod = !value.is_empty() && !value.eq_ignore_ascii_case("baseq3");
                self.fs_game = is_mod.then(|| value.to_owned());
            }
            "sv_master1" | "sv_master2" | "sv_master3" | "sv_master4" | "sv_master5"
                if !value.is_empty() =>
            {
                self.master_servers.push(value.to_owned());
            }
            _ => {}
        }
        Ok(())
    }
}

fn is_directive_token(token: &str) -> bool {
    token.starts_with('+') || token.starts_with("--")
}

fn parse_port(value: &str, label: &str) -> Result<u16, DedicatedError> {
    value
        .parse::<u16>()
        .map_err(|err| DedicatedError::InvalidArgs(format!("invalid {label} {value:?}: {err}")))
}

fn parse_vm_game_mode(value: &str, label: &str) -> Result<VmGameMode, DedicatedError> {
    if value.eq_ignore_ascii_case("true") {
        return Ok(VmGameMode::Qvm);
    }
    if value.eq_ignore_ascii_case("false") {
        return Ok(VmGameMode::Native);
    }
    let raw = value
        .parse::<i32>()
        .map_err(|err| DedicatedError::InvalidArgs(format!("invalid {label} {value:?}: {err}")))?;
    Ok(if raw == 0 {
        VmGameMode::Native
    } else {
        VmGameMode::Qvm
    })
}

fn parse_ip_addr(value: &str, label: &str) -> Result<IpAddr, DedicatedError> {
    if value.eq_ignore_ascii_case("localhost") {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    value
        .parse::<IpAddr>()
        .map_err(|err| DedicatedError::InvalidArgs(format!("invalid {label} {value:?}: {err}")))
}

fn parse_max_clients(value: &str, label: &str) -> Result<usize, DedicatedError> {
    let parsed = value
        .parse::<usize>()
        .map_err(|err| DedicatedError::InvalidArgs(format!("invalid {label} {value:?}: {err}")))?;
    if !(1..=MAX_CLIENTS).contains(&parsed) {
        return Err(DedicatedError::InvalidArgs(format!(
            "{label} must be between 1 and {MAX_CLIENTS}, got {parsed}"
        )));
    }
    Ok(parsed)
}

fn parse_sv_fps(value: &str, label: &str) -> Result<i32, DedicatedError> {
    let parsed = value
        .parse::<i32>()
        .map_err(|err| DedicatedError::InvalidArgs(format!("invalid {label} {value:?}: {err}")))?;
    if !(1..=MAX_SV_FPS).contains(&parsed) {
        return Err(DedicatedError::InvalidArgs(format!(
            "{label} must be between 1 and {MAX_SV_FPS}, got {parsed}"
        )));
    }
    Ok(parsed)
}

fn parse_master_socket_addr(entry: &str) -> Option<SocketAddr> {
    if let Ok(sock) = entry.parse::<SocketAddr>() {
        return Some(sock);
    }
    if let Ok(ip) = entry.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, DEFAULT_MASTER_PORT));
    }
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QuoteMode {
    None,
    Double,
    Single,
}

fn tokenize_command_line(input: &str) -> Result<Vec<String>, DedicatedError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote = QuoteMode::None;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            QuoteMode::None => match ch {
                c if c.is_ascii_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                '"' => {
                    in_token = true;
                    quote = QuoteMode::Double;
                }
                '\'' => {
                    in_token = true;
                    quote = QuoteMode::Single;
                }
                other => {
                    in_token = true;
                    current.push(other);
                }
            },
            QuoteMode::Double => match ch {
                '"' => {
                    quote = QuoteMode::None;
                }
                '\\' => {
                    if let Some(&next) = chars.peek()
                        && (next == '"' || next == '\\')
                    {
                        let _ = chars.next();
                        current.push(next);
                    } else {
                        current.push('\\');
                    }
                }
                other => current.push(other),
            },
            QuoteMode::Single => {
                if ch == '\'' {
                    quote = QuoteMode::None;
                } else {
                    current.push(ch);
                }
            }
        }
    }

    match quote {
        QuoteMode::Double => {
            return Err(DedicatedError::InvalidArgs(
                "unterminated double quote in command line".to_owned(),
            ));
        }
        QuoteMode::Single => {
            return Err(DedicatedError::InvalidArgs(
                "unterminated single quote in command line".to_owned(),
            ));
        }
        QuoteMode::None => {}
    }

    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

// ============================================================================
// Tick Statistics & Live UDP Dedicated Server Runner
// ============================================================================

/// Per-poll telemetry returned by [`DedicatedServerRunner::poll_and_step`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DedicatedTickStats {
    /// Number of UDP datagrams drained from the socket during this poll.
    pub packets_received: usize,
    /// Total UDP datagrams transmitted during this poll (responses, snapshots, heartbeats).
    pub packets_sent: usize,
    /// Number of fixed server simulation ticks executed during this poll.
    pub frames_stepped: u32,
    /// Number of currently active (`CS_ACTIVE`) clients after this poll.
    pub active_clients: usize,
    /// Number of master-server heartbeat packets transmitted during this poll.
    pub heartbeats_sent: usize,
}

struct RecvBuffer(Vec<u8>);

impl fmt::Debug for RecvBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecvBuffer(len={})", self.0.len())
    }
}

/// Live UDP dedicated Quake III server host bridging [`LocalServer`] with a
/// non-blocking `std::net::UdpSocket`, remote `rcon` handling, and periodic
/// master-server heartbeat scheduling.
#[derive(Debug)]
pub struct DedicatedServerRunner {
    socket: UdpSocket,
    server: LocalServer,
    master_servers: Vec<SocketAddr>,
    heartbeat_timer_ms: i32,
    heartbeat_interval_ms: i32,
    last_tick_ms: i32,
    has_ticked: bool,
    total_packets_in: u64,
    total_packets_out: u64,
    shutdown_requested: bool,
    rcon_password: Option<String>,
    rcon_addr_limiter: AddressRateLimiter,
    rcon_bad_bucket: RateBucket,
    recv_buf: RecvBuffer,
}

/// Bind a non-blocking UDP socket on `bind_ip:base_port`, probing up to
/// `max_attempts` sequential ports (`base_port..base_port + max_attempts`) on
/// `AddrInUse` (matching `NET_OpenIP` in `code/qcommon/net_ip.c`).
///
/// When `base_port == 0`, binds an OS-assigned ephemeral port once without probing.
///
/// # Errors
///
/// Returns [`DedicatedError::BindFailed`] if every candidate port fails to bind
/// or cannot be switched into non-blocking mode.
pub fn bind_udp_with_port_fallback(
    bind_ip: IpAddr,
    base_port: u16,
    max_attempts: u16,
) -> Result<UdpSocket, DedicatedError> {
    let attempts = if base_port == 0 {
        1
    } else {
        max_attempts.max(1)
    };
    let mut last_err: Option<(SocketAddr, io::Error)> = None;

    for offset in 0..attempts {
        let Some(port) = base_port.checked_add(offset) else {
            break;
        };
        let candidate = SocketAddr::new(bind_ip, port);
        match UdpSocket::bind(candidate) {
            Ok(socket) => {
                socket
                    .set_nonblocking(true)
                    .map_err(|source| DedicatedError::BindFailed {
                        addr: candidate,
                        source,
                    })?;
                return Ok(socket);
            }
            Err(source) if source.kind() == io::ErrorKind::AddrInUse => {
                last_err = Some((candidate, source));
            }
            Err(source) => {
                return Err(DedicatedError::BindFailed {
                    addr: candidate,
                    source,
                });
            }
        }
    }

    let (addr, source) = last_err.unwrap_or_else(|| {
        (
            SocketAddr::new(bind_ip, base_port),
            io::Error::new(io::ErrorKind::AddrInUse, "no available UDP port in range"),
        )
    });
    Err(DedicatedError::BindFailed { addr, source })
}

impl DedicatedServerRunner {
    /// Bind a non-blocking UDP socket at `bind_addr` (including `127.0.0.1:0`
    /// for ephemeral test ports) and attach `server`.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::BindFailed`] if the OS socket cannot be bound
    /// or switched into non-blocking mode.
    pub fn bind_with_local_server(
        bind_addr: SocketAddr,
        server: LocalServer,
    ) -> Result<Self, DedicatedError> {
        let socket = bind_udp_with_port_fallback(bind_addr.ip(), bind_addr.port(), 1)?;
        Ok(Self::from_bound_socket(socket, server))
    }

    /// Bind a non-blocking UDP socket on `bind_ip:base_port` with sequential port
    /// fallback (`base_port..base_port + max_attempts`) on `AddrInUse`, matching
    /// `NET_OpenIP` so multiple Quake III instances on the same host never collide.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::BindFailed`] if no candidate port can be bound.
    pub fn bind_with_port_fallback(
        bind_ip: IpAddr,
        base_port: u16,
        max_attempts: u16,
        server: LocalServer,
    ) -> Result<Self, DedicatedError> {
        let socket = bind_udp_with_port_fallback(bind_ip, base_port, max_attempts)?;
        Ok(Self::from_bound_socket(socket, server))
    }

    fn from_bound_socket(socket: UdpSocket, server: LocalServer) -> Self {
        Self {
            socket,
            server,
            master_servers: Vec::new(),
            heartbeat_timer_ms: 0,
            heartbeat_interval_ms: MASTER_HEARTBEAT_MSEC,
            last_tick_ms: 0,
            has_ticked: false,
            total_packets_in: 0,
            total_packets_out: 0,
            shutdown_requested: false,
            rcon_password: None,
            rcon_addr_limiter: AddressRateLimiter::new(
                OOB_ADDR_RATE_BURST,
                OOB_ADDR_RATE_PERIOD_MS,
            ),
            rcon_bad_bucket: RateBucket::new(OOB_ADDR_RATE_BURST, OOB_ADDR_RATE_PERIOD_MS),
            recv_buf: RecvBuffer(vec![0_u8; MAX_UDP_PACKET_SIZE]),
        }
    }

    /// Spawn a [`LocalServer`] from in-memory BSP bytes using parsed CLI
    /// [`DedicatedLaunchArgs`] and bind the configured UDP socket.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::InvalidArgs`] if `args.map` is missing,
    /// [`DedicatedError::ServerError`] if the BSP or QVM fails to load, or
    /// [`DedicatedError::BindFailed`] if socket binding fails.
    pub fn bind_from_args_with_bsp(
        args: &DedicatedLaunchArgs,
        bsp_bytes: &[u8],
        qvm_bytes: Option<&[u8]>,
    ) -> Result<Self, DedicatedError> {
        let map_name = args.map.as_deref().ok_or_else(|| {
            DedicatedError::InvalidArgs("missing +map <mapname> argument".to_owned())
        })?;
        let server = LocalServer::spawn_from_bsp_bytes(
            map_name,
            bsp_bytes,
            qvm_bytes,
            args.to_local_server_config(),
        )?;
        let mut runner = Self::bind_with_local_server(args.bind_addr(), server)?;
        runner.apply_launch_args(args);
        Ok(runner)
    }

    /// Spawn a [`LocalServer`] from a [`PakSet`] using parsed CLI
    /// [`DedicatedLaunchArgs`] and bind the configured UDP socket.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::InvalidArgs`] if `args.map` is missing,
    /// [`DedicatedError::ServerError`] if level loading fails, or
    /// [`DedicatedError::BindFailed`] if socket binding fails.
    pub fn bind_from_args_with_paks(
        args: &DedicatedLaunchArgs,
        paks: &PakSet,
    ) -> Result<Self, DedicatedError> {
        let map_name = args.map.as_deref().ok_or_else(|| {
            DedicatedError::InvalidArgs("missing +map <mapname> argument".to_owned())
        })?;
        let server =
            LocalServer::spawn_from_pak_set(map_name, paks, args.to_local_server_config())?;
        let mut runner = Self::bind_with_local_server(args.bind_addr(), server)?;
        runner.apply_launch_args(args);
        Ok(runner)
    }

    fn apply_launch_args(&mut self, args: &DedicatedLaunchArgs) {
        self.rcon_password.clone_from(&args.rcon_password);
        for master in &args.master_servers {
            if let Some(addr) = parse_master_socket_addr(master) {
                self.add_master_server(addr);
            }
        }
    }

    /// Return the actual bound local UDP socket address (resolving port `0`).
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::IoError`] if querying the OS socket address fails.
    pub fn local_addr(&self) -> Result<SocketAddr, DedicatedError> {
        self.socket.local_addr().map_err(DedicatedError::IoError)
    }

    /// Drain all pending UDP datagrams, step [`LocalServer::run_frame`], transmit
    /// generated outbound packets and snapshots, and emit periodic master-server
    /// heartbeats (`"heartbeat QuakeArena-1\n"`).
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::IoError`] on non-recoverable UDP socket errors.
    pub fn poll_and_step(
        &mut self,
        now_ms: i32,
        dt_ms: i32,
    ) -> Result<DedicatedTickStats, DedicatedError> {
        let mut packets_received = 0_usize;
        let mut packets_sent = 0_usize;

        for _ in 0..MAX_PACKETS_PER_POLL {
            let (len, from_sock) = match self.socket.recv_from(&mut self.recv_buf.0) {
                Ok(pair) => pair,
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(DedicatedError::IoError(err)),
            };

            packets_received = packets_received.saturating_add(1);
            self.total_packets_in = self.total_packets_in.saturating_add(1);

            let from_adr = socket_addr_to_net_adr(from_sock);
            let outbound = self.dispatch_incoming_datagram(from_adr, len, now_ms);
            packets_sent = packets_sent.saturating_add(self.send_outbound_datagrams(&outbound)?);
        }

        let prev_svs_time = self.server.svs_time();
        let frame_msec = (1_000 / self.server.config().sv_fps.max(1)).max(1);
        let frame_outbound = self.server.run_frame(dt_ms);
        let delta_svs = self.server.svs_time().saturating_sub(prev_svs_time);
        let frames_stepped = if delta_svs > 0 {
            u32::try_from(delta_svs / frame_msec).unwrap_or(0)
        } else {
            0
        };
        packets_sent = packets_sent.saturating_add(self.send_outbound_datagrams(&frame_outbound)?);

        let heartbeats_sent = self.maybe_send_periodic_heartbeats(now_ms, dt_ms)?;
        packets_sent = packets_sent.saturating_add(heartbeats_sent);

        self.last_tick_ms = now_ms;
        self.has_ticked = true;

        Ok(DedicatedTickStats {
            packets_received,
            packets_sent,
            frames_stepped,
            active_clients: self.server.active_client_count(),
            heartbeats_sent,
        })
    }

    /// Emit `"heartbeat flatline\n"` OOB packets to all configured master
    /// servers and mark the runner as shutting down (`SV_MasterShutdown`).
    ///
    /// Returns the number of flatline packets successfully sent.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::IoError`] if sending a UDP datagram fails.
    pub fn send_shutdown_heartbeats(&mut self) -> Result<usize, DedicatedError> {
        self.shutdown_requested = true;
        self.send_master_heartbeat_token(FLATLINE_TOKEN)
    }

    /// Execute a server operator console command via [`LocalServer::execute_console_command`].
    ///
    /// Commands such as `heartbeat` and `killserver` also update the runner's
    /// master-heartbeat timer and shutdown state accordingly.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::ServerError`] if the command is invalid or the
    /// underlying server is not running.
    pub fn execute_command(
        &mut self,
        cmd: &str,
        now_ms: i32,
    ) -> Result<Vec<String>, DedicatedError> {
        let output = self.server.execute_console_command(cmd, now_ms)?;
        if cmd
            .split_whitespace()
            .next()
            .is_some_and(|verb| verb.eq_ignore_ascii_case("heartbeat"))
        {
            self.force_heartbeat();
        }
        if self.server.lifecycle_state() == ServerLifecycleState::Dead {
            self.shutdown_requested = true;
        }
        Ok(output)
    }

    /// Register a master server UDP address if not already present.
    pub fn add_master_server(&mut self, addr: SocketAddr) {
        if !self.master_servers.contains(&addr) {
            self.master_servers.push(addr);
        }
    }

    /// Replace the configured list of master server UDP addresses.
    pub fn set_master_servers(&mut self, masters: Vec<SocketAddr>) {
        self.master_servers = masters;
    }

    /// Borrow configured master server UDP addresses.
    #[must_use]
    pub fn master_servers(&self) -> &[SocketAddr] {
        &self.master_servers
    }

    /// Schedule an immediate master-server heartbeat on the next [`Self::poll_and_step`].
    pub fn force_heartbeat(&mut self) {
        self.heartbeat_timer_ms = 0;
    }

    /// Milliseconds remaining until the next periodic master-server heartbeat.
    #[must_use]
    pub const fn heartbeat_timer_ms(&self) -> i32 {
        self.heartbeat_timer_ms
    }

    /// Configured periodic master-server heartbeat interval in milliseconds.
    #[must_use]
    pub const fn heartbeat_interval_ms(&self) -> i32 {
        self.heartbeat_interval_ms
    }

    /// Override the periodic master-server heartbeat interval (clamped to `>= 1` ms).
    pub fn set_heartbeat_interval_ms(&mut self, interval_ms: i32) {
        self.heartbeat_interval_ms = interval_ms.max(1);
    }

    /// Timestamp passed to the most recent [`Self::poll_and_step`] call.
    #[must_use]
    pub const fn last_tick_ms(&self) -> i32 {
        self.last_tick_ms
    }

    /// Cumulative UDP datagrams received since binding.
    #[must_use]
    pub const fn total_packets_in(&self) -> u64 {
        self.total_packets_in
    }

    /// Cumulative UDP datagrams sent since binding.
    #[must_use]
    pub const fn total_packets_out(&self) -> u64 {
        self.total_packets_out
    }

    /// Whether a clean shutdown has been requested.
    #[must_use]
    pub const fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested
    }

    /// Mark the dedicated runner for clean shutdown.
    pub fn request_shutdown(&mut self) {
        self.shutdown_requested = true;
    }

    /// Configure or clear the remote `rcon` password (`sv_rconPassword`).
    pub fn set_rcon_password(&mut self, password: Option<String>) {
        self.rcon_password = password.filter(|pw| !pw.is_empty());
    }

    /// Borrow the active `rcon` password, if configured.
    #[must_use]
    pub fn rcon_password(&self) -> Option<&str> {
        self.rcon_password.as_deref()
    }

    /// Borrow the underlying [`LocalServer`].
    #[must_use]
    pub const fn server(&self) -> &LocalServer {
        &self.server
    }

    /// Mutably borrow the underlying [`LocalServer`].
    #[must_use]
    pub fn server_mut(&mut self) -> &mut LocalServer {
        &mut self.server
    }

    /// Borrow the bound non-blocking [`UdpSocket`].
    #[must_use]
    pub const fn socket(&self) -> &UdpSocket {
        &self.socket
    }

    fn dispatch_incoming_datagram(
        &mut self,
        from: NetAdr,
        len: usize,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        let packet_len = len.min(self.recv_buf.0.len());
        if is_oob_packet(&self.recv_buf.0[..packet_len])
            && let Some(OobRequest::Rcon { password, command }) =
                parse_oob_packet(&self.recv_buf.0[..packet_len])
        {
            return self.handle_rcon(from, &password, &command, now_ms);
        }

        self.server
            .handle_packet(from, &self.recv_buf.0[..packet_len], now_ms)
    }

    fn handle_rcon(
        &mut self,
        from: NetAdr,
        password: &str,
        command: &str,
        now_ms: i32,
    ) -> Vec<OutboundDatagram> {
        if self.rcon_addr_limiter.check_address(from, now_ms) == RateDecision::Limited {
            return Vec::new();
        }

        let Some(expected) = self.rcon_password.as_deref().filter(|pw| !pw.is_empty()) else {
            if self.rcon_bad_bucket.check(now_ms) == RateDecision::Limited {
                return Vec::new();
            }
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nNo rconpassword set on the server.\n"),
            }];
        };

        if password != expected {
            if self.rcon_bad_bucket.check(now_ms) == RateDecision::Limited {
                return Vec::new();
            }
            return vec![OutboundDatagram {
                to: from,
                payload: format_oob_packet("print\nBad rconpassword.\n"),
            }];
        }

        let reply_body = match self.execute_command(command, now_ms) {
            Ok(lines) => {
                let mut joined = lines.join("\n");
                if !joined.is_empty() {
                    joined.push('\n');
                }
                truncate_utf8(&joined, RCON_OUTPUT_MAX_BYTES).to_owned()
            }
            Err(err) => {
                let msg = format!("{err}\n");
                truncate_utf8(&msg, RCON_OUTPUT_MAX_BYTES).to_owned()
            }
        };

        vec![OutboundDatagram {
            to: from,
            payload: format_oob_packet(&format!("print\n{reply_body}")),
        }]
    }

    fn maybe_send_periodic_heartbeats(
        &mut self,
        now_ms: i32,
        dt_ms: i32,
    ) -> Result<usize, DedicatedError> {
        if self.shutdown_requested
            || self.server.lifecycle_state() != ServerLifecycleState::Game
            || self.master_servers.is_empty()
        {
            return Ok(0);
        }

        let elapsed_ms = if self.has_ticked {
            let wall_delta = now_ms.saturating_sub(self.last_tick_ms).max(0);
            wall_delta.max(dt_ms.max(0))
        } else {
            0
        };

        self.heartbeat_timer_ms = self.heartbeat_timer_ms.saturating_sub(elapsed_ms);
        if self.heartbeat_timer_ms > 0 {
            return Ok(0);
        }

        let sent = self.send_master_heartbeat_token(HEARTBEAT_TOKEN)?;
        self.heartbeat_timer_ms = self.heartbeat_interval_ms;
        Ok(sent)
    }

    fn send_master_heartbeat_token(&mut self, token: &str) -> Result<usize, DedicatedError> {
        if self.master_servers.is_empty() {
            return Ok(0);
        }
        let payload = format_heartbeat_packet(token);
        let mut sent = 0_usize;
        let masters = self.master_servers.clone();
        for addr in masters {
            if self.send_udp_bytes(&payload, addr)? {
                sent = sent.saturating_add(1);
            }
        }
        Ok(sent)
    }

    fn send_outbound_datagrams(
        &mut self,
        datagrams: &[OutboundDatagram],
    ) -> Result<usize, DedicatedError> {
        let mut sent = 0_usize;
        for dgram in datagrams {
            let Some(dest) = net_adr_to_socket_addr(dgram.to) else {
                continue;
            };
            if self.send_udp_bytes(&dgram.payload, dest)? {
                sent = sent.saturating_add(1);
            }
        }
        Ok(sent)
    }

    fn send_udp_bytes(&mut self, payload: &[u8], dest: SocketAddr) -> Result<bool, DedicatedError> {
        loop {
            match self.socket.send_to(payload, dest) {
                Ok(_) => {
                    self.total_packets_out = self.total_packets_out.saturating_add(1);
                    return Ok(true);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(err) => return Err(DedicatedError::IoError(err)),
            }
        }
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

// ============================================================================
// Server Game Backend Selector (`sv_vm_game` 0 = Native, 1 = QVM)
// ============================================================================

/// Selected [`ServerGameBackend`] resolved from [`DedicatedLaunchArgs`] and a
/// [`PakSet`]: defaults to [`NativeGameBackend`] when `sv_vm_game 0` and loads
/// [`QvmGameServer`] (`vm/qagame.qvm`) when `--vm-game` / `sv_vm_game 1` (or a
/// custom `fs_game` mod providing `vm/qagame.qvm`) is active.
#[derive(Debug)]
pub enum DedicatedGameBackend {
    /// 100%-Rust native Quake III Arena game backend (`sv_vm_game 0`).
    Native(Box<NativeGameBackend>),
    /// Live `vm/qagame.qvm` game backend (`sv_vm_game 1` / `--vm-game`).
    Qvm(Box<QvmGameServer>),
}

impl DedicatedGameBackend {
    /// Spawn either [`NativeGameBackend`] or [`QvmGameServer`] from `paks`
    /// according to `args.should_use_qvm_game(paks)`.
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::InvalidArgs`] if `args.map` is missing, or
    /// [`DedicatedError::ServerError`] if BSP or `vm/qagame.qvm` loading fails.
    pub fn spawn_from_args_with_paks(
        args: &DedicatedLaunchArgs,
        paks: &PakSet,
    ) -> Result<Self, DedicatedError> {
        let map_name = args.map.as_deref().ok_or_else(|| {
            DedicatedError::InvalidArgs("missing +map <mapname> argument".to_owned())
        })?;
        if args.should_use_qvm_game(paks) {
            let qvm = QvmGameServer::spawn_from_pak_set(map_name, paks, args.to_qvm_game_config())
                .map_err(|err| DedicatedError::ServerError(err.into()))?;
            return Ok(Self::Qvm(Box::new(qvm)));
        }
        let bsp_bytes = paks
            .load_bsp(map_name)
            .map_err(|err| DedicatedError::ServerError(err.into()))?;
        let native = NativeGameBackend::from_bsp_bytes(&bsp_bytes, args.to_native_game_config())?;
        Ok(Self::Native(Box::new(native)))
    }

    /// Return `true` if this backend is running `vm/qagame.qvm`.
    #[must_use]
    pub const fn is_qvm(&self) -> bool {
        matches!(self, Self::Qvm(_))
    }

    /// Borrow the underlying [`NativeGameBackend`], if running natively.
    #[must_use]
    pub fn as_native(&self) -> Option<&NativeGameBackend> {
        match self {
            Self::Native(native) => Some(native),
            Self::Qvm(_) => None,
        }
    }

    /// Borrow the underlying [`QvmGameServer`], if running `vm/qagame.qvm`.
    #[must_use]
    pub fn as_qvm(&self) -> Option<&QvmGameServer> {
        match self {
            Self::Qvm(qvm) => Some(qvm),
            Self::Native(_) => None,
        }
    }

    /// Mutably borrow the underlying [`QvmGameServer`], if running `vm/qagame.qvm`.
    #[must_use]
    pub fn as_qvm_mut(&mut self) -> Option<&mut QvmGameServer> {
        match self {
            Self::Qvm(qvm) => Some(qvm),
            Self::Native(_) => None,
        }
    }

    /// Gracefully shut down the backend (invoking `GAME_SHUTDOWN` for QVM mode).
    ///
    /// # Errors
    ///
    /// Returns [`DedicatedError::ServerError`] if `GAME_SHUTDOWN` fails.
    pub fn shutdown(&mut self) -> Result<NativeGameSideEffects, DedicatedError> {
        match self {
            Self::Native(_) => Ok(NativeGameSideEffects::default()),
            Self::Qvm(qvm) => qvm
                .shutdown(RestartMode::Full)
                .map_err(|err| DedicatedError::ServerError(err.into())),
        }
    }
}

impl ServerGameBackend for DedicatedGameBackend {
    fn client_connect(
        &mut self,
        client_num: usize,
        userinfo: &str,
        timing: ConnectTiming,
        client_type: ClientType,
    ) -> Result<NativeGameSideEffects, String> {
        match self {
            Self::Native(native) => {
                native.client_connect(client_num, userinfo, timing, client_type)
            }
            Self::Qvm(qvm) => qvm.client_connect(client_num, userinfo, timing, client_type),
        }
    }

    fn client_begin(&mut self, client_num: usize) -> NativeGameSideEffects {
        match self {
            Self::Native(native) => native.client_begin(client_num),
            Self::Qvm(qvm) => qvm.client_begin(client_num),
        }
    }

    fn client_userinfo_changed(
        &mut self,
        client_num: usize,
        userinfo: &str,
    ) -> NativeGameSideEffects {
        match self {
            Self::Native(native) => native.client_userinfo_changed(client_num, userinfo),
            Self::Qvm(qvm) => qvm.client_userinfo_changed(client_num, userinfo),
        }
    }

    fn client_think(&mut self, client_num: usize, cmd: UserCmd) -> NativeGameSideEffects {
        match self {
            Self::Native(native) => native.client_think(client_num, cmd),
            Self::Qvm(qvm) => qvm.client_think(client_num, cmd),
        }
    }

    fn client_command(
        &mut self,
        client_num: usize,
        command_line: &str,
        cheats: CheatPolicy,
    ) -> NativeGameSideEffects {
        match self {
            Self::Native(native) => native.client_command(client_num, command_line, cheats),
            Self::Qvm(qvm) => qvm.client_command(client_num, command_line, cheats),
        }
    }

    fn client_disconnect(&mut self, client_num: usize) -> NativeGameSideEffects {
        match self {
            Self::Native(native) => native.client_disconnect(client_num),
            Self::Qvm(qvm) => qvm.client_disconnect(client_num),
        }
    }

    fn run_frame(&mut self, level_time_ms: i32) -> NativeGameSideEffects {
        match self {
            Self::Native(native) => native.run_frame(level_time_ms),
            Self::Qvm(qvm) => qvm.run_frame(level_time_ms),
        }
    }

    fn player_state(&self, client_num: usize) -> Option<&PlayerState> {
        match self {
            Self::Native(native) => native.player_state(client_num),
            Self::Qvm(qvm) => qvm.player_state(client_num),
        }
    }

    fn snapshot_entities(&self) -> Vec<NativeWorldEntity> {
        match self {
            Self::Native(native) => native.snapshot_entities(),
            Self::Qvm(qvm) => qvm.snapshot_entities(),
        }
    }

    fn initial_configstrings(&self) -> Vec<(usize, String)> {
        match self {
            Self::Native(native) => native.initial_configstrings(),
            Self::Qvm(qvm) => qvm.initial_configstrings(),
        }
    }

    fn client_score(&self, client_num: usize) -> i32 {
        match self {
            Self::Native(native) => native.client_score(client_num),
            Self::Qvm(qvm) => qvm.client_score(client_num),
        }
    }
}
