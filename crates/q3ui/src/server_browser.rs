//! Authentic Quake III Arena / ioquake3 multiplayer server browser state
//! (`AS_LOCAL`, `AS_MPLAYER`, `AS_GLOBAL`, `AS_FAVORITES`), ping queue
//! (`cl_pinglist[MAX_PINGREQUESTS]`), server status queue, and `UI_LAN_*`
//! syscall backend.
//!
//! Mirrors `code/client/cl_main.c` (`CL_ServersResponsePacket`,
//! `CL_ServerInfoPacket`, `CL_Ping_f`, `CL_GetPing`, `CL_GetPingInfo`,
//! `CL_ClearPing`, `CL_GetPingQueueCount`, `CL_UpdateVisiblePings_f`,
//! `CL_ServerStatus`, `CL_ServerStatusResponse`) and `code/client/cl_ui.c`
//! (`LAN_*`).

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use ioq3_qcommon::master::{
    DEFAULT_PROTOCOL, MAX_PINGREQUESTS as QCOMMON_MAX_PINGREQUESTS, MasterParseError, SERVER_PORT,
    parse_getservers_response, parse_info_response, parse_status_response,
};
use ioq3_qcommon::net::{NetAdr, NetAdrType};

/// Local LAN server list source (`AS_LOCAL` in `q_shared.h`).
pub const AS_LOCAL: i32 = 0;
/// Legacy `MPlayer` source (`AS_MPLAYER` in `q_shared.h`, aliased to global in ioq3).
pub const AS_MPLAYER: i32 = 1;
/// Internet master server list source (`AS_GLOBAL` in `q_shared.h`).
pub const AS_GLOBAL: i32 = 2;
/// Favorites server list source (`AS_FAVORITES` in `q_shared.h`).
pub const AS_FAVORITES: i32 = 3;

/// Maximum local or favorite servers (`MAX_OTHER_SERVERS` in `q_shared.h`).
pub const MAX_OTHER_SERVERS: usize = 128;
/// Maximum global master servers (`MAX_GLOBAL_SERVERS` in `q_shared.h`).
pub const MAX_GLOBAL_SERVERS: usize = 4096;
/// Maximum simultaneous in-flight pings (`MAX_PINGREQUESTS` in `q_shared.h`).
pub const MAX_PINGREQUESTS: usize = QCOMMON_MAX_PINGREQUESTS;
/// Maximum simultaneous server status queries (`MAX_SERVERSTATUSREQUESTS` in `q_shared.h`).
pub const MAX_SERVERSTATUSREQUESTS: usize = 16;

/// Sort key: hostname (`SORT_HOST` in `ui_public.h`).
pub const SORT_HOST: i32 = 0;
/// Sort key: map name (`SORT_MAP` in `ui_public.h`).
pub const SORT_MAP: i32 = 1;
/// Sort key: client count (`SORT_CLIENTS` in `ui_public.h`).
pub const SORT_CLIENTS: i32 = 2;
/// Sort key: game type (`SORT_GAME` in `ui_public.h`).
pub const SORT_GAME: i32 = 3;
/// Sort key: ping (`SORT_PING` in `ui_public.h`).
pub const SORT_PING: i32 = 4;
/// Sort key: punkbuster (`SORT_PUNKBUSTER` in `ui_public.h`).
pub const SORT_PUNKBUSTER: i32 = 5;

/// Modern ioquake3 protocol version (`PROTOCOL_VERSION` in `qcommon.h`).
pub const PROTOCOL_IOQ3_VERSION: i32 = 71;
/// Default `cl_maxPing` timeout in milliseconds.
pub const DEFAULT_MAX_PING_MS: i32 = 800;
/// Minimum clamped `cl_maxPing` (`CL_GetPing` in `cl_main.c`).
const MIN_MAX_PING_MS: i32 = 100;
/// Resend interval for `UI_LAN_SERVERSTATUS` (`cl_serverStatusResendTime`).
const SERVER_STATUS_RESEND_MS: i32 = 750;
/// Active ping slot wait threshold before reuse (`CL_GetFreePing`).
const PING_SLOT_HOLD_MS: i32 = 500;

/// Format a [`SocketAddr`] using Quake III's canonical `NET_AdrToStringwPort` notation.
#[must_use]
pub fn format_socket_addr(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
    }
}

/// Convert a [`NetAdr`] (whose port is stored in network byte order) into a [`SocketAddr`].
#[must_use]
pub fn net_adr_to_socket_addr(adr: NetAdr) -> Option<SocketAddr> {
    let port = u16::from_be(adr.port);
    if port == 0 {
        return None;
    }
    match adr.kind {
        NetAdrType::Ip => Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(adr.ip)), port)),
        NetAdrType::Ip6 => Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(adr.ip6)), port)),
        _ => None,
    }
}

/// Parse a numeric server address string (`ip`, `ip:port`, `[ipv6]`, `[ipv6]:port`)
/// into a [`SocketAddr`], defaulting to [`SERVER_PORT`] (`27960`) when no port is given.
#[must_use]
pub fn parse_server_addr(input: &str) -> Option<SocketAddr> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return Some(sock);
    }
    if let Some(bracketed) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && let Ok(v6) = bracketed.parse::<Ipv6Addr>()
    {
        return Some(SocketAddr::new(IpAddr::V6(v6), SERVER_PORT));
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, SERVER_PORT));
    }
    None
}

/// Compute the Q3 `nettype` integer (`1` = IPv4, `2` = IPv6, `0` = unknown) for `from`.
#[must_use]
pub const fn nettype_for_addr(addr: SocketAddr) -> i32 {
    match addr {
        SocketAddr::V4(_) => 1,
        SocketAddr::V6(_) => 2,
    }
}

/// Insert or replace a `\key\value` pair inside a Quake III info string.
#[must_use]
pub fn info_set_value_for_key(info: &str, key: &str, value: &str) -> String {
    if key.is_empty() || key.contains('\\') || value.contains('\\') {
        return info.to_owned();
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut iter = info.trim_start_matches('\\').split('\\');
    while let Some(k) = iter.next() {
        let Some(v) = iter.next() else {
            break;
        };
        if !k.is_empty() && !k.eq_ignore_ascii_case(key) {
            pairs.push((k.to_owned(), v.to_owned()));
        }
    }
    if !value.is_empty() {
        pairs.push((key.to_owned(), value.to_owned()));
    }
    let mut out = String::new();
    for (k, v) in pairs {
        out.push('\\');
        out.push_str(&k);
        out.push('\\');
        out.push_str(&v);
    }
    out
}

/// Look up a key (ASCII case-insensitive) inside a Quake III info string.
#[must_use]
pub fn info_value_for_key<'a>(info: &'a str, key: &str) -> Option<&'a str> {
    let mut iter = info.trim_start_matches('\\').split('\\');
    while let Some(k) = iter.next() {
        let v = iter.next()?;
        if k.eq_ignore_ascii_case(key) {
            return Some(v);
        }
    }
    None
}

/// Stored metadata for one server in `local`, `global`, or `favorites` (`serverInfo_t`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    /// Canonical address string (`ip:port` or `[ipv6]:port`, or original favorite text).
    pub addr_str: String,
    /// Resolved UDP socket address, when numeric or already resolved.
    pub socket_addr: Option<SocketAddr>,
    /// Server hostname (`hostname`).
    pub host_name: String,
    /// Active map name (`mapname`).
    pub map_name: String,
    /// Mod / game directory name (`game`).
    pub game: String,
    /// Currently connected clients (`clients`).
    pub clients: i32,
    /// Maximum client slots (`sv_maxclients`).
    pub max_clients: i32,
    /// Game type integer (`gametype` / `g_gametype`).
    pub game_type: i32,
    /// Network family (`1` = IPv4, `2` = IPv6).
    pub net_type: i32,
    /// Minimum allowed ping (`minping`).
    pub min_ping: i32,
    /// Maximum allowed ping (`maxping`).
    pub max_ping: i32,
    /// Measured ping in milliseconds, `-1` if unpinged, `0` if timed out.
    pub ping: i32,
    /// Whether the UI marked this server row visible for `UI_LAN_UPDATEVISIBLEPINGS`.
    pub visible: bool,
    /// `PunkBuster` flag (`punkbuster`).
    pub punkbuster: i32,
    /// Human player count (`g_humanplayers`).
    pub g_humanplayers: i32,
    /// Password-protected flag (`g_needpass`).
    pub g_needpass: i32,
    /// Protocol version advertised by the server (`68` or `71`).
    pub protocol: i32,
    /// Pure server flag (`pure`).
    pub pure: i32,
}

impl ServerInfo {
    /// Initialize a fresh [`ServerInfo`] for a resolved [`SocketAddr`] (`CL_InitServerInfo`).
    #[must_use]
    pub fn from_socket_addr(addr: SocketAddr) -> Self {
        Self {
            addr_str: format_socket_addr(addr),
            socket_addr: Some(addr),
            host_name: String::new(),
            map_name: String::new(),
            game: String::new(),
            clients: 0,
            max_clients: 0,
            game_type: 0,
            net_type: nettype_for_addr(addr),
            min_ping: 0,
            max_ping: 0,
            ping: -1,
            visible: true,
            punkbuster: 0,
            g_humanplayers: 0,
            g_needpass: 0,
            protocol: 0,
            pure: 0,
        }
    }

    /// Initialize a [`ServerInfo`] from a display name and address string (`LAN_AddServer`).
    #[must_use]
    pub fn from_name_and_address(name: &str, address: &str) -> Self {
        let socket_addr = parse_server_addr(address);
        let addr_str = socket_addr.map_or_else(|| address.trim().to_owned(), format_socket_addr);
        Self {
            addr_str,
            socket_addr,
            host_name: name.to_owned(),
            map_name: String::new(),
            game: String::new(),
            clients: 0,
            max_clients: 0,
            game_type: 0,
            net_type: socket_addr.map_or(0, nettype_for_addr),
            min_ping: 0,
            max_ping: 0,
            ping: -1,
            visible: true,
            punkbuster: 0,
            g_humanplayers: 0,
            g_needpass: 0,
            protocol: 0,
            pure: 0,
        }
    }

    /// Apply parsed `infoResponse` fields and ping time (`CL_SetServerInfo`).
    pub fn apply_info_string(&mut self, info: Option<&str>, ping: i32) {
        if let Some(info_str) = info {
            if let Some(v) = info_value_for_key(info_str, "clients") {
                self.clients = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "hostname")
                .or_else(|| info_value_for_key(info_str, "sv_hostname"))
            {
                v.clone_into(&mut self.host_name);
            }
            if let Some(v) = info_value_for_key(info_str, "mapname") {
                v.clone_into(&mut self.map_name);
            }
            if let Some(v) = info_value_for_key(info_str, "sv_maxclients")
                .or_else(|| info_value_for_key(info_str, "maxclients"))
            {
                self.max_clients = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "game") {
                v.clone_into(&mut self.game);
            }
            if let Some(v) = info_value_for_key(info_str, "gametype")
                .or_else(|| info_value_for_key(info_str, "g_gametype"))
            {
                self.game_type = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "nettype") {
                self.net_type = v.trim().parse::<i32>().unwrap_or(self.net_type);
            }
            if let Some(v) = info_value_for_key(info_str, "minping") {
                self.min_ping = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "maxping") {
                self.max_ping = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "punkbuster") {
                self.punkbuster = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "g_humanplayers") {
                self.g_humanplayers = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "g_needpass") {
                self.g_needpass = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "protocol") {
                self.protocol = v.trim().parse::<i32>().unwrap_or(0);
            }
            if let Some(v) = info_value_for_key(info_str, "pure")
                .or_else(|| info_value_for_key(info_str, "sv_pure"))
            {
                self.pure = v.trim().parse::<i32>().unwrap_or(0);
            }
        }
        self.ping = ping;
    }

    /// Format this server entry as a Quake III info string (`LAN_GetServerInfo`).
    #[must_use]
    pub fn to_info_string(&self) -> String {
        let mut info = String::new();
        let fields = [
            ("hostname", self.host_name.as_str()),
            ("mapname", self.map_name.as_str()),
            ("game", self.game.as_str()),
            ("addr", self.addr_str.as_str()),
        ];
        for (k, v) in fields {
            if !v.is_empty() {
                info = info_set_value_for_key(&info, k, v);
            }
        }
        let ints = [
            ("clients", self.clients),
            ("sv_maxclients", self.max_clients),
            ("ping", self.ping),
            ("minping", self.min_ping),
            ("maxping", self.max_ping),
            ("gametype", self.game_type),
            ("nettype", self.net_type),
            ("punkbuster", self.punkbuster),
            ("g_needpass", self.g_needpass),
            ("g_humanplayers", self.g_humanplayers),
        ];
        for (k, v) in ints {
            let s = v.to_string();
            info = info_set_value_for_key(&info, k, &s);
        }
        info
    }

    fn matches_addr(&self, target: SocketAddr) -> bool {
        self.socket_addr == Some(target)
    }

    fn matches_str_or_addr(&self, address: &str, parsed: Option<SocketAddr>) -> bool {
        if let (Some(a), Some(b)) = (self.socket_addr, parsed) {
            return a == b;
        }
        self.addr_str.eq_ignore_ascii_case(address.trim())
    }
}

/// One slot in the 32-entry ping queue (`ping_t cl_pinglist[MAX_PINGREQUESTS]`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PingSlot {
    /// Whether this slot is currently active/occupied.
    pub active: bool,
    /// Target UDP address (populated immediately for numeric IPs, or once DNS completes).
    pub addr: Option<SocketAddr>,
    /// Address string returned by `UI_LAN_GETPING` (matches `ui_servers2.c`'s `pinglist[j].adrstr`).
    pub addr_str: String,
    /// Timestamp in ms when the ping was initiated.
    pub start_ms: i32,
    /// Measured RTT in ms (`0` while pending, `>= 1` once answered).
    pub time_ms: i32,
    /// Raw `infoResponse` info string with `nettype` appended.
    pub info: String,
    /// Challenge token sent in `getinfo <challenge>`.
    pub challenge: String,
}

impl PingSlot {
    fn clear(&mut self) {
        self.active = false;
        self.addr = None;
        self.addr_str.clear();
        self.start_ms = 0;
        self.time_ms = 0;
        self.info.clear();
        self.challenge.clear();
    }
}

/// One slot in `cl_serverStatusList[MAX_SERVERSTATUSREQUESTS]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerStatusSlot {
    pub addr: Option<SocketAddr>,
    pub status: String,
    pub start_ms: i32,
    pub pending: bool,
    pub retrieved: bool,
}

impl Default for ServerStatusSlot {
    fn default() -> Self {
        Self {
            addr: None,
            status: String::new(),
            start_ms: 0,
            pending: false,
            retrieved: true,
        }
    }
}

/// Visibility state for `UI_LAN_MARKSERVERVISIBLE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerVisibility {
    Hidden,
    Visible,
}

impl ServerVisibility {
    /// Convert a Quake III `qboolean` integer into [`ServerVisibility`].
    #[must_use]
    pub const fn from_qbool(value: i32) -> Self {
        if value != 0 {
            Self::Visible
        } else {
            Self::Hidden
        }
    }

    const fn is_visible(self) -> bool {
        matches!(self, Self::Visible)
    }
}

/// Output buffer presence for `UI_LAN_SERVERSTATUS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusBufferMode {
    ResetOnly,
    WriteStatus,
}

/// Outgoing UDP work requested by `ServerBrowserState` for the non-blocking
/// client network layer to transmit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserOutboxPacket {
    /// Transmit `\xff\xff\xff\xffgetinfo <challenge>` to `addr`.
    SendGetInfo { addr: SocketAddr, challenge: String },
    /// Transmit `\xff\xff\xff\xffgetstatus` to `addr`.
    SendGetStatus { addr: SocketAddr },
    /// Resolve `host_spec` asynchronously (adding default port 27960 if omitted),
    /// bind it to `ping_list[slot_index]`, and send `getinfo <challenge>`.
    ResolveAndPing {
        slot_index: usize,
        host_spec: String,
        challenge: String,
    },
}

/// Shared multiplayer server browser state backing `UiVmHost`'s `UI_LAN_*`
/// syscalls and fed by the client's non-blocking UDP server browser socket.
#[derive(Clone, Debug)]
pub struct ServerBrowserState {
    pub local_servers: Vec<ServerInfo>,
    pub global_servers: Vec<ServerInfo>,
    /// `true` between `globalservers` dispatch and the first `getserversResponse`,
    /// causing `UI_LAN_GETSERVERCOUNT(AS_GLOBAL)` to return `-1` (`cl_main.c`).
    pub global_servers_waiting: bool,
    pub favorite_servers: Vec<ServerInfo>,
    pub ping_list: [PingSlot; MAX_PINGREQUESTS],
    pub server_status_list: [ServerStatusSlot; MAX_SERVERSTATUSREQUESTS],
    pub ping_update_source: i32,
    next_challenge_seq: u32,
    outbox: Vec<BrowserOutboxPacket>,
}

impl Default for ServerBrowserState {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerBrowserState {
    /// Create a fresh, empty server browser state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            local_servers: Vec::new(),
            global_servers: Vec::new(),
            global_servers_waiting: false,
            favorite_servers: Vec::new(),
            ping_list: std::array::from_fn(|_| PingSlot::default()),
            server_status_list: std::array::from_fn(|_| ServerStatusSlot::default()),
            ping_update_source: AS_LOCAL,
            next_challenge_seq: 1,
            outbox: Vec::new(),
        }
    }

    /// Reset local server list for a fresh `localservers` broadcast scan (`CL_LocalServers_f`).
    pub fn begin_local_scan(&mut self) {
        self.local_servers.clear();
        self.ping_update_source = AS_LOCAL;
    }

    /// Reset global server list and enter waiting state (`cls.numglobalservers = -1`).
    pub fn begin_global_scan(&mut self) {
        self.global_servers.clear();
        self.global_servers_waiting = true;
        self.ping_update_source = AS_GLOBAL;
    }

    /// Clear the `-1` waiting sentinel if no master server could be queried.
    pub fn finish_global_scan_if_waiting(&mut self) {
        self.global_servers_waiting = false;
    }

    /// Drain all queued outgoing UDP probes for transmission by the client socket.
    pub fn drain_outbox(&mut self) -> Vec<BrowserOutboxPacket> {
        std::mem::take(&mut self.outbox)
    }

    /// Return whether there are outgoing probes waiting to be transmitted.
    #[must_use]
    pub fn has_outbox(&self) -> bool {
        !self.outbox.is_empty()
    }

    fn next_challenge(&mut self) -> String {
        let seq = self.next_challenge_seq;
        self.next_challenge_seq = self.next_challenge_seq.wrapping_add(1).max(1);
        format!("q3p{seq:04x}")
    }

    /// Return the count of occupied slots in `ping_list` (`CL_GetPingQueueCount`).
    #[must_use]
    pub fn get_ping_queue_count(&self) -> i32 {
        let count = self.ping_list.iter().filter(|slot| slot.active).count();
        i32::try_from(count).unwrap_or(0)
    }

    /// Clear ping slot `n` (`CL_ClearPing`).
    pub fn clear_ping(&mut self, n: i32) {
        let Ok(idx) = usize::try_from(n) else {
            return;
        };
        if let Some(slot) = self.ping_list.get_mut(idx) {
            slot.clear();
        }
    }

    /// Query ping slot `n`, returning `(addr_str, ping_time_ms)` (`CL_GetPing`).
    pub fn get_ping(&mut self, n: i32, now_ms: i32, max_ping: i32) -> (String, i32) {
        let Ok(idx) = usize::try_from(n) else {
            return (String::new(), 0);
        };
        let Some(slot) = self.ping_list.get(idx) else {
            return (String::new(), 0);
        };
        if !slot.active {
            return (String::new(), 0);
        }

        let addr_str = slot.addr_str.clone();
        let addr_opt = slot.addr;
        let mut time = slot.time_ms;
        if time == 0 {
            let elapsed = now_ms.saturating_sub(slot.start_ms).max(0);
            let clamped_max = max_ping.max(MIN_MAX_PING_MS);
            if elapsed < clamped_max {
                time = 0;
            } else {
                time = elapsed;
            }
        }

        if let Some(addr) = addr_opt {
            self.set_server_info_by_address(addr, None, time);
        }
        (addr_str, time)
    }

    /// Return the stored info string for ping slot `n` (`CL_GetPingInfo`).
    #[must_use]
    pub fn get_ping_info(&self, n: i32) -> String {
        let Ok(idx) = usize::try_from(n) else {
            return String::new();
        };
        self.ping_list
            .get(idx)
            .filter(|slot| slot.active)
            .map_or_else(String::new, |slot| slot.info.clone())
    }

    /// Return the server count for `source` (`LAN_GetServerCount`).
    ///
    /// Returns `-1` for `AS_GLOBAL` / `AS_MPLAYER` while waiting for the first
    /// master response packet (`cls.numglobalservers == -1`).
    #[must_use]
    pub fn get_server_count(&self, source: i32) -> i32 {
        match source {
            AS_LOCAL => i32::try_from(self.local_servers.len()).unwrap_or(0),
            AS_MPLAYER | AS_GLOBAL => {
                if self.global_servers_waiting {
                    -1
                } else {
                    i32::try_from(self.global_servers.len()).unwrap_or(0)
                }
            }
            AS_FAVORITES => i32::try_from(self.favorite_servers.len()).unwrap_or(0),
            _ => 0,
        }
    }

    fn server_list(&self, source: i32) -> Option<&[ServerInfo]> {
        match source {
            AS_LOCAL => Some(&self.local_servers),
            AS_MPLAYER | AS_GLOBAL => Some(&self.global_servers),
            AS_FAVORITES => Some(&self.favorite_servers),
            _ => None,
        }
    }

    fn server_list_mut(&mut self, source: i32) -> Option<(&mut Vec<ServerInfo>, usize)> {
        match source {
            AS_LOCAL => Some((&mut self.local_servers, MAX_OTHER_SERVERS)),
            AS_MPLAYER | AS_GLOBAL => Some((&mut self.global_servers, MAX_GLOBAL_SERVERS)),
            AS_FAVORITES => Some((&mut self.favorite_servers, MAX_OTHER_SERVERS)),
            _ => None,
        }
    }

    fn get_server(&self, source: i32, n: i32) -> Option<&ServerInfo> {
        let idx = usize::try_from(n).ok()?;
        self.server_list(source)?.get(idx)
    }

    /// Return the address string for server `n` in `source` (`LAN_GetServerAddressString`).
    #[must_use]
    pub fn get_server_address_string(&self, source: i32, n: i32) -> String {
        self.get_server(source, n)
            .map_or_else(String::new, |s| s.addr_str.clone())
    }

    /// Return the formatted info string for server `n` in `source` (`LAN_GetServerInfo`).
    #[must_use]
    pub fn get_server_info(&self, source: i32, n: i32) -> String {
        self.get_server(source, n)
            .map_or_else(String::new, ServerInfo::to_info_string)
    }

    /// Return the ping for server `n` in `source`, or `-1` if invalid/unpinged (`LAN_GetServerPing`).
    #[must_use]
    pub fn get_server_ping(&self, source: i32, n: i32) -> i32 {
        self.get_server(source, n).map_or(-1, |s| s.ping)
    }

    /// Mark server `n` (or all servers if `n == -1`) visible/hidden (`LAN_MarkServerVisible`).
    pub fn mark_server_visible(&mut self, source: i32, n: i32, visibility: ServerVisibility) {
        let Some((list, _)) = self.server_list_mut(source) else {
            return;
        };
        let visible = visibility.is_visible();
        if n == -1 {
            for srv in list.iter_mut() {
                srv.visible = visible;
            }
        } else if let Ok(idx) = usize::try_from(n)
            && let Some(srv) = list.get_mut(idx)
        {
            srv.visible = visible;
        }
    }

    /// Return whether server `n` in `source` is marked visible (`LAN_ServerIsVisible`).
    #[must_use]
    pub fn server_is_visible(&self, source: i32, n: i32) -> bool {
        self.get_server(source, n).is_some_and(|s| s.visible)
    }

    /// Reset `ping = -1` for all servers in `source` (`LAN_ResetPings`).
    pub fn reset_pings(&mut self, source: i32) {
        if let Some((list, _)) = self.server_list_mut(source) {
            for srv in list.iter_mut() {
                srv.ping = -1;
            }
        }
    }

    /// Add a server to `source` if not already present (`LAN_AddServer`).
    ///
    /// Returns `1` if added, `0` if duplicate, or `-1` if full / invalid source.
    pub fn add_server(&mut self, source: i32, name: &str, address: &str) -> i32 {
        let trimmed = address.trim();
        if trimmed.is_empty() {
            return -1;
        }
        let parsed = parse_server_addr(trimmed);
        let Some((list, max)) = self.server_list_mut(source) else {
            return -1;
        };
        if list.len() >= max {
            return -1;
        }
        if list
            .iter()
            .any(|srv| srv.matches_str_or_addr(trimmed, parsed))
        {
            return 0;
        }
        list.push(ServerInfo::from_name_and_address(name, trimmed));
        1
    }

    /// Remove a server matching `address` from `source` (`LAN_RemoveServer`).
    pub fn remove_server(&mut self, source: i32, address: &str) {
        let trimmed = address.trim();
        if trimmed.is_empty() {
            return;
        }
        let parsed = parse_server_addr(trimmed);
        if let Some((list, _)) = self.server_list_mut(source)
            && let Some(pos) = list
                .iter()
                .position(|srv| srv.matches_str_or_addr(trimmed, parsed))
        {
            list.remove(pos);
        }
    }

    /// Compare two server indices in `source` by `sort_key` and `sort_dir` (`LAN_CompareServers`).
    #[must_use]
    pub fn compare_servers(
        &self,
        source: i32,
        sort_key: i32,
        sort_dir: i32,
        s1: i32,
        s2: i32,
    ) -> i32 {
        let (Some(srv1), Some(srv2)) = (self.get_server(source, s1), self.get_server(source, s2))
        else {
            return 0;
        };
        let ord = match sort_key {
            SORT_HOST => cmp_ascii_ignore_case(&srv1.host_name, &srv2.host_name),
            SORT_MAP => cmp_ascii_ignore_case(&srv1.map_name, &srv2.map_name),
            SORT_CLIENTS => {
                if srv1.clients == srv2.clients {
                    srv1.max_clients.cmp(&srv2.max_clients)
                } else {
                    srv1.clients.cmp(&srv2.clients)
                }
            }
            SORT_GAME => srv1.game_type.cmp(&srv2.game_type),
            SORT_PING => srv1.ping.cmp(&srv2.ping),
            SORT_PUNKBUSTER => srv1.punkbuster.cmp(&srv2.punkbuster),
            _ => Ordering::Equal,
        };
        let raw = match ord {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        };
        if sort_dir != 0 { -raw } else { raw }
    }

    /// Queue pings for visible unpinged servers in `source` and reap finished pings
    /// (`CL_UpdateVisiblePings_f`).
    pub fn update_visible_pings(&mut self, source: i32, now_ms: i32, max_ping: i32) -> bool {
        if !(AS_LOCAL..=AS_FAVORITES).contains(&source) {
            return false;
        }
        self.ping_update_source = source;

        let mut status = false;
        let mut slots = usize::try_from(self.get_ping_queue_count()).unwrap_or(0);
        if slots < MAX_PINGREQUESTS {
            let candidates: Vec<(SocketAddr, String)> =
                self.server_list(source).map_or_default(|list| {
                    list.iter()
                        .filter(|s| s.visible && s.ping == -1)
                        .filter_map(|s| s.socket_addr.map(|addr| (addr, s.addr_str.clone())))
                        .collect()
                });

            for (addr, addr_str) in candidates {
                if slots >= MAX_PINGREQUESTS {
                    break;
                }
                let already_queued = self
                    .ping_list
                    .iter()
                    .any(|p| p.active && p.addr == Some(addr));
                if already_queued {
                    continue;
                }
                if let Some(empty_idx) = self.ping_list.iter().position(|p| !p.active) {
                    let challenge = self.next_challenge();
                    self.ping_list[empty_idx] = PingSlot {
                        active: true,
                        addr: Some(addr),
                        addr_str,
                        start_ms: now_ms,
                        time_ms: 0,
                        info: String::new(),
                        challenge: challenge.clone(),
                    };
                    self.outbox
                        .push(BrowserOutboxPacket::SendGetInfo { addr, challenge });
                    slots += 1;
                    status = true;
                }
            }
        }

        if slots > 0 {
            status = true;
        }

        for i in 0..MAX_PINGREQUESTS {
            if !self.ping_list[i].active {
                continue;
            }
            let idx_i32 = i32::try_from(i).unwrap_or(0);
            let (_, ping_time) = self.get_ping(idx_i32, now_ms, max_ping);
            if ping_time != 0 {
                self.clear_ping(idx_i32);
                status = true;
            }
        }

        status
    }

    /// Allocate a free ping slot (`CL_GetFreePing`).
    fn get_free_ping_slot(&mut self, now_ms: i32) -> usize {
        for (idx, slot) in self.ping_list.iter_mut().enumerate() {
            if slot.active {
                if slot.time_ms == 0 {
                    if now_ms.saturating_sub(slot.start_ms) < PING_SLOT_HOLD_MS {
                        continue;
                    }
                } else if slot.time_ms < PING_SLOT_HOLD_MS {
                    continue;
                }
            }
            slot.clear();
            return idx;
        }

        let mut best_idx = 0;
        let mut oldest = i32::MIN;
        for (idx, slot) in self.ping_list.iter().enumerate() {
            let age = now_ms.saturating_sub(slot.start_ms);
            if age > oldest {
                oldest = age;
                best_idx = idx;
            }
        }
        self.ping_list[best_idx].clear();
        best_idx
    }

    /// Execute a `ping [-4|-6] <address>` command (`CL_Ping_f`), immediately
    /// reserving a slot in `ping_list` and queueing a UDP `getinfo` probe.
    ///
    /// Returns `true` if a valid address target was queued.
    pub fn queue_ping_command(&mut self, args: &str, now_ms: i32) -> bool {
        let tokens: Vec<&str> = args.split_whitespace().collect();
        let target = match tokens.as_slice() {
            [addr] | ["-4" | "-6", addr] => *addr,
            _ => return false,
        };
        if target.is_empty() {
            return false;
        }

        let slot_idx = self.get_free_ping_slot(now_ms);
        let challenge = self.next_challenge();
        if let Some(sock) = parse_server_addr(target) {
            let addr_str = if target.contains(':') {
                format_socket_addr(sock)
            } else {
                target.to_owned()
            };
            self.ping_list[slot_idx] = PingSlot {
                active: true,
                addr: Some(sock),
                addr_str,
                start_ms: now_ms,
                time_ms: 0,
                info: String::new(),
                challenge: challenge.clone(),
            };
            self.set_server_info_by_address(sock, None, 0);
            self.outbox.push(BrowserOutboxPacket::SendGetInfo {
                addr: sock,
                challenge,
            });
            true
        } else {
            self.ping_list[slot_idx] = PingSlot {
                active: true,
                addr: None,
                addr_str: target.to_owned(),
                start_ms: now_ms,
                time_ms: 0,
                info: String::new(),
                challenge: challenge.clone(),
            };
            self.outbox.push(BrowserOutboxPacket::ResolveAndPing {
                slot_index: slot_idx,
                host_spec: target.to_owned(),
                challenge,
            });
            true
        }
    }

    /// Attach a resolved [`SocketAddr`] to a pending hostname ping slot once DNS finishes.
    pub fn bind_resolved_ping_slot(&mut self, slot_index: usize, addr: SocketAddr, now_ms: i32) {
        if let Some(slot) = self.ping_list.get_mut(slot_index)
            && slot.active
            && slot.addr.is_none()
        {
            slot.addr = Some(addr);
            slot.start_ms = now_ms;
        }
    }

    /// Query or start a `getstatus` request for `UI_LAN_SERVERSTATUS` (`CL_ServerStatus`).
    pub fn server_status(
        &mut self,
        address: Option<&str>,
        buffer_mode: StatusBufferMode,
        now_ms: i32,
    ) -> (bool, String) {
        let Some(addr_str) = address.map(str::trim).filter(|s| !s.is_empty()) else {
            for slot in &mut self.server_status_list {
                slot.addr = None;
                slot.retrieved = true;
                slot.pending = false;
            }
            return (false, String::new());
        };
        let Some(to) = parse_server_addr(addr_str) else {
            return (false, String::new());
        };

        let slot_idx = self.find_server_status_slot(to);
        if buffer_mode == StatusBufferMode::ResetOnly {
            self.server_status_list[slot_idx].retrieved = true;
            return (false, String::new());
        }

        let slot = &mut self.server_status_list[slot_idx];
        if slot.addr == Some(to) {
            if !slot.pending {
                let text = slot.status.clone();
                slot.retrieved = true;
                slot.start_ms = 0;
                return (true, text);
            }
            if now_ms.saturating_sub(slot.start_ms) >= SERVER_STATUS_RESEND_MS {
                slot.pending = true;
                slot.retrieved = false;
                slot.start_ms = now_ms;
                self.outbox
                    .push(BrowserOutboxPacket::SendGetStatus { addr: to });
            }
        } else if slot.retrieved {
            slot.addr = Some(to);
            slot.status.clear();
            slot.pending = true;
            slot.retrieved = false;
            slot.start_ms = now_ms;
            self.outbox
                .push(BrowserOutboxPacket::SendGetStatus { addr: to });
        }

        (false, String::new())
    }

    fn find_server_status_slot(&self, target: SocketAddr) -> usize {
        if let Some(idx) = self
            .server_status_list
            .iter()
            .position(|s| s.addr == Some(target))
        {
            return idx;
        }
        if let Some(idx) = self.server_status_list.iter().position(|s| s.retrieved) {
            return idx;
        }
        self.server_status_list
            .iter()
            .enumerate()
            .min_by_key(|(_, s)| s.start_ms)
            .map_or(0, |(idx, _)| idx)
    }

    /// Ingest a master server `getserversResponse` or `getserversExtResponse` packet
    /// (`CL_ServersResponsePacket`), appending deduplicated addresses to `global_servers`.
    ///
    /// # Errors
    ///
    /// Returns [`MasterParseError`] if the datagram header or binary address list is malformed.
    pub fn ingest_getservers_response(&mut self, packet: &[u8]) -> Result<usize, MasterParseError> {
        let parsed = parse_getservers_response(packet)?;
        if self.global_servers_waiting {
            self.global_servers_waiting = false;
        }

        let mut added = 0_usize;
        for net_adr in parsed.addresses {
            if self.global_servers.len() >= MAX_GLOBAL_SERVERS {
                break;
            }
            let Some(sock) = net_adr_to_socket_addr(net_adr) else {
                continue;
            };
            if self.global_servers.iter().any(|s| s.matches_addr(sock)) {
                continue;
            }
            self.global_servers.push(ServerInfo::from_socket_addr(sock));
            added += 1;
        }
        Ok(added)
    }

    /// Ingest a game server `infoResponse` datagram (`CL_ServerInfoPacket`).
    ///
    /// Matches authentic ioquake3 behavior:
    /// 1. Accepts both legacy Q3A (`68`) and modern ioquake3 (`71`) protocols
    ///    (and allows absent `protocol` on custom responders).
    /// 2. If a pending `ping_list` slot matches `from`, computes RTT (clamped to
    ///    `>= 1ms` so sub-millisecond localhost responses are never treated as
    ///    still-pending `0` by `ui_servers2.c`), appends `\nettype\1|2`, and updates
    ///    matching entries in `local_servers`, `global_servers`, and `favorite_servers`.
    /// 3. Otherwise, if `ping_update_source == AS_LOCAL`, registers `from` in
    ///    `local_servers` (deduplicated) with its parsed initial metadata.
    pub fn ingest_info_response(&mut self, from: SocketAddr, packet: &[u8], now_ms: i32) -> bool {
        let Some(parsed) = parse_info_response(packet) else {
            return false;
        };

        if let Some(proto_str) = parsed.info_value("protocol")
            && let Ok(proto) = proto_str.trim().parse::<i32>()
            && proto != DEFAULT_PROTOCOL
            && proto != PROTOCOL_IOQ3_VERSION
        {
            return false;
        }

        let mut info_str = rebuild_info_string(&parsed.info);
        let nettype_str = nettype_for_addr(from).to_string();
        info_str = info_set_value_for_key(&info_str, "nettype", &nettype_str);

        // 1. Check pending ping requests first (matches CL_ServerInfoPacket).
        for slot in &mut self.ping_list {
            if slot.active && slot.time_ms == 0 && slot.addr == Some(from) {
                let rtt = now_ms.saturating_sub(slot.start_ms).max(1);
                slot.time_ms = rtt;
                slot.info.clone_from(&info_str);
                self.set_server_info_by_address(from, Some(&info_str), rtt);
                return true;
            }
        }

        // 2. Otherwise handle unsolicited LAN broadcast discovery replies (`AS_LOCAL`).
        if self.ping_update_source != AS_LOCAL {
            return false;
        }
        if self.local_servers.iter().any(|s| s.matches_addr(from)) {
            return true;
        }
        if self.local_servers.len() >= MAX_OTHER_SERVERS {
            return false;
        }

        let mut entry = ServerInfo::from_socket_addr(from);
        entry.apply_info_string(Some(&info_str), -1);
        self.local_servers.push(entry);
        true
    }

    /// Ingest a game server `statusResponse` datagram (`CL_ServerStatusResponse`).
    pub fn ingest_status_response(&mut self, from: SocketAddr, packet: &[u8]) -> bool {
        let Some(parsed) = parse_status_response(packet) else {
            return false;
        };
        let Some(slot) = self
            .server_status_list
            .iter_mut()
            .find(|s| s.addr == Some(from))
        else {
            return false;
        };

        let mut out = rebuild_info_string(&parsed.info);
        for player in &parsed.players {
            let _ = write!(
                out,
                "\\{}\\ {} \"{}\"",
                player.score, player.ping, player.name
            );
        }
        slot.status = out;
        slot.pending = false;
        true
    }

    fn set_server_info_by_address(&mut self, from: SocketAddr, info: Option<&str>, ping: i32) {
        for srv in &mut self.local_servers {
            if srv.matches_addr(from) {
                srv.apply_info_string(info, ping);
            }
        }
        for srv in &mut self.global_servers {
            if srv.matches_addr(from) {
                srv.apply_info_string(info, ping);
            }
        }
        for srv in &mut self.favorite_servers {
            if srv.matches_addr(from) {
                srv.apply_info_string(info, ping);
            }
        }
    }
}

fn rebuild_info_string(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, v) in pairs {
        out.push('\\');
        out.push_str(k);
        out.push('\\');
        out.push_str(v);
    }
    out
}

fn cmp_ascii_ignore_case(a: &str, b: &str) -> Ordering {
    let mut ia = a.bytes().map(|c| c.to_ascii_lowercase());
    let mut ib = b.bytes().map(|c| c.to_ascii_lowercase());
    loop {
        match (ia.next(), ib.next()) {
            (Some(x), Some(y)) => match x.cmp(&y) {
                Ordering::Equal => {}
                other => return other,
            },
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ioq3_qcommon::master::{MasterProtocol, encode_getservers_response};

    #[test]
    fn getservers_response_single_and_multi_packet_deduplication() {
        let mut state = ServerBrowserState::new();
        state.begin_global_scan();
        assert_eq!(
            state.get_server_count(AS_GLOBAL),
            -1,
            "AS_GLOBAL reports -1 while awaiting first master packet"
        );

        let a1 = NetAdr {
            kind: NetAdrType::Ip,
            ip: [203, 0, 113, 10],
            port: 27960_u16.to_be(),
            ..NetAdr::default()
        };
        let a2 = NetAdr {
            kind: NetAdrType::Ip,
            ip: [203, 0, 113, 11],
            port: 27961_u16.to_be(),
            ..NetAdr::default()
        };
        let a3 = NetAdr {
            kind: NetAdrType::Ip,
            ip: [203, 0, 113, 12],
            port: 27962_u16.to_be(),
            ..NetAdr::default()
        };

        // First packet without EOT (simulating multi-packet master response).
        let mut pkt1 = b"\xff\xff\xff\xffgetserversResponse".to_vec();
        for adr in [a1, a2] {
            pkt1.push(b'\\');
            pkt1.extend_from_slice(&adr.ip);
            pkt1.extend_from_slice(&u16::from_be(adr.port).to_be_bytes());
        }
        pkt1.push(b'\\');
        let added1 = state
            .ingest_getservers_response(&pkt1)
            .unwrap_or_else(|e| panic!("first packet failed: {e}"));
        assert_eq!(added1, 2, "first packet adds 2 global servers");
        assert_eq!(
            state.get_server_count(AS_GLOBAL),
            2,
            "AS_GLOBAL count updates after first packet"
        );

        // Second packet repeats a2 and adds a3 with EOT.
        let pkt2 = encode_getservers_response(&[a2, a3], MasterProtocol::LegacyIpv4);
        let added2 = state
            .ingest_getservers_response(&pkt2)
            .unwrap_or_else(|e| panic!("second packet failed: {e}"));
        assert_eq!(added2, 1, "duplicate server a2 is skipped, a3 is added");
        assert_eq!(
            state.get_server_count(AS_GLOBAL),
            3,
            "total deduplicated global servers"
        );
        assert_eq!(
            state.get_server_address_string(AS_GLOBAL, 0),
            "203.0.113.10:27960",
            "address string formatting matches NET_AdrToStringwPort"
        );
        assert_eq!(
            state.get_server_address_string(AS_GLOBAL, 2),
            "203.0.113.12:27962",
            "third server address preserved"
        );
    }

    #[test]
    fn info_response_populates_local_and_ping_slot_with_min_1ms_rtt() {
        let mut state = ServerBrowserState::new();
        state.begin_local_scan();

        let from: SocketAddr = "127.0.0.1:27960"
            .parse()
            .unwrap_or_else(|e| panic!("valid socket addr: {e}"));
        let pkt = b"\xff\xff\xff\xffinfoResponse\n\\challenge\\xxx\\protocol\\68\\hostname\\^2Local Arena\\mapname\\q3dm17\\clients\\3\\sv_maxclients\\16\\gametype\\0\\pure\\1\\g_needpass\\0";
        assert!(
            state.ingest_info_response(from, pkt, 1000),
            "local infoResponse adds server to AS_LOCAL"
        );
        assert_eq!(
            state.get_server_count(AS_LOCAL),
            1,
            "AS_LOCAL contains discovered server"
        );
        assert_eq!(
            state.get_server_address_string(AS_LOCAL, 0),
            "127.0.0.1:27960",
            "AS_LOCAL address string matches"
        );

        // Now UI issues `ping 127.0.0.1:27960` at t=1050ms.
        assert!(
            state.queue_ping_command("127.0.0.1:27960", 1050),
            "ping command reserves a slot"
        );
        assert_eq!(
            state.get_ping_queue_count(),
            1,
            "ping queue count is immediately 1"
        );
        let outbox = state.drain_outbox();
        assert_eq!(outbox.len(), 1, "one getinfo probe queued");

        // Sub-millisecond response (now_ms == start_ms == 1050) must clamp to 1ms, not 0!
        assert!(
            state.ingest_info_response(from, pkt, 1050),
            "ping infoResponse matched pending slot"
        );
        let (addr, ping_ms) = state.get_ping(0, 1050, 800);
        assert_eq!(addr, "127.0.0.1:27960", "ping slot reports address");
        assert_eq!(ping_ms, 1, "sub-millisecond RTT clamps to 1ms");
        let ping_info = state.get_ping_info(0);
        assert_eq!(
            info_value_for_key(&ping_info, "hostname"),
            Some("^2Local Arena"),
            "ping info carries hostname"
        );
        assert_eq!(
            info_value_for_key(&ping_info, "nettype"),
            Some("1"),
            "ping info appends IPv4 nettype"
        );
        assert_eq!(
            state.get_server_ping(AS_LOCAL, 0),
            1,
            "AS_LOCAL server ping updated"
        );

        let srv_info = state.get_server_info(AS_LOCAL, 0);
        assert_eq!(
            info_value_for_key(&srv_info, "mapname"),
            Some("q3dm17"),
            "LAN_GetServerInfo exposes mapname"
        );
        assert_eq!(
            info_value_for_key(&srv_info, "clients"),
            Some("3"),
            "LAN_GetServerInfo exposes clients"
        );
    }

    #[test]
    fn compare_add_remove_and_visibility_operations() {
        let mut state = ServerBrowserState::new();
        assert_eq!(
            state.add_server(AS_FAVORITES, "Beta", "192.0.2.2:27960"),
            1,
            "first favorite added"
        );
        assert_eq!(
            state.add_server(AS_FAVORITES, "BetaDup", "192.0.2.2:27960"),
            0,
            "duplicate favorite rejected with 0"
        );
        assert_eq!(
            state.add_server(AS_FAVORITES, "Alpha", "192.0.2.1:27960"),
            1,
            "second favorite added"
        );
        assert_eq!(
            state.get_server_count(AS_FAVORITES),
            2,
            "two favorites stored"
        );
        assert!(
            state.compare_servers(AS_FAVORITES, SORT_HOST, 0, 1, 0) < 0,
            "Alpha sorts before Beta ascending"
        );
        assert!(
            state.compare_servers(AS_FAVORITES, SORT_HOST, 1, 1, 0) > 0,
            "Alpha sorts after Beta descending"
        );

        state.mark_server_visible(AS_FAVORITES, -1, ServerVisibility::Hidden);
        assert!(
            !state.server_is_visible(AS_FAVORITES, 0),
            "mark -1 hides all servers"
        );
        state.mark_server_visible(AS_FAVORITES, 0, ServerVisibility::Visible);
        assert!(
            state.server_is_visible(AS_FAVORITES, 0),
            "single server marked visible"
        );

        state.remove_server(AS_FAVORITES, "192.0.2.2:27960");
        assert_eq!(
            state.get_server_count(AS_FAVORITES),
            1,
            "removed server decreases favorite count"
        );
    }
}
