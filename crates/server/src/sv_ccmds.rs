//! Server operator console commands and server-side bot client bridge
//! ported from `code/server/sv_ccmds.c` and `code/server/sv_bot.c`.

use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr};

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::common::info_print;
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::net::{NetAdr, NetAdrType};
use ioq3_qcommon::q_math::{cross_product, dot_product, vector_ma, vector_normalize};
use ioq3_qcommon::q_shared::{q_clean_str, q_print_strlen};

/// Maximum Quake virtual path length including NUL terminator (`MAX_QPATH`).
pub const MAX_QPATH: usize = 64;

/// Maximum server client slots (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;

/// Free-for-all gametype index (`GT_FFA`).
pub const GT_FFA: i32 = 0;

/// Single-player gametype index (`GT_SINGLE_PLAYER`).
pub const GT_SINGLE_PLAYER: i32 = 2;

/// Default latched `sv_maxclients` forced by `spmap` / `spdevmap`.
pub const SINGLE_PLAYER_MAX_CLIENTS: usize = 8;

/// Default delay in seconds used by `map_restart` when omitted (`SV_MapRestart_f`).
pub const DEFAULT_MAP_RESTART_DELAY: i32 = 5;

/// Default bandwidth cap (bytes/sec) assigned to allocated bot clients (`SV_BotAllocateClient`).
pub const DEFAULT_BOT_RATE: i32 = 16384;

/// Maximum queued reliable console messages per bot client (`MAX_RELIABLE_COMMANDS`).
pub const MAX_BOT_RELIABLE_COMMANDS: usize = 64;

/// Maximum capacity of the server bot debug polygon pool (`MAX_DEBUGPOLYS`).
pub const MAX_DEBUGPOLYS: usize = 4096;

/// Maximum vertices allowed in a single bot debug polygon (`bot_debugpoly_t::points[128]`).
pub const MAX_DEBUGPOLY_POINTS: usize = 128;

/// Maximum server IP ban/exception entries (`SERVER_MAXBANS`).
pub const SERVER_MAXBANS: usize = 1024;

const DEFAULT_KICK_REASON: &str = "was kicked";
const MAX_DISPLAY_PING: i32 = 9999;

/// Map loading command variant (`map`, `devmap`, `spmap`, `spdevmap`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MapCommandMode {
    /// Standard multiplayer map transition (`map`).
    Map,
    /// Developer map transition with cheats enabled (`devmap`).
    DevMap,
    /// Single-player map transition (`spmap`).
    SpMap,
    /// Single-player developer map transition with cheats enabled (`spdevmap`).
    SpDevMap,
}

impl MapCommandMode {
    /// Parse a case-insensitive map command verb (`"map"`, `"devmap"`, `"spmap"`, `"spdevmap"`).
    #[must_use]
    pub fn from_command_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("map") {
            Some(Self::Map)
        } else if name.eq_ignore_ascii_case("devmap") {
            Some(Self::DevMap)
        } else if name.eq_ignore_ascii_case("spmap") {
            Some(Self::SpMap)
        } else if name.eq_ignore_ascii_case("spdevmap") {
            Some(Self::SpDevMap)
        } else {
            None
        }
    }

    /// Canonical lowercase console command name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::DevMap => "devmap",
            Self::SpMap => "spmap",
            Self::SpDevMap => "spdevmap",
        }
    }

    /// Whether `sv_cheats` is enabled by this command mode.
    #[must_use]
    pub const fn cheats_enabled(self) -> bool {
        matches!(self, Self::DevMap | Self::SpDevMap)
    }

    /// Whether single-player rules (`GT_SINGLE_PLAYER`, `g_doWarmup = 0`, latched
    /// `sv_maxclients = 8`) apply.
    #[must_use]
    pub const fn is_single_player(self) -> bool {
        matches!(self, Self::SpMap | Self::SpDevMap)
    }

    /// Whether existing bots should be cleared before spawning (`killBots` in `SV_Map_f`).
    #[must_use]
    pub const fn kill_bots(self) -> bool {
        matches!(self, Self::DevMap | Self::SpMap | Self::SpDevMap)
    }
}

/// Validated execution plan produced by [`parse_map_command`] (`SV_Map_f`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MapCommandPlan {
    /// Map command variant that produced this plan.
    pub mode: MapCommandMode,
    /// Validated bare map name (e.g. `"q3dm17"`).
    pub map_name: String,
    /// Expanded VFS path (`"maps/<map_name>.bsp"`).
    pub bsp_path: String,
    /// Target `sv_cheats` state (`true` for `devmap` / `spdevmap`).
    pub cheats: bool,
    /// Whether single-player rules apply (`true` for `spmap` / `spdevmap`).
    pub single_player: bool,
    /// Whether existing bots are kicked during `SV_SpawnServer`.
    pub kill_bots: bool,
    /// Forced latched `sv_maxclients` override (`Some(8)` for single-player modes).
    pub latched_max_clients: Option<usize>,
    /// Forced gametype override (`Some(GT_SINGLE_PLAYER)` for single-player modes).
    pub forced_gametype: Option<i32>,
}

/// Lifecycle state of a client slot (`clientState_t`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ClientSlotState {
    /// Unoccupied slot available for reuse (`CS_FREE`).
    #[default]
    Free,
    /// Recently disconnected slot held briefly (`CS_ZOMBIE`).
    Zombie,
    /// Connected, gamestate not yet transmitted (`CS_CONNECTED`).
    Connected,
    /// Gamestate transmitted, awaiting first usercmd (`CS_PRIMED`).
    Primed,
    /// Fully active in game (`CS_ACTIVE`).
    Active,
}

impl ClientSlotState {
    /// Returns `true` when the client slot is occupied (anything other than [`Self::Free`]).
    #[must_use]
    pub const fn is_occupied(self) -> bool {
        !matches!(self, Self::Free)
    }
}

/// Read-only summary of one server client slot used by operator console commands.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClientSlotSummary {
    /// Zero-based client slot index (`0..sv_maxclients`).
    pub slot: usize,
    /// Connection lifecycle state (`CS_*`).
    pub state: ClientSlotState,
    /// Display name, which may contain Q3 `^0`..`^7` color escapes.
    pub name: String,
    /// Current player score (`ps->persistant[PERS_SCORE]`).
    pub score: i32,
    /// Client round-trip ping in milliseconds (`cl->ping`).
    pub ping: i32,
    /// Elapsed milliseconds since the last packet (`svs.time - cl->lastPacketTime`).
    pub last_msg_ms: i32,
    /// Remote network address (`cl->netchan.remoteAddress`).
    pub address: NetAdr,
    /// Client netchan qport (`cl->netchan.qport`).
    pub qport: i32,
    /// Configured bandwidth cap in bytes per second (`cl->rate`).
    pub rate: i32,
    /// Client userinfo key/value string (`cl->userinfo`).
    pub userinfo: String,
}

impl ClientSlotSummary {
    /// Returns `true` if this client is a server-hosted bot (`NA_BOT`).
    #[must_use]
    pub const fn is_bot(&self) -> bool {
        matches!(self.address.kind, NetAdrType::Bot)
    }

    /// Returns `true` if this client is the local loopback host (`NA_LOOPBACK`).
    #[must_use]
    pub const fn is_loopback(&self) -> bool {
        matches!(self.address.kind, NetAdrType::Loopback)
    }

    /// Returns this player's name with Q3 color escape codes stripped (`Q_CleanStr`).
    #[must_use]
    pub fn clean_name(&self) -> String {
        strip_color_codes(&self.name)
    }
}

/// Whether a CIDR rule bans an address or exempts it from broader bans (`SV_AddBanToList`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BanKind {
    /// Deny connections matching the CIDR prefix (`banaddr`, `banUser`, `banClient`).
    Ban,
    /// Exempt matching addresses from bans (`exceptaddr`).
    Exception,
}

/// High-level administrative action parsed by [`dispatch_server_command`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ServerAdminAction {
    /// Kick a single client (`kick <handle>`, `kicknum <slot>`, `clientkick <slot>`).
    KickClient {
        /// Zero-based client slot to drop.
        slot: usize,
        /// Target player's display name.
        name: String,
        /// Disconnect reason broadcast to clients.
        reason: String,
    },
    /// Kick all non-host clients (`kickall`, `kick all`).
    KickAll {
        /// Zero-based slots of every non-loopback occupied client to drop.
        slots: Vec<usize>,
        /// Disconnect reason broadcast to clients.
        reason: String,
    },
    /// Kick all active bot clients (`kickbots`, `kick allbots`).
    KickBots {
        /// Zero-based slots of every bot client to drop.
        slots: Vec<usize>,
        /// Disconnect reason broadcast to clients.
        reason: String,
    },
    /// Add an IP/CIDR ban or ban exception (`banaddr`, `exceptaddr`, `banUser`, `banClient`).
    BanAddress {
        /// Target IPv4 or IPv6 address.
        address: NetAdr,
        /// CIDR prefix length (`1..=32` for IPv4, `1..=128` for IPv6).
        subnet: u8,
        /// Whether the entry is a ban or an exception.
        kind: BanKind,
    },
    /// Broadcast a console chat message to all clients (`say <text>`).
    Say {
        /// Chat body text (without the `"console: "` prefix).
        message: String,
    },
    /// Send a private console chat message to one client (`tell <slot> <text>`, `sayto <name> <text>`).
    Tell {
        /// Zero-based recipient slot.
        slot: usize,
        /// Recipient player's display name.
        target_name: String,
        /// Chat body text.
        message: String,
    },
    /// Restart the current level after an optional delay (`map_restart [delay]`).
    MapRestart {
        /// Warmup countdown delay in seconds (defaults to [`DEFAULT_MAP_RESTART_DELAY`]).
        delay_seconds: i32,
    },
    /// Shut down the running server (`killserver`).
    KillServer,
    /// Trigger an immediate master-server heartbeat (`heartbeat`).
    Heartbeat,
    /// Print `CVAR_SERVERINFO` settings (`serverinfo`).
    ServerInfo,
    /// Print `CVAR_SYSTEMINFO` settings (`systeminfo`).
    SystemInfo,
    /// Dump a client's userinfo settings (`dumpuser <handle>`).
    DumpUser {
        /// Zero-based client slot.
        slot: usize,
        /// Target player's display name.
        name: String,
        /// Raw userinfo string to display via [`format_dump_user`].
        userinfo: String,
    },
    /// Load a new map (`map`, `devmap`, `spmap`, `spdevmap`).
    LoadMap(MapCommandPlan),
    /// Print the formatted server status table (`status`).
    Status,
}

/// Errors produced while validating or dispatching server console commands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ServerCmdError {
    /// Input command line was empty or contained only whitespace/comments.
    EmptyCommand,
    /// Command verb was not a recognized server operator command.
    UnknownCommand(String),
    /// A required command argument was missing.
    MissingArgument {
        /// Command name that was invoked.
        command: String,
        /// Expected command usage string.
        usage: &'static str,
    },
    /// Too many arguments were provided for a fixed-arity command.
    TooManyArguments {
        /// Command name that was invoked.
        command: String,
        /// Expected command usage string.
        usage: &'static str,
    },
    /// Map name was empty, contained illegal path characters, or exceeded `MAX_QPATH`.
    InvalidMapName(String),
    /// Numeric slot token was not a valid non-negative integer (`SV_GetPlayerByNum`).
    InvalidSlotNumber(String),
    /// No active client matched the given slot ID or player name.
    PlayerNotFound(String),
    /// Attempted to kick or ban the local loopback host player.
    CannotKickHost {
        /// Slot index of the protected host player.
        slot: usize,
    },
    /// IP address or CIDR prefix specification could not be parsed.
    InvalidAddress(String),
    /// Attempted to IP-ban a client not connected over IPv4/IPv6 (e.g. bot or loopback).
    NonInternetAddress {
        /// Slot index of the non-internet client.
        slot: usize,
    },
    /// Numeric parameter failed validation (e.g. negative or non-numeric `map_restart` delay).
    InvalidNumber {
        /// Logical name of the parameter.
        parameter: &'static str,
        /// Raw token that failed to parse.
        value: String,
    },
}

impl fmt::Display for ServerCmdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCommand => f.write_str("empty server command"),
            Self::UnknownCommand(cmd) => write!(f, "unknown server command: {cmd}"),
            Self::MissingArgument { command, usage } => {
                write!(f, "missing argument for '{command}'; usage: {usage}")
            }
            Self::TooManyArguments { command, usage } => {
                write!(f, "too many arguments for '{command}'; usage: {usage}")
            }
            Self::InvalidMapName(name) => write!(f, "invalid map name: {name:?}"),
            Self::InvalidSlotNumber(slot) => write!(f, "bad slot number: {slot}"),
            Self::PlayerNotFound(handle) => write!(f, "player {handle} is not on the server"),
            Self::CannotKickHost { slot } => {
                write!(f, "cannot kick host player in slot {slot}")
            }
            Self::InvalidAddress(addr) => write!(f, "invalid network address: {addr}"),
            Self::NonInternetAddress { slot } => {
                write!(
                    f,
                    "can ban players connected via the internet only (slot {slot})"
                )
            }
            Self::InvalidNumber { parameter, value } => {
                write!(f, "invalid {parameter}: {value:?}")
            }
        }
    }
}

impl std::error::Error for ServerCmdError {}

/// Strip Q3 color escape codes (`^0`..`^7`, `^[A-Za-z0-9]`) and non-printable bytes
/// from `input`, matching `Q_CleanStr`.
#[must_use]
pub fn strip_color_codes(input: &str) -> String {
    let mut bytes = input.as_bytes().to_vec();
    let new_len = q_clean_str(&mut bytes);
    bytes.truncate(new_len);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Compute the visible character width of `input` excluding Q3 color escapes (`SV_Strlen`).
#[must_use]
pub fn visible_str_len(input: &str) -> usize {
    usize::try_from(q_print_strlen(Some(input.as_bytes()))).unwrap_or(0)
}

/// Validate and plan a `map`, `devmap`, `spmap`, or `spdevmap` command (`SV_Map_f`).
///
/// `args` contains the arguments following the command verb (typically `&[map_name]`).
///
/// # Errors
///
/// Returns [`ServerCmdError::MissingArgument`] when `args` is empty, or
/// [`ServerCmdError::InvalidMapName`] when the map name is empty, contains path
/// traversal or illegal characters, or would overflow `MAX_QPATH` once expanded to
/// `"maps/<name>.bsp"`.
pub fn parse_map_command(
    args: &[&str],
    mode: MapCommandMode,
) -> Result<MapCommandPlan, ServerCmdError> {
    let Some(&map_name) = args.first() else {
        return Err(ServerCmdError::MissingArgument {
            command: mode.as_str().to_owned(),
            usage: "<mapname>",
        });
    };

    validate_map_name(map_name)?;

    let bsp_path = format!("maps/{map_name}.bsp");
    if bsp_path.len() >= MAX_QPATH {
        return Err(ServerCmdError::InvalidMapName(map_name.to_owned()));
    }

    let single_player = mode.is_single_player();
    Ok(MapCommandPlan {
        mode,
        map_name: map_name.to_owned(),
        bsp_path,
        cheats: mode.cheats_enabled(),
        single_player,
        kill_bots: mode.kill_bots(),
        latched_max_clients: single_player.then_some(SINGLE_PLAYER_MAX_CLIENTS),
        forced_gametype: single_player.then_some(GT_SINGLE_PLAYER),
    })
}

fn validate_map_name(name: &str) -> Result<(), ServerCmdError> {
    if name.is_empty() || name.contains('\\') || name.contains("..") {
        return Err(ServerCmdError::InvalidMapName(name.to_owned()));
    }

    if name
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(ServerCmdError::InvalidMapName(name.to_owned()));
    }

    let all_valid_chars = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'));
    if !all_valid_chars {
        return Err(ServerCmdError::InvalidMapName(name.to_owned()));
    }

    Ok(())
}

/// Locate an occupied client by numeric slot ID, exact case-insensitive name, or
/// Q3 color-stripped (`^0`..`^7`) case-insensitive name (`SV_GetPlayerByHandle`).
///
/// Numeric slot lookup is tried first when `handle` consists solely of ASCII digits;
/// if no occupied client occupies that slot, matching falls through to name lookup
/// (preserving Q3 behavior for players with numeric names).
#[must_use]
pub fn find_player_by_name_or_slot<'a>(
    clients: &'a [ClientSlotSummary],
    handle: &str,
) -> Option<&'a ClientSlotSummary> {
    if handle.is_empty() {
        return None;
    }

    if handle.bytes().all(|b| b.is_ascii_digit())
        && let Ok(slot_num) = handle.parse::<usize>()
        && let Some(found) = clients
            .iter()
            .find(|cl| cl.state.is_occupied() && cl.slot == slot_num)
    {
        return Some(found);
    }

    for client in clients {
        if !client.state.is_occupied() {
            continue;
        }
        if client.name.eq_ignore_ascii_case(handle) {
            return Some(client);
        }
        if strip_color_codes(&client.name).eq_ignore_ascii_case(handle) {
            return Some(client);
        }
    }

    None
}

/// Locate an occupied client strictly by numeric slot ID (`SV_GetPlayerByNum`).
///
/// # Errors
///
/// Returns [`ServerCmdError::InvalidSlotNumber`] when `slot_str` is empty or contains
/// non-digit characters, or [`ServerCmdError::PlayerNotFound`] when no occupied client
/// exists at that slot.
pub fn find_player_by_num<'a>(
    clients: &'a [ClientSlotSummary],
    slot_str: &str,
) -> Result<&'a ClientSlotSummary, ServerCmdError> {
    if slot_str.is_empty() || !slot_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ServerCmdError::InvalidSlotNumber(slot_str.to_owned()));
    }
    let Ok(slot_num) = slot_str.parse::<usize>() else {
        return Err(ServerCmdError::InvalidSlotNumber(slot_str.to_owned()));
    };

    clients
        .iter()
        .find(|cl| cl.state.is_occupied() && cl.slot == slot_num)
        .ok_or_else(|| ServerCmdError::PlayerNotFound(slot_str.to_owned()))
}

/// Format the server `status` table (`SV_Status_f`), including map header and
/// `num score ping name lastmsg address qport rate` columns.
#[must_use]
pub fn format_status_table(map_name: &str, clients: &[ClientSlotSummary]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "map: {map_name}");
    out.push_str("num score ping name            lastmsg address               qport rate\n");
    out.push_str("--- ----- ---- --------------- ------- --------------------- ----- -----\n");

    for client in clients {
        if !client.state.is_occupied() {
            continue;
        }

        let _ = write!(out, "{:>3} {:>5} ", client.slot, client.score);

        match client.state {
            ClientSlotState::Connected => out.push_str("CNCT "),
            ClientSlotState::Zombie => out.push_str("ZMBI "),
            ClientSlotState::Primed | ClientSlotState::Active => {
                let ping = client.ping.min(MAX_DISPLAY_PING);
                let _ = write!(out, "{ping:>4} ");
            }
            ClientSlotState::Free => continue,
        }

        out.push_str(&client.name);
        let name_pad = 16_usize
            .saturating_sub(visible_str_len(&client.name))
            .max(1);
        for _ in 0..name_pad {
            out.push(' ');
        }

        let _ = write!(out, "{:>7} ", client.last_msg_ms);

        let addr_str = format_client_address(&client.address);
        let _ = write!(out, "^7{addr_str}");
        let addr_pad = 22_usize.saturating_sub(addr_str.len()).max(1);
        for _ in 0..addr_pad {
            out.push(' ');
        }

        let _ = writeln!(out, "{:>5} {:>5}", client.qport, client.rate);
    }

    out.push('\n');
    out
}

fn format_client_address(address: &NetAdr) -> String {
    match address.kind {
        NetAdrType::Ip | NetAdrType::Ip6 if address.port != 0 => address.adr_to_string_with_port(),
        _ => address.adr_to_string(),
    }
}

/// Format a client's userinfo dump (`SV_DumpUser_f`).
#[must_use]
pub fn format_dump_user(userinfo: &str) -> String {
    let mut out = String::from("userinfo\n--------\n");
    out.push_str(&info_print(userinfo.as_bytes()));
    out
}

/// Format the console broadcast chat string emitted by `SV_ConSay_f`.
#[must_use]
pub fn format_console_say(message: &str) -> String {
    format!("console: {message}")
}

/// Format the private console chat string emitted by `SV_ConTell_f`.
#[must_use]
pub fn format_console_tell(message: &str) -> String {
    format!("console_tell: {message}")
}

/// Parse an IPv4 or IPv6 address with optional `/subnet` CIDR suffix (`SV_ParseCIDRNotation`).
///
/// Out-of-range numeric masks are clamped to full host width (`32` for IPv4, `128` for IPv6),
/// matching `SV_ParseCIDRNotation` in `sv_ccmds.c`.
///
/// # Errors
///
/// Returns [`ServerCmdError::InvalidAddress`] if the IP portion is not a valid numeric
/// IPv4/IPv6 address or if the subnet suffix is not a valid integer.
pub fn parse_cidr_notation(input: &str) -> Result<(NetAdr, u8), ServerCmdError> {
    let (addr_part, suffix_part) = match input.split_once('/') {
        Some((addr, suffix)) => (addr, Some(suffix)),
        None => (input, None),
    };

    let address = parse_numeric_net_adr(addr_part)
        .ok_or_else(|| ServerCmdError::InvalidAddress(input.to_owned()))?;
    let max_bits: u8 = match address.kind {
        NetAdrType::Ip => 32,
        NetAdrType::Ip6 => 128,
        _ => return Err(ServerCmdError::InvalidAddress(input.to_owned())),
    };

    let subnet = match suffix_part {
        Some(raw_mask) => {
            let Ok(parsed) = raw_mask.parse::<i32>() else {
                return Err(ServerCmdError::InvalidAddress(input.to_owned()));
            };
            clamp_subnet_mask(parsed, max_bits)
        }
        None => max_bits,
    };

    Ok((address, subnet))
}

fn parse_numeric_net_adr(s: &str) -> Option<NetAdr> {
    if let Ok(ip4) = s.parse::<Ipv4Addr>() {
        return Some(NetAdr {
            kind: NetAdrType::Ip,
            ip: ip4.octets(),
            ip6: [0; 16],
            port: 0,
            scope_id: 0,
        });
    }
    if let Ok(ip6) = s.parse::<Ipv6Addr>() {
        return Some(NetAdr {
            kind: NetAdrType::Ip6,
            ip: [0; 4],
            ip6: ip6.octets(),
            port: 0,
            scope_id: 0,
        });
    }
    None
}

fn clamp_subnet_mask(raw: i32, max_bits: u8) -> u8 {
    let max_i32 = i32::from(max_bits);
    if raw < 1 || raw > max_i32 {
        max_bits
    } else {
        u8::try_from(raw).unwrap_or(max_bits)
    }
}

/// Tokenize and dispatch a server operator console command line (`sv_ccmds.c`).
///
/// # Errors
///
/// Returns [`ServerCmdError`] if the line is empty, the command is unknown, required
/// arguments are missing or invalid, a target client is not found, or an action targets
/// the protected local loopback host.
pub fn dispatch_server_command(
    line: &str,
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    let mut cmd_sys = CmdSystem::new();
    cmd_sys.tokenize_string(Some(line.as_bytes()));
    let argc = usize::try_from(cmd_sys.argc()).unwrap_or(0);
    if argc == 0 {
        return Err(ServerCmdError::EmptyCommand);
    }

    let tokens: Vec<String> = (0..argc)
        .map(|i| {
            let idx = i32::try_from(i).unwrap_or(i32::MAX);
            String::from_utf8_lossy(cmd_sys.argv(idx)).into_owned()
        })
        .collect();
    let verb = tokens[0].to_ascii_lowercase();

    match verb.as_str() {
        "kick" => dispatch_kick(&tokens, clients),
        "kicknum" | "clientkick" => dispatch_kick_num(&tokens, clients),
        "kickall" => Ok(build_kick_all(clients)),
        "kickbots" => Ok(build_kick_bots(clients)),
        "banaddr" => dispatch_ban_addr(&tokens, clients, BanKind::Ban),
        "exceptaddr" => dispatch_ban_addr(&tokens, clients, BanKind::Exception),
        "banuser" => dispatch_ban_user(&tokens, clients),
        "banclient" => dispatch_ban_client(&tokens, clients),
        "say" => dispatch_say(&cmd_sys, argc),
        "tell" => dispatch_tell(&cmd_sys, &tokens, clients),
        "sayto" => dispatch_sayto(&cmd_sys, &tokens, clients),
        "map_restart" => dispatch_map_restart(&tokens),
        "killserver" => Ok(ServerAdminAction::KillServer),
        "heartbeat" => Ok(ServerAdminAction::Heartbeat),
        "serverinfo" => Ok(ServerAdminAction::ServerInfo),
        "systeminfo" => Ok(ServerAdminAction::SystemInfo),
        "dumpuser" => dispatch_dump_user(&tokens, clients),
        "status" => Ok(ServerAdminAction::Status),
        "map" | "devmap" | "spmap" | "spdevmap" => dispatch_map_load(&tokens),
        _ => Err(ServerCmdError::UnknownCommand(tokens[0].clone())),
    }
}

fn dispatch_kick(
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    const USAGE: &str = "kick <player name | all | allbots>";
    if tokens.len() < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }
    if tokens.len() > 2 {
        return Err(ServerCmdError::TooManyArguments {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }

    let target = &tokens[1];
    if let Some(client) = find_player_by_name_or_slot(clients, target) {
        if client.is_loopback() {
            return Err(ServerCmdError::CannotKickHost { slot: client.slot });
        }
        return Ok(ServerAdminAction::KickClient {
            slot: client.slot,
            name: client.name.clone(),
            reason: DEFAULT_KICK_REASON.to_owned(),
        });
    }

    if target.eq_ignore_ascii_case("all") {
        return Ok(build_kick_all(clients));
    }
    if target.eq_ignore_ascii_case("allbots") {
        return Ok(build_kick_bots(clients));
    }

    Err(ServerCmdError::PlayerNotFound(target.clone()))
}

fn dispatch_kick_num(
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    const USAGE: &str = "kicknum <client number>";
    if tokens.len() < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }
    if tokens.len() > 2 {
        return Err(ServerCmdError::TooManyArguments {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }

    let client = find_player_by_num(clients, &tokens[1])?;
    if client.is_loopback() {
        return Err(ServerCmdError::CannotKickHost { slot: client.slot });
    }
    Ok(ServerAdminAction::KickClient {
        slot: client.slot,
        name: client.name.clone(),
        reason: DEFAULT_KICK_REASON.to_owned(),
    })
}

fn build_kick_all(clients: &[ClientSlotSummary]) -> ServerAdminAction {
    let slots = clients
        .iter()
        .filter(|cl| cl.state.is_occupied() && !cl.is_loopback())
        .map(|cl| cl.slot)
        .collect();
    ServerAdminAction::KickAll {
        slots,
        reason: DEFAULT_KICK_REASON.to_owned(),
    }
}

fn build_kick_bots(clients: &[ClientSlotSummary]) -> ServerAdminAction {
    let slots = clients
        .iter()
        .filter(|cl| cl.state.is_occupied() && cl.is_bot())
        .map(|cl| cl.slot)
        .collect();
    ServerAdminAction::KickBots {
        slots,
        reason: DEFAULT_KICK_REASON.to_owned(),
    }
}

fn dispatch_ban_addr(
    tokens: &[String],
    clients: &[ClientSlotSummary],
    kind: BanKind,
) -> Result<ServerAdminAction, ServerCmdError> {
    const USAGE: &str = "banaddr (ip[/subnet] | clientnum [subnet])";
    if tokens.len() < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }
    if tokens.len() > 3 {
        return Err(ServerCmdError::TooManyArguments {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }

    let target = &tokens[1];
    if target.contains('.') || target.contains(':') {
        let (address, subnet) = parse_cidr_notation(target)?;
        return Ok(ServerAdminAction::BanAddress {
            address,
            subnet,
            kind,
        });
    }

    let client = find_player_by_num(clients, target)?;
    let max_bits: u8 = match client.address.kind {
        NetAdrType::Ip => 32,
        NetAdrType::Ip6 => 128,
        _ => return Err(ServerCmdError::NonInternetAddress { slot: client.slot }),
    };

    let subnet = if let Some(raw_mask) = tokens.get(2) {
        let Ok(parsed) = raw_mask.parse::<i32>() else {
            return Err(ServerCmdError::InvalidNumber {
                parameter: "subnet",
                value: raw_mask.clone(),
            });
        };
        clamp_subnet_mask(parsed, max_bits)
    } else {
        max_bits
    };

    Ok(ServerAdminAction::BanAddress {
        address: client.address,
        subnet,
        kind,
    })
}

fn dispatch_ban_user(
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    const USAGE: &str = "banUser <player name>";
    if tokens.len() < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }
    if tokens.len() > 2 {
        return Err(ServerCmdError::TooManyArguments {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }

    let client = find_player_by_name_or_slot(clients, &tokens[1])
        .ok_or_else(|| ServerCmdError::PlayerNotFound(tokens[1].clone()))?;
    ban_action_for_client(client)
}

fn dispatch_ban_client(
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    const USAGE: &str = "banClient <client number>";
    if tokens.len() < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }
    if tokens.len() > 2 {
        return Err(ServerCmdError::TooManyArguments {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }

    let client = find_player_by_num(clients, &tokens[1])?;
    ban_action_for_client(client)
}

fn ban_action_for_client(client: &ClientSlotSummary) -> Result<ServerAdminAction, ServerCmdError> {
    if client.is_loopback() {
        return Err(ServerCmdError::CannotKickHost { slot: client.slot });
    }
    let subnet = match client.address.kind {
        NetAdrType::Ip => 32,
        NetAdrType::Ip6 => 128,
        _ => return Err(ServerCmdError::NonInternetAddress { slot: client.slot }),
    };
    Ok(ServerAdminAction::BanAddress {
        address: client.address,
        subnet,
        kind: BanKind::Ban,
    })
}

fn strip_outer_quotes(text: &str) -> String {
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        text[1..text.len() - 1].to_owned()
    } else {
        text.to_owned()
    }
}

fn dispatch_say(cmd_sys: &CmdSystem, argc: usize) -> Result<ServerAdminAction, ServerCmdError> {
    if argc < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: "say".to_owned(),
            usage: "say <text>",
        });
    }
    let raw = String::from_utf8_lossy(&cmd_sys.args()).into_owned();
    Ok(ServerAdminAction::Say {
        message: strip_outer_quotes(&raw),
    })
}

fn dispatch_tell(
    cmd_sys: &CmdSystem,
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    if tokens.len() < 3 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: "tell <client number> <text>",
        });
    }
    let client = find_player_by_num(clients, &tokens[1])?;
    let raw = String::from_utf8_lossy(&cmd_sys.args_from(2)).into_owned();
    Ok(ServerAdminAction::Tell {
        slot: client.slot,
        target_name: client.name.clone(),
        message: strip_outer_quotes(&raw),
    })
}

fn dispatch_sayto(
    cmd_sys: &CmdSystem,
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    if tokens.len() < 3 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: "sayto <player name> <text>",
        });
    }
    let query = &tokens[1];
    let client = clients
        .iter()
        .find(|cl| {
            cl.state.is_occupied()
                && (cl.name.eq_ignore_ascii_case(query)
                    || strip_color_codes(&cl.name).eq_ignore_ascii_case(query))
        })
        .ok_or_else(|| ServerCmdError::PlayerNotFound(query.clone()))?;
    let raw = String::from_utf8_lossy(&cmd_sys.args_from(2)).into_owned();
    Ok(ServerAdminAction::Tell {
        slot: client.slot,
        target_name: client.name.clone(),
        message: strip_outer_quotes(&raw),
    })
}

fn dispatch_map_restart(tokens: &[String]) -> Result<ServerAdminAction, ServerCmdError> {
    let delay_seconds = if let Some(raw_delay) = tokens.get(1) {
        let Ok(parsed) = raw_delay.parse::<i32>() else {
            return Err(ServerCmdError::InvalidNumber {
                parameter: "delay",
                value: raw_delay.clone(),
            });
        };
        if parsed < 0 {
            return Err(ServerCmdError::InvalidNumber {
                parameter: "delay",
                value: raw_delay.clone(),
            });
        }
        parsed
    } else {
        DEFAULT_MAP_RESTART_DELAY
    };

    Ok(ServerAdminAction::MapRestart { delay_seconds })
}

fn dispatch_dump_user(
    tokens: &[String],
    clients: &[ClientSlotSummary],
) -> Result<ServerAdminAction, ServerCmdError> {
    const USAGE: &str = "dumpuser <userid>";
    if tokens.len() < 2 {
        return Err(ServerCmdError::MissingArgument {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }
    if tokens.len() > 2 {
        return Err(ServerCmdError::TooManyArguments {
            command: tokens[0].clone(),
            usage: USAGE,
        });
    }

    let client = find_player_by_name_or_slot(clients, &tokens[1])
        .ok_or_else(|| ServerCmdError::PlayerNotFound(tokens[1].clone()))?;
    Ok(ServerAdminAction::DumpUser {
        slot: client.slot,
        name: client.name.clone(),
        userinfo: client.userinfo.clone(),
    })
}

fn dispatch_map_load(tokens: &[String]) -> Result<ServerAdminAction, ServerCmdError> {
    let Some(mode) = MapCommandMode::from_command_name(&tokens[0]) else {
        return Err(ServerCmdError::UnknownCommand(tokens[0].clone()));
    };
    let args: Vec<&str> = tokens.iter().skip(1).map(String::as_str).collect();
    let plan = parse_map_command(&args, mode)?;
    Ok(ServerAdminAction::LoadMap(plan))
}

// ============================================================================
// Server Bot Client Bridge (`code/server/sv_bot.c`)
// ============================================================================

/// Errors returned by [`SvBotManager`] and [`DebugPolygonPool`] operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BotError {
    /// Client slot index was outside `0..max_clients` (`SV_BotFreeClient`).
    InvalidClientNum {
        /// Requested slot index.
        client_num: usize,
        /// Configured upper bound (`max_clients`).
        max_clients: usize,
    },
    /// Client slot was in range but not currently allocated to an active bot.
    InactiveClient {
        /// Inactive client slot index.
        client_num: usize,
    },
    /// All debug polygon handles (`1..=capacity`) are currently in use.
    DebugPolygonPoolExhausted {
        /// Configured pool capacity.
        capacity: usize,
    },
    /// Debug polygon handle was `0` or exceeded pool capacity.
    InvalidDebugPolygonId {
        /// Invalid handle supplied by caller.
        id: usize,
        /// Configured pool capacity.
        capacity: usize,
    },
    /// Polygon vertex count exceeded [`MAX_DEBUGPOLY_POINTS`].
    TooManyPolygonPoints {
        /// Number of vertices supplied.
        count: usize,
        /// Maximum supported vertices (`MAX_DEBUGPOLY_POINTS`).
        max: usize,
    },
}

impl fmt::Display for BotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidClientNum {
                client_num,
                max_clients,
            } => write!(
                f,
                "SV_Bot: bad clientNum {client_num} (max_clients = {max_clients})"
            ),
            Self::InactiveClient { client_num } => {
                write!(f, "SV_Bot: client slot {client_num} is not active")
            }
            Self::DebugPolygonPoolExhausted { capacity } => {
                write!(f, "debug polygon pool exhausted (capacity = {capacity})")
            }
            Self::InvalidDebugPolygonId { id, capacity } => {
                write!(f, "invalid debug polygon id {id} (valid: 1..={capacity})")
            }
            Self::TooManyPolygonPoints { count, max } => {
                write!(f, "debug polygon has {count} points (max {max})")
            }
        }
    }
}

impl std::error::Error for BotError {}

/// Server-side state for a single bot client slot (`sv_bot.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotClientSlot {
    /// Zero-based client slot index (`0..max_clients`).
    pub client_num: usize,
    /// Whether this slot is currently allocated to an active bot (`CS_ACTIVE`).
    pub active: bool,
    /// Netchan address type (`NetAdrType::Bot` while active, `NetAdrType::Bad` while free).
    pub netchan_type: NetAdrType,
    /// Bandwidth rate in bytes/sec (`DEFAULT_BOT_RATE` on allocation).
    pub rate: i32,
    /// Bot userinfo string (`\name\...\model\...`).
    pub userinfo: String,
    /// Snapshot entities visible to this bot (`SV_BotGetSnapshotEntity`).
    pub snapshot_entities: Vec<EntityState>,
    /// FIFO queue of reliable console messages awaiting bot consumption (`SV_BotGetConsoleMessage`).
    pub console_message_queue: VecDeque<String>,
    /// Timestamp (ms) of the last packet or bot think update.
    pub last_think_time: i32,
}

impl BotClientSlot {
    /// Create a free bot slot at `client_num`.
    #[must_use]
    pub const fn new_free(client_num: usize) -> Self {
        Self {
            client_num,
            active: false,
            netchan_type: NetAdrType::Bad,
            rate: 0,
            userinfo: String::new(),
            snapshot_entities: Vec::new(),
            console_message_queue: VecDeque::new(),
            last_think_time: 0,
        }
    }
}

/// One allocated debug polygon in [`DebugPolygonPool`] (`bot_debugpoly_t`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotDebugPolygon {
    /// One-based handle returned by [`DebugPolygonPool::create`] (`1..=capacity`).
    pub id: usize,
    /// Color index supplied by botlib or game logic.
    pub color: i32,
    /// World-space polygon vertices (at most [`MAX_DEBUGPOLY_POINTS`]).
    pub points: Vec<[f32; 3]>,
}

/// Fixed-capacity pool of 1-based bot debug polygons (`BotImport_DebugPolygon*`).
///
/// Handle `0` is permanently reserved as an invalid/empty handle, mirroring C's
/// `BotImport_DebugPolygonCreate` returning `0` on exhaustion.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugPolygonPool {
    slots: Vec<Option<BotDebugPolygon>>,
}

impl Default for DebugPolygonPool {
    fn default() -> Self {
        Self::new(MAX_DEBUGPOLYS)
    }
}

impl DebugPolygonPool {
    /// Allocate a debug polygon pool of `capacity` slots (clamped to [`MAX_DEBUGPOLYS`]).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let clamped = capacity.min(MAX_DEBUGPOLYS);
        Self {
            slots: vec![None; clamped],
        }
    }

    /// Maximum number of simultaneously active debug polygons.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Number of currently active debug polygons.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// Allocate a debug polygon slot and return its 1-based handle
    /// (`BotImport_DebugPolygonCreate`).
    ///
    /// # Errors
    ///
    /// Returns [`BotError::TooManyPolygonPoints`] if `points.len() > MAX_DEBUGPOLY_POINTS`,
    /// or [`BotError::DebugPolygonPoolExhausted`] when no free slots remain.
    pub fn create(&mut self, color: i32, points: &[[f32; 3]]) -> Result<usize, BotError> {
        if points.len() > MAX_DEBUGPOLY_POINTS {
            return Err(BotError::TooManyPolygonPoints {
                count: points.len(),
                max: MAX_DEBUGPOLY_POINTS,
            });
        }

        let Some(index) = self.slots.iter().position(Option::is_none) else {
            return Err(BotError::DebugPolygonPoolExhausted {
                capacity: self.slots.len(),
            });
        };

        let id = index + 1;
        self.slots[index] = Some(BotDebugPolygon {
            id,
            color,
            points: points.to_vec(),
        });
        Ok(id)
    }

    /// Update or activate a debug polygon by 1-based handle (`BotImport_DebugPolygonShow`).
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidDebugPolygonId`] if `id == 0` or `id > self.capacity()`,
    /// or [`BotError::TooManyPolygonPoints`] if `points.len() > MAX_DEBUGPOLY_POINTS`.
    pub fn show(&mut self, id: usize, color: i32, points: &[[f32; 3]]) -> Result<(), BotError> {
        if points.len() > MAX_DEBUGPOLY_POINTS {
            return Err(BotError::TooManyPolygonPoints {
                count: points.len(),
                max: MAX_DEBUGPOLY_POINTS,
            });
        }
        let Some(index) = id.checked_sub(1) else {
            return Err(BotError::InvalidDebugPolygonId {
                id,
                capacity: self.slots.len(),
            });
        };
        let Some(slot) = self.slots.get_mut(index) else {
            return Err(BotError::InvalidDebugPolygonId {
                id,
                capacity: self.slots.len(),
            });
        };

        *slot = Some(BotDebugPolygon {
            id,
            color,
            points: points.to_vec(),
        });
        Ok(())
    }

    /// Free a debug polygon by 1-based handle (`BotImport_DebugPolygonDelete`).
    ///
    /// Returns `true` if the polygon was active and has now been freed, or `false` if
    /// `id` was `0`, out of range, or already free.
    pub fn delete(&mut self, id: usize) -> bool {
        let Some(index) = id.checked_sub(1) else {
            return false;
        };
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        slot.take().is_some()
    }

    /// Allocate an empty debug line handle (`BotImport_DebugLineCreate`).
    ///
    /// # Errors
    ///
    /// Returns [`BotError::DebugPolygonPoolExhausted`] if no free polygon handles remain.
    pub fn create_line(&mut self) -> Result<usize, BotError> {
        self.create(0, &[])
    }

    /// Update a debug line handle as a 4-vertex ribbon quad (`BotImport_DebugLineShow`).
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidDebugPolygonId`] if `id` is out of bounds.
    pub fn show_line(
        &mut self,
        id: usize,
        start: [f32; 3],
        end: [f32; 3],
        color: i32,
    ) -> Result<(), BotError> {
        let up = [0.0_f32, 0.0, 1.0];
        let mut dir = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
        let _ = vector_normalize(&mut dir);
        let dot = dot_product(&dir, &up);
        let mut cross = if dot > 0.99 || dot < -0.99 {
            [1.0_f32, 0.0, 0.0]
        } else {
            cross_product(&dir, &up)
        };
        let _ = vector_normalize(&mut cross);

        let points = [
            vector_ma(&start, 2.0, &cross),
            vector_ma(&start, -2.0, &cross),
            vector_ma(&end, -2.0, &cross),
            vector_ma(&end, 2.0, &cross),
        ];
        self.show(id, color, &points)
    }

    /// Free a debug line handle (`BotImport_DebugLineDelete`).
    pub fn delete_line(&mut self, id: usize) -> bool {
        self.delete(id)
    }

    /// Look up an active debug polygon by its 1-based handle.
    #[must_use]
    pub fn get(&self, id: usize) -> Option<&BotDebugPolygon> {
        let index = id.checked_sub(1)?;
        self.slots.get(index)?.as_ref()
    }

    /// Iterate over all currently active debug polygons in handle order (`BotDrawDebugPolygons`).
    pub fn active_polygons(&self) -> impl Iterator<Item = &BotDebugPolygon> {
        self.slots.iter().filter_map(Option::as_ref)
    }

    /// Clear all debug polygons in the pool.
    pub fn clear(&mut self) {
        self.slots.fill(None);
    }
}

/// Server-side bot client slot manager and debug polygon bridge (`code/server/sv_bot.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct SvBotManager {
    slots: Vec<BotClientSlot>,
    server_time: i32,
    debug_polygons: DebugPolygonPool,
}

impl SvBotManager {
    /// Create a bot manager supporting `max_clients` client slots and [`MAX_DEBUGPOLYS`]
    /// debug polygons.
    #[must_use]
    pub fn new(max_clients: usize) -> Self {
        Self::with_debug_polygon_capacity(max_clients, MAX_DEBUGPOLYS)
    }

    /// Create a bot manager with explicit client slot and debug polygon capacities.
    #[must_use]
    pub fn with_debug_polygon_capacity(max_clients: usize, max_debug_polys: usize) -> Self {
        let slots = (0..max_clients).map(BotClientSlot::new_free).collect();
        Self {
            slots,
            server_time: 0,
            debug_polygons: DebugPolygonPool::new(max_debug_polys),
        }
    }

    /// Configured maximum client slot count (`sv_maxclients`).
    #[must_use]
    pub fn max_clients(&self) -> usize {
        self.slots.len()
    }

    /// Current server timestamp (ms) stamped onto bot allocation and console message polls.
    #[must_use]
    pub const fn server_time(&self) -> i32 {
        self.server_time
    }

    /// Update the tracked server timestamp (ms).
    pub const fn set_server_time(&mut self, time_ms: i32) {
        self.server_time = time_ms;
    }

    /// Allocate the lowest-numbered free client slot in `0..max_clients` for a bot
    /// (`SV_BotAllocateClient`).
    ///
    /// Returns `None` if all slots are already active (matching C's `-1` return value).
    pub fn allocate_client(&mut self) -> Option<usize> {
        let slot = self.slots.iter_mut().find(|slot| !slot.active)?;
        slot.active = true;
        slot.netchan_type = NetAdrType::Bot;
        slot.rate = DEFAULT_BOT_RATE;
        slot.userinfo.clear();
        slot.snapshot_entities.clear();
        slot.console_message_queue.clear();
        slot.last_think_time = self.server_time;
        Some(slot.client_num)
    }

    /// Free a previously allocated bot client slot (`SV_BotFreeClient`).
    ///
    /// Calling `free_client` on an in-range already-free slot is idempotent, matching C.
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidClientNum`] if `client_num >= self.max_clients()`.
    pub fn free_client(&mut self, client_num: usize) -> Result<(), BotError> {
        let max_clients = self.slots.len();
        let Some(slot) = self.slots.get_mut(client_num) else {
            return Err(BotError::InvalidClientNum {
                client_num,
                max_clients,
            });
        };
        *slot = BotClientSlot::new_free(client_num);
        Ok(())
    }

    /// Inspect a single bot client slot by index.
    #[must_use]
    pub fn slot(&self, client_num: usize) -> Option<&BotClientSlot> {
        self.slots.get(client_num)
    }

    /// Mutably borrow a single bot client slot by index.
    pub fn slot_mut(&mut self, client_num: usize) -> Option<&mut BotClientSlot> {
        self.slots.get_mut(client_num)
    }

    /// View all configured bot client slots.
    #[must_use]
    pub fn slots(&self) -> &[BotClientSlot] {
        &self.slots
    }

    /// Count of currently active bot slots.
    #[must_use]
    pub fn active_bot_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.active).count()
    }

    /// Update the userinfo string for an active bot client.
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidClientNum`] if out of range, or
    /// [`BotError::InactiveClient`] if the slot is not active.
    pub fn set_userinfo(
        &mut self,
        client_num: usize,
        userinfo: impl Into<String>,
    ) -> Result<(), BotError> {
        let slot = self.active_slot_mut(client_num)?;
        slot.userinfo = userinfo.into();
        Ok(())
    }

    /// Update `last_think_time` for an active bot client.
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidClientNum`] if out of range, or
    /// [`BotError::InactiveClient`] if the slot is not active.
    pub fn record_think_time(
        &mut self,
        client_num: usize,
        think_time_ms: i32,
    ) -> Result<(), BotError> {
        let slot = self.active_slot_mut(client_num)?;
        slot.last_think_time = think_time_ms;
        Ok(())
    }

    /// Push a reliable console message onto an active bot's FIFO queue.
    ///
    /// Mirrors C's `MAX_RELIABLE_COMMANDS`-slot ring buffer: if the queue is already at
    /// [`MAX_BOT_RELIABLE_COMMANDS`], the oldest unconsumed message is evicted first.
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidClientNum`] if out of range, or
    /// [`BotError::InactiveClient`] if the slot is not active.
    pub fn push_console_message(
        &mut self,
        client_num: usize,
        message: impl Into<String>,
    ) -> Result<(), BotError> {
        let slot = self.active_slot_mut(client_num)?;
        if slot.console_message_queue.len() >= MAX_BOT_RELIABLE_COMMANDS {
            let _ = slot.console_message_queue.pop_front();
        }
        slot.console_message_queue.push_back(message.into());
        Ok(())
    }

    /// Pop the next queued console message for a bot client in FIFO order
    /// (`SV_BotGetConsoleMessage`).
    ///
    /// Also refreshes `last_think_time` to `self.server_time` (matching C's
    /// `cl->lastPacketTime = svs.time`). Returns `None` if `client_num` is invalid,
    /// inactive, or has no queued messages.
    pub fn get_console_message(&mut self, client_num: usize) -> Option<String> {
        let server_time = self.server_time;
        let slot = self.slots.get_mut(client_num)?;
        if !slot.active {
            return None;
        }
        slot.last_think_time = server_time;
        slot.console_message_queue.pop_front()
    }

    /// Replace the snapshot entity list visible to an active bot client.
    ///
    /// # Errors
    ///
    /// Returns [`BotError::InvalidClientNum`] if out of range, or
    /// [`BotError::InactiveClient`] if the slot is not active.
    pub fn set_snapshot_entities(
        &mut self,
        client_num: usize,
        entities: Vec<EntityState>,
    ) -> Result<(), BotError> {
        let slot = self.active_slot_mut(client_num)?;
        slot.snapshot_entities = entities;
        Ok(())
    }

    /// Retrieve a snapshot [`EntityState`] by 0-based sequence index for an active bot
    /// (`SV_BotGetSnapshotEntity`).
    #[must_use]
    pub fn get_snapshot_entity(&self, client_num: usize, sequence: usize) -> Option<&EntityState> {
        let slot = self.slots.get(client_num)?;
        if !slot.active {
            return None;
        }
        slot.snapshot_entities.get(sequence)
    }

    /// C-compatible wrapper returning `entity.number` for `(client_num, sequence)` or `-1`
    /// when exhausted/inactive (`SV_BotGetSnapshotEntity`).
    #[must_use]
    pub fn get_snapshot_entity_number(&self, client_num: usize, sequence: usize) -> i32 {
        self.get_snapshot_entity(client_num, sequence)
            .map_or(-1, |ent| ent.number)
    }

    /// Borrow the debug polygon pool (`BotImport_DebugPolygon*`).
    #[must_use]
    pub const fn debug_polygons(&self) -> &DebugPolygonPool {
        &self.debug_polygons
    }

    /// Mutably borrow the debug polygon pool (`BotImport_DebugPolygon*`).
    pub const fn debug_polygons_mut(&mut self) -> &mut DebugPolygonPool {
        &mut self.debug_polygons
    }

    /// Allocate a debug polygon (`BotImport_DebugPolygonCreate`).
    ///
    /// # Errors
    ///
    /// Propagates [`BotError`] from [`DebugPolygonPool::create`].
    pub fn debug_polygon_create(
        &mut self,
        color: i32,
        points: &[[f32; 3]],
    ) -> Result<usize, BotError> {
        self.debug_polygons.create(color, points)
    }

    /// Update a debug polygon (`BotImport_DebugPolygonShow`).
    ///
    /// # Errors
    ///
    /// Propagates [`BotError`] from [`DebugPolygonPool::show`].
    pub fn debug_polygon_show(
        &mut self,
        id: usize,
        color: i32,
        points: &[[f32; 3]],
    ) -> Result<(), BotError> {
        self.debug_polygons.show(id, color, points)
    }

    /// Delete a debug polygon (`BotImport_DebugPolygonDelete`).
    pub fn debug_polygon_delete(&mut self, id: usize) -> bool {
        self.debug_polygons.delete(id)
    }

    fn active_slot_mut(&mut self, client_num: usize) -> Result<&mut BotClientSlot, BotError> {
        let max_clients = self.slots.len();
        let Some(slot) = self.slots.get_mut(client_num) else {
            return Err(BotError::InvalidClientNum {
                client_num,
                max_clients,
            });
        };
        if !slot.active {
            return Err(BotError::InactiveClient { client_num });
        }
        Ok(slot)
    }
}
