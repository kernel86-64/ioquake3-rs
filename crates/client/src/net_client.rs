//! Client non-blocking UDP multiplayer session speaking Quake III Arena protocol 68/71.
//!
//! Implements the authentic `ioquake3` out-of-band handshake (`getchallenge` ->
//! `challengeResponse` -> Huffman-compressed `connect` at byte offset 12 ->
//! `connectResponse`), `NetChan` packet framing with multi-fragment reassembly,
//! legacy protocol-68 XOR payload scrambling (`CL_Netchan_Encode` / `CL_Netchan_Decode`),
//! keyed delta `UserCmd` transmission (`CLC_CLIENTCOMMAND` + `CLC_MOVE`), and one-shot
//! `getstatus` server queries.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired into platform.rs after parallel client modules complete"
    )
)]

use std::fmt;
use std::io;
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, ToSocketAddrs, UdpSocket,
};
use std::time::{Duration, Instant};

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::entity_state::{EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::huffman::huff_compress;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, Msg, UserCmd, hash_key};
use ioq3_qcommon::net::{MAX_MSGLEN, MAX_PACKETLEN, NetChan, NetSrc};
use ioq3_qcommon::net_ip::socket_addr_to_net_adr;
use ioq3_qcommon::q_shared::{MAX_INFO_STRING, info_value_for_key, q_isprint};
use ioq3_server::sv_voip::ClientVoipPacket;

/// Default Quake III Arena server UDP port (`PORT_SERVER`).
pub(crate) const DEFAULT_SERVER_PORT: u16 = 27960;

/// Classic Quake III Arena 1.32b/c legacy network protocol version (`PROTOCOL_LEGACY_VERSION`).
pub(crate) const PROTOCOL_LEGACY_VERSION: i32 = 68;

/// Standard ioquake3 network protocol version (`PROTOCOL_VERSION`).
pub(crate) const PROTOCOL_IOQ3_VERSION: i32 = 71;

/// Milliseconds between connection-handshake retransmissions (`RETRANSMIT_TIMEOUT`).
pub(crate) const RETRANSMIT_TIMEOUT_MS: i32 = 3000;

/// Default connection handshake timeout in milliseconds before abandoning a server
/// (15 seconds = 5 retries at `RETRANSMIT_TIMEOUT_MS`).
pub(crate) const DEFAULT_CONNECT_TIMEOUT_MS: i32 = 15_000;

/// Default connected inactivity timeout in milliseconds (`0` disables inactivity checks).
pub(crate) const DEFAULT_INACTIVITY_TIMEOUT_MS: i32 = 60_000;

/// Four-byte connectionless out-of-band packet prefix (`-1_i32` little-endian).
pub(crate) const OOB_HEADER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Byte offset where `Huff_Compress` begins in a `connect` OOB datagram
/// (4-byte `OOB_HEADER` + 8-byte `"connect "` prefix).
pub(crate) const CONNECT_HUFF_OFFSET: usize = 12;

/// Game identifier appended to `getchallenge` requests (`GAMENAME_FOR_MASTER`).
pub(crate) const GAMENAME_FOR_MASTER: &str = "Quake3Arena";

/// `clc_move` — delta-compressed `UserCmd` batch requesting delta snapshots.
pub(crate) const CLC_MOVE: i32 = 2;

/// `clc_moveNoDelta` — delta-compressed `UserCmd` batch requesting an uncompressed snapshot.
pub(crate) const CLC_MOVENODELTA: i32 = 3;

/// `clc_clientCommand` — reliable client command string.
pub(crate) const CLC_CLIENTCOMMAND: i32 = 4;

/// `clc_EOF` — end-of-message marker.
pub(crate) const CLC_EOF: i32 = 5;

/// `svc_nop` — server no-op opcode.
pub(crate) const SVC_NOP: i32 = 1;

/// `svc_gamestate` — full server gamestate opcode.
pub(crate) const SVC_GAMESTATE: i32 = 2;

/// `svc_configstring` — configstring entry inside `svc_gamestate`.
pub(crate) const SVC_CONFIGSTRING: i32 = 3;

/// `svc_baseline` — entity baseline inside `svc_gamestate`.
pub(crate) const SVC_BASELINE: i32 = 4;

/// `svc_serverCommand` — reliable server command string opcode.
pub(crate) const SVC_SERVERCOMMAND: i32 = 5;

/// `svc_snapshot` — world snapshot opcode.
pub(crate) const SVC_SNAPSHOT: i32 = 7;

/// `svc_EOF` — server end-of-message / end-of-gamestate marker.
pub(crate) const SVC_EOF: i32 = 8;

/// Maximum `UserCmd` entries transmitted in a single client packet (`MAX_PACKET_USERCMDS`).
pub(crate) const MAX_PACKET_USERCMDS: usize = 32;

const MAX_RELIABLE_COMMANDS: usize = 64;
const MAX_RELIABLE_MASK_I32: i32 = 63;
const MAX_CONFIGSTRINGS: i32 = 1024;
const CL_ENCODE_START: usize = 12;
const CL_DECODE_START: usize = 4;
const HASH_KEY_MAXLEN: i32 = 32;
const CONNECT_HUFF_SLACK: usize = 512;
const MAX_PACKETS_PER_POLL: usize = 512;
const MAX_USERINFO_FIELD_LEN: usize = 64;
const DISCONNECT_BURST_COUNT: usize = 3;

/// Multiplayer client session lifecycle state.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum NetSessionState {
    /// Not connected to any server.
    #[default]
    Disconnected,
    /// Sending `getchallenge` OOB requests and waiting for `challengeResponse`.
    Challenging,
    /// Sending Huffman-compressed `connect` OOB requests and waiting for `connectResponse`.
    Connecting,
    /// `NetChan` established; awaiting initial `SVC_GAMESTATE`.
    Connected,
    /// Gamestate received; actively exchanging snapshots and `UserCmd` packets.
    Active,
}

/// Wire protocol mode negotiated during the challenge handshake.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum ProtocolMode {
    /// Classic Quake III Arena protocol 68 (`NetChan` `compat = true`, XOR payload scrambling).
    #[default]
    Legacy68,
    /// Modern ioquake3 protocol 71 (`NetChan` per-packet checksums, no legacy XOR scrambling).
    Ioq3,
}

impl ProtocolMode {
    /// Numeric protocol version advertised in `connect` userinfo.
    #[must_use]
    pub(crate) const fn version(self) -> i32 {
        match self {
            Self::Legacy68 => PROTOCOL_LEGACY_VERSION,
            Self::Ioq3 => PROTOCOL_IOQ3_VERSION,
        }
    }

    const fn is_legacy_compat(self) -> bool {
        matches!(self, Self::Legacy68)
    }
}

/// Selects whether a transmitted movement packet requests delta snapshots (`CLC_MOVE`)
/// or an uncompressed snapshot (`CLC_MOVENODELTA`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum MoveDeltaMode {
    /// Request delta-compressed snapshots (`CLC_MOVE`).
    #[default]
    Delta,
    /// Request a full uncompressed snapshot (`CLC_MOVENODELTA`).
    NoDelta,
}

impl MoveDeltaMode {
    const fn opcode(self) -> i32 {
        match self {
            Self::Delta => CLC_MOVE,
            Self::NoDelta => CLC_MOVENODELTA,
        }
    }
}

/// Local interface binding scope for the client UDP socket.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum BindScope {
    /// Bind on all local interfaces (`0.0.0.0:0` for IPv4, `[::]:0` for IPv6).
    #[default]
    AnyInterface,
    /// Bind on loopback only (`127.0.0.1:0` for IPv4, `[::1]:0` for IPv6).
    LoopbackOnly,
}

/// Preferred IP address family when parsing or resolving a server target.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum AddressFamily {
    /// Accept either IPv4 or IPv6, preferring IPv4 when both A and AAAA records exist.
    #[default]
    Any,
    /// Restrict parsing and DNS resolution to IPv4 addresses (`-4`).
    Ipv4Only,
    /// Restrict parsing and DNS resolution to IPv6 addresses (`-6`).
    Ipv6Only,
}

/// Errors produced by [`UdpClientSession`] and [`query_server_status`].
#[derive(Debug)]
pub(crate) enum NetClientError {
    /// Server host or `host:port` specification could not be parsed or resolved.
    InvalidAddress(String),
    /// Binding or configuring the non-blocking local UDP socket failed.
    BindFailed(io::Error),
    /// Socket send or receive I/O error.
    IoError(io::Error),
    /// Invalid session state or malformed/oversized protocol message.
    ProtocolError(String),
    /// Handshake or one-shot query timed out without a server response.
    Timeout(String),
}

impl fmt::Display for NetClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAddress(detail) => write!(f, "invalid server address: {detail}"),
            Self::BindFailed(err) => write!(f, "failed to bind client UDP socket: {err}"),
            Self::IoError(err) => write!(f, "client UDP socket I/O error: {err}"),
            Self::ProtocolError(detail) => write!(f, "network protocol error: {detail}"),
            Self::Timeout(detail) => write!(f, "network operation timed out: {detail}"),
        }
    }
}

impl std::error::Error for NetClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BindFailed(err) | Self::IoError(err) => Some(err),
            Self::InvalidAddress(_) | Self::ProtocolError(_) | Self::Timeout(_) => None,
        }
    }
}

impl From<io::Error> for NetClientError {
    fn from(err: io::Error) -> Self {
        Self::IoError(err)
    }
}

/// Client userinfo attributes serialized into the Q3 `connect` handshake string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ClientUserInfo {
    /// Player display name (`name`).
    pub(crate) name: String,
    /// Player character model (`model`).
    pub(crate) model: String,
    /// Downstream bandwidth cap in bytes/sec (`rate`).
    pub(crate) rate: i32,
    /// Desired server snapshot rate in Hz (`snaps`).
    pub(crate) snaps: i32,
    /// Player handicap percentage `1..=100` (`handicap`).
    pub(crate) handicap: i32,
}

impl Default for ClientUserInfo {
    fn default() -> Self {
        Self {
            name: "UnnamedPlayer".to_owned(),
            model: "sarge".to_owned(),
            rate: 25_000,
            snaps: 40,
            handicap: 100,
        }
    }
}

impl ClientUserInfo {
    /// Format the base Q3A userinfo string (`name`, `rate`, `snaps`, `model`, `headmodel`,
    /// `cl_anonymous`, `color1`, `color2`, `handicap`, `sex`).
    #[must_use]
    pub(crate) fn format_userinfo(&self) -> String {
        let name = sanitize_userinfo_field(&self.name, "UnnamedPlayer");
        let model = sanitize_userinfo_field(&self.model, "sarge");
        let rate = self.rate.clamp(1000, 90_000);
        let snaps = self.snaps.clamp(1, 125);
        let handicap = self.handicap.clamp(1, 100);
        format!(
            "\\name\\{name}\\rate\\{rate}\\snaps\\{snaps}\\model\\{model}\\headmodel\\{model}\\team_model\\{model}\\team_headmodel\\{model}\\cl_anonymous\\0\\color1\\4\\color2\\5\\handicap\\{handicap}\\sex\\male\\cg_predictItems\\1"
        )
    }

    /// Format a complete Q3 `connect` userinfo string including `protocol`, `qport`, and
    /// `challenge` (`\protocol\<68|71>\qport\<qport>\challenge\<challenge>\name\...`).
    #[must_use]
    pub(crate) fn format_connect_string(
        &self,
        protocol: i32,
        qport: u16,
        challenge: i32,
    ) -> String {
        let base = self.format_userinfo();
        let full = format!("\\protocol\\{protocol}\\qport\\{qport}\\challenge\\{challenge}{base}");
        truncate_utf8(&full, MAX_INFO_STRING - 1).to_owned()
    }
}

/// High-level events produced by [`UdpClientSession::poll`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NetServerEvent {
    /// Server responded to `getchallenge` with a valid challenge token.
    Challenged {
        /// Server-assigned challenge number.
        challenge: i32,
    },
    /// Server accepted our `connect` request (`connectResponse`) and `NetChan` is ready.
    Connected,
    /// Reassembled connected packet containing an `SVC_GAMESTATE` message.
    GamestateReceived {
        /// Incoming `NetChan` sequence number (`clc.serverMessageSequence`).
        server_message_sequence: i32,
        /// Decoded Huffman bitstream payload starting at `reliableAcknowledge`.
        raw_payload: Vec<u8>,
    },
    /// Reassembled connected server packet (e.g., `SVC_SNAPSHOT` or server commands).
    SnapshotPacket {
        /// Incoming `NetChan` sequence number (`clc.serverMessageSequence`).
        server_message_sequence: i32,
        /// Decoded Huffman bitstream payload starting at `reliableAcknowledge`.
        raw_payload: Vec<u8>,
    },
    /// Out-of-band `print` message text received from the server.
    Print(String),
    /// Session ended due to server OOB `disconnect` or timeout.
    Disconnected(String),
}

/// Parse a Quake III server target string (`"host"` defaulting to port `27960`,
/// `"host:port"`, numeric IPv4/IPv6, or bracketed `"[ipv6]:port"`).
///
/// # Errors
///
/// Returns [`NetClientError::InvalidAddress`] when the string is empty, contains
/// whitespace, specifies port `0` or an out-of-range port, has malformed IP syntax,
/// or fails hostname resolution.
pub(crate) fn parse_server_addr(input: &str) -> Result<SocketAddr, NetClientError> {
    resolve_server_addr(input, AddressFamily::Any)
}

/// Parse and resolve a Quake III server target string with an explicit [`AddressFamily`]
/// constraint (`Any`, `Ipv4Only`, or `Ipv6Only`).
///
/// Supports bracketed IPv6 (`"[::1]:27960"`, `"[::1]"`, `"[2001:db8::1]:27961"`,
/// `"[fe80::1%2]:27960"`), bare IPv6 (`"::1"`), IPv4 (`"1.2.3.4:27960"`, `"1.2.3.4"`),
/// and hostnames via [`ToSocketAddrs`] (resolving both IPv4 A and IPv6 AAAA records).
///
/// # Errors
///
/// Returns [`NetClientError::InvalidAddress`] when the string is empty, contains
/// whitespace, specifies port `0` or an out-of-range port, has malformed IP syntax,
/// fails DNS resolution, or does not match `family`.
pub(crate) fn resolve_server_addr(
    input: &str,
    family: AddressFamily,
) -> Result<SocketAddr, NetClientError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(NetClientError::InvalidAddress(
            "empty server address".to_owned(),
        ));
    }
    if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(NetClientError::InvalidAddress(format!(
            "whitespace is not allowed in server address {trimmed:?}"
        )));
    }

    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        if sock.port() == 0 {
            return Err(NetClientError::InvalidAddress(format!(
                "port must be non-zero in {trimmed:?}"
            )));
        }
        return check_addr_family(sock, family, trimmed);
    }

    if trimmed.starts_with('[') {
        let sock = parse_bracketed_ipv6(trimmed)?;
        return check_addr_family(sock, family, trimmed);
    }

    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return check_addr_family(SocketAddr::new(ip, DEFAULT_SERVER_PORT), family, trimmed);
    }

    let (host, port) = if let Some((host_part, port_part)) = trimmed.split_once(':') {
        if host_part.is_empty() || port_part.contains(':') {
            return Err(NetClientError::InvalidAddress(format!(
                "malformed host:port {trimmed:?}"
            )));
        }
        let port = parse_nonzero_port(port_part, trimmed)?;
        (host_part, port)
    } else {
        (trimmed, DEFAULT_SERVER_PORT)
    };

    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        let ip = host.parse::<Ipv4Addr>().map_err(|err| {
            NetClientError::InvalidAddress(format!("invalid IPv4 address {host:?}: {err}"))
        })?;
        return check_addr_family(SocketAddr::V4(SocketAddrV4::new(ip, port)), family, trimmed);
    }

    let resolved = (host, port).to_socket_addrs().map_err(|err| {
        NetClientError::InvalidAddress(format!("failed to resolve {trimmed:?}: {err}"))
    })?;
    select_resolved_addr(resolved, family, trimmed)
}

fn parse_bracketed_ipv6(trimmed: &str) -> Result<SocketAddr, NetClientError> {
    let rest = trimmed.strip_prefix('[').unwrap_or(trimmed);
    let Some(close_idx) = rest.find(']') else {
        return Err(NetClientError::InvalidAddress(format!(
            "unterminated IPv6 bracket in {trimmed:?}"
        )));
    };
    let host_part = &rest[..close_idx];
    let tail = &rest[close_idx + 1..];
    let (ip_str, scope_id) = match host_part.split_once('%') {
        Some((addr_str, scope_str)) => {
            let scope = scope_str.parse::<u32>().map_err(|err| {
                NetClientError::InvalidAddress(format!(
                    "invalid IPv6 scope id {scope_str:?} in {trimmed:?}: {err}"
                ))
            })?;
            (addr_str, scope)
        }
        None => (host_part, 0),
    };
    let ip = ip_str.parse::<Ipv6Addr>().map_err(|err| {
        NetClientError::InvalidAddress(format!("invalid IPv6 address {ip_str:?}: {err}"))
    })?;
    let port = if tail.is_empty() {
        DEFAULT_SERVER_PORT
    } else if let Some(port_str) = tail.strip_prefix(':') {
        parse_nonzero_port(port_str, trimmed)?
    } else {
        return Err(NetClientError::InvalidAddress(format!(
            "unexpected characters after IPv6 address in {trimmed:?}"
        )));
    };
    Ok(SocketAddr::V6(SocketAddrV6::new(ip, port, 0, scope_id)))
}

fn check_addr_family(
    addr: SocketAddr,
    family: AddressFamily,
    original: &str,
) -> Result<SocketAddr, NetClientError> {
    match (family, addr) {
        (AddressFamily::Ipv4Only, SocketAddr::V6(_)) => Err(NetClientError::InvalidAddress(
            format!("IPv6 address {original:?} rejected under IPv4-only mode"),
        )),
        (AddressFamily::Ipv6Only, SocketAddr::V4(_)) => Err(NetClientError::InvalidAddress(
            format!("IPv4 address {original:?} rejected under IPv6-only mode"),
        )),
        _ => Ok(addr),
    }
}

fn select_resolved_addr<I>(
    resolved: I,
    family: AddressFamily,
    original: &str,
) -> Result<SocketAddr, NetClientError>
where
    I: IntoIterator<Item = SocketAddr>,
{
    let mut ipv6_fallback = None;
    for addr in resolved {
        match family {
            AddressFamily::Any => {
                if addr.is_ipv4() {
                    return Ok(addr);
                }
                if ipv6_fallback.is_none() {
                    ipv6_fallback = Some(addr);
                }
            }
            AddressFamily::Ipv4Only => {
                if addr.is_ipv4() {
                    return Ok(addr);
                }
            }
            AddressFamily::Ipv6Only => {
                if addr.is_ipv6() {
                    return Ok(addr);
                }
            }
        }
    }
    match family {
        AddressFamily::Any => ipv6_fallback.ok_or_else(|| {
            NetClientError::InvalidAddress(format!("no socket addresses resolved for {original:?}"))
        }),
        AddressFamily::Ipv4Only => Err(NetClientError::InvalidAddress(format!(
            "no IPv4 address resolved for {original:?}"
        ))),
        AddressFamily::Ipv6Only => Err(NetClientError::InvalidAddress(format!(
            "no IPv6 address resolved for {original:?}"
        ))),
    }
}

/// Perform a one-shot out-of-band `getstatus` UDP query against `target`.
///
/// Returns the raw body following the `"statusResponse\n"` header line (the server
/// info string followed by any `"<score> <ping> \"<name>\"\n"` player lines).
///
/// # Errors
///
/// Returns [`NetClientError::BindFailed`] if an ephemeral socket cannot be opened,
/// [`NetClientError::IoError`] on socket send/receive failure, [`NetClientError::Timeout`]
/// if no `statusResponse` arrives within `timeout_ms`, or [`NetClientError::ProtocolError`]
/// if the target replies with a non-OOB or unexpected response.
pub(crate) fn query_server_status(
    target: SocketAddr,
    timeout_ms: u64,
) -> Result<String, NetClientError> {
    UdpClientSession::query_server_status(target, timeout_ms)
}

/// Non-blocking UDP Quake III Arena multiplayer client session.
#[derive(Debug)]
pub(crate) struct UdpClientSession {
    socket: UdpSocket,
    local_addr: SocketAddr,
    remote_addr: SocketAddr,
    state: NetSessionState,
    userinfo: ClientUserInfo,
    qport: u16,
    client_challenge: i32,
    challenge: i32,
    protocol_mode: ProtocolMode,
    forced_protocol_mode: Option<ProtocolMode>,
    challenge_format: ChallengeRequestFormat,
    retried_bad_challenge: bool,
    netchan: Option<NetChan>,
    connect_started_ms: i32,
    last_resend_ms: i32,
    last_packet_recv_ms: i32,
    last_packet_sent_ms: i32,
    last_poll_ms: i32,
    connect_timeout_ms: i32,
    inactivity_timeout_ms: i32,
    connect_packet_count: u32,
    client_num: Option<i32>,
    checksum_feed: i32,
    last_server_id: i32,
    server_map_name: Option<String>,
    gamestate_sv_pure: bool,
    gamestate_sv_paks: String,
    last_server_message: Option<String>,
    last_disconnect_phase: Option<NetSessionState>,
    reliable_sequence: i32,
    reliable_acknowledge: i32,
    server_command_sequence: i32,
    client_reliable_commands: Vec<String>,
    server_commands: Vec<String>,
    recv_buf: Vec<u8>,
    pending_voip_packet: Option<ClientVoipPacket>,
}

impl UdpClientSession {
    /// Parse `target` (`"host"` or `"host:port"`), bind a non-blocking UDP socket,
    /// send the initial `getchallenge` OOB datagram, and enter [`NetSessionState::Challenging`].
    ///
    /// # Errors
    ///
    /// Returns [`NetClientError::InvalidAddress`] if `target` is invalid,
    /// [`NetClientError::BindFailed`] if the socket cannot be bound or made non-blocking,
    /// or [`NetClientError::IoError`] if transmitting the initial `getchallenge` fails.
    pub(crate) fn connect(
        target: &str,
        userinfo: ClientUserInfo,
        now_ms: i32,
    ) -> Result<Self, NetClientError> {
        Self::connect_with_bind(target, userinfo, BindScope::AnyInterface, now_ms)
    }

    /// Connect to `target` using an explicit [`BindScope`] (`0.0.0.0:0`/`127.0.0.1:0`
    /// for IPv4 targets, or `[::]:0`/`[::1]:0` for IPv6 targets).
    ///
    /// # Errors
    ///
    /// Propagates address parsing, socket binding, or initial send errors.
    pub(crate) fn connect_with_bind(
        target: &str,
        userinfo: ClientUserInfo,
        bind_scope: BindScope,
        now_ms: i32,
    ) -> Result<Self, NetClientError> {
        Self::connect_with_family(target, AddressFamily::Any, userinfo, bind_scope, now_ms)
    }

    /// Connect to `target` using explicit [`AddressFamily`] and [`BindScope`] constraints.
    ///
    /// # Errors
    ///
    /// Propagates address parsing/resolution, socket binding, or initial send errors.
    pub(crate) fn connect_with_family(
        target: &str,
        family: AddressFamily,
        userinfo: ClientUserInfo,
        bind_scope: BindScope,
        now_ms: i32,
    ) -> Result<Self, NetClientError> {
        let remote_addr = resolve_server_addr(target, family)?;
        Self::connect_addr(remote_addr, userinfo, bind_scope, now_ms)
    }

    /// Connect directly to a resolved [`SocketAddr`].
    ///
    /// # Errors
    ///
    /// Returns [`NetClientError::BindFailed`] if binding/configuring the local socket fails
    /// or [`NetClientError::IoError`] if sending the initial `getchallenge` fails.
    pub(crate) fn connect_addr(
        remote_addr: SocketAddr,
        userinfo: ClientUserInfo,
        bind_scope: BindScope,
        now_ms: i32,
    ) -> Result<Self, NetClientError> {
        let bind_addr = bind_addr_for_target(remote_addr, bind_scope);
        let socket = UdpSocket::bind(bind_addr).map_err(NetClientError::BindFailed)?;
        socket
            .set_nonblocking(true)
            .map_err(NetClientError::BindFailed)?;
        let local_addr = socket.local_addr().map_err(NetClientError::BindFailed)?;

        let qport = derive_qport(local_addr.port(), now_ms);
        let client_challenge = derive_client_challenge(remote_addr, local_addr.port(), now_ms);

        let session = Self {
            socket,
            local_addr,
            remote_addr,
            state: NetSessionState::Challenging,
            userinfo,
            qport,
            client_challenge,
            challenge: client_challenge,
            protocol_mode: ProtocolMode::Legacy68,
            forced_protocol_mode: None,
            challenge_format: ChallengeRequestFormat::Extended,
            retried_bad_challenge: false,
            netchan: None,
            connect_started_ms: now_ms,
            last_resend_ms: now_ms,
            last_packet_recv_ms: now_ms,
            last_packet_sent_ms: now_ms,
            last_poll_ms: now_ms,
            connect_timeout_ms: DEFAULT_CONNECT_TIMEOUT_MS,
            inactivity_timeout_ms: DEFAULT_INACTIVITY_TIMEOUT_MS,
            connect_packet_count: 1,
            client_num: None,
            checksum_feed: 0,
            last_server_id: 0,
            server_map_name: None,
            gamestate_sv_pure: false,
            gamestate_sv_paks: String::new(),
            last_server_message: None,
            last_disconnect_phase: None,
            reliable_sequence: 0,
            reliable_acknowledge: 0,
            server_command_sequence: 0,
            client_reliable_commands: vec![String::new(); MAX_RELIABLE_COMMANDS],
            server_commands: vec![String::new(); MAX_RELIABLE_COMMANDS],
            recv_buf: vec![0_u8; MAX_MSGLEN],
            pending_voip_packet: None,
        };

        let pkt = build_getchallenge_packet(client_challenge);
        session.socket.send_to(&pkt, remote_addr)?;
        Ok(session)
    }

    /// Current session lifecycle state.
    #[must_use]
    pub(crate) const fn state(&self) -> NetSessionState {
        self.state
    }

    /// Remote server socket address.
    #[must_use]
    pub(crate) const fn remote_addr(&self) -> SocketAddr {
        self.remote_addr
    }

    /// Bound local UDP socket address.
    #[must_use]
    pub(crate) const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Client `qport` sent in connect userinfo and `NetChan` headers.
    #[must_use]
    pub(crate) const fn qport(&self) -> u16 {
        self.qport
    }

    /// Active server challenge token (or client nonce while still `Challenging`).
    #[must_use]
    pub(crate) const fn challenge(&self) -> i32 {
        self.challenge
    }

    /// Negotiated wire protocol version (`68` or `71`).
    #[must_use]
    pub(crate) const fn protocol(&self) -> i32 {
        self.protocol_mode.version()
    }

    /// Negotiated wire protocol mode.
    #[must_use]
    pub(crate) const fn protocol_mode(&self) -> ProtocolMode {
        self.protocol_mode
    }

    /// Assigned client slot parsed from `SVC_GAMESTATE`, if received.
    #[must_use]
    pub(crate) const fn client_num(&self) -> Option<i32> {
        self.client_num
    }

    /// Pure checksum feed parsed from `SVC_GAMESTATE` (used as `UserCmd` delta XOR seed).
    #[must_use]
    pub(crate) const fn checksum_feed(&self) -> i32 {
        self.checksum_feed
    }

    /// Server instance ID (`sv_serverid`) parsed from `CS_SYSTEMINFO` in `SVC_GAMESTATE`.
    #[must_use]
    pub(crate) const fn server_id(&self) -> i32 {
        self.last_server_id
    }

    /// Map name (`mapname`) parsed from `CS_SERVERINFO` in `SVC_GAMESTATE`, if advertised.
    #[must_use]
    pub(crate) fn server_map_name(&self) -> Option<&str> {
        self.server_map_name.as_deref()
    }

    /// Whether the server advertised `sv_pure 1` in `CS_SYSTEMINFO`.
    #[must_use]
    pub(crate) const fn gamestate_sv_pure(&self) -> bool {
        self.gamestate_sv_pure
    }

    /// Raw space-separated `sv_paks` checksum list from `CS_SYSTEMINFO`.
    #[must_use]
    pub(crate) fn gamestate_sv_paks(&self) -> &str {
        &self.gamestate_sv_paks
    }

    /// Most recent OOB `print` message received from the server (`clc.serverMessage`).
    #[must_use]
    pub(crate) fn last_server_message(&self) -> Option<&str> {
        self.last_server_message.as_deref()
    }

    /// Session phase in which the most recent timeout or server disconnect occurred.
    #[must_use]
    pub(crate) const fn last_disconnect_phase(&self) -> Option<NetSessionState> {
        self.last_disconnect_phase
    }

    /// Override the `checksum_feed` used for `CLC_MOVE` keyed delta encoding.
    pub(crate) fn set_checksum_feed(&mut self, checksum_feed: i32) {
        self.checksum_feed = checksum_feed;
    }

    /// Configure the handshake timeout in milliseconds (clamped to `>= 1`).
    pub(crate) fn set_connect_timeout_ms(&mut self, timeout_ms: i32) {
        self.connect_timeout_ms = timeout_ms.max(1);
    }

    /// Configure connected inactivity timeout in milliseconds (`<= 0` disables timeout).
    pub(crate) fn set_inactivity_timeout_ms(&mut self, timeout_ms: i32) {
        self.inactivity_timeout_ms = timeout_ms.max(0);
    }

    /// Update the [`ClientUserInfo`] used for `connect` handshakes.
    pub(crate) fn set_userinfo(&mut self, userinfo: ClientUserInfo) {
        self.userinfo = userinfo;
    }

    /// Last incoming `NetChan` sequence number (`0` before any server packet is accepted).
    #[must_use]
    pub(crate) fn incoming_sequence(&self) -> i32 {
        self.netchan
            .as_ref()
            .map_or(0, |chan| chan.incoming_sequence)
    }

    /// Next outgoing `NetChan` sequence number (`0` when disconnected).
    #[must_use]
    pub(crate) fn outgoing_sequence(&self) -> i32 {
        self.netchan
            .as_ref()
            .map_or(0, |chan| chan.outgoing_sequence)
    }

    /// Highest client reliable command sequence acknowledged by the server.
    #[must_use]
    pub(crate) const fn reliable_acknowledge(&self) -> i32 {
        self.reliable_acknowledge
    }

    /// Highest reliable server command sequence received so far.
    #[must_use]
    pub(crate) const fn server_command_sequence(&self) -> i32 {
        self.server_command_sequence
    }

    /// Number of handshake packets sent in the current `Challenging` or `Connecting` phase.
    #[must_use]
    pub(crate) const fn connect_packet_count(&self) -> u32 {
        self.connect_packet_count
    }

    /// Drain all currently queued non-blocking UDP packets, advance handshake retransmits
    /// and timeouts at `now_ms`, and return all resulting [`NetServerEvent`]s in order.
    pub(crate) fn poll(&mut self, now_ms: i32) -> Vec<NetServerEvent> {
        self.last_poll_ms = now_ms;
        if self.state == NetSessionState::Disconnected {
            return Vec::new();
        }

        let mut events = Vec::new();
        for _ in 0..MAX_PACKETS_PER_POLL {
            if self.state == NetSessionState::Disconnected {
                break;
            }
            let recv = self.socket.recv_from(&mut self.recv_buf);
            match recv {
                Ok((len, from)) => {
                    if len == 0 {
                        continue;
                    }
                    let packet = self.recv_buf[..len].to_vec();
                    if is_oob_packet(&packet) {
                        self.handle_oob_packet(&packet, from, now_ms, &mut events);
                    } else if same_socket_endpoint(from, self.remote_addr)
                        && matches!(
                            self.state,
                            NetSessionState::Connected | NetSessionState::Active
                        )
                    {
                        self.handle_netchan_packet(&packet, now_ms, &mut events);
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {
                    // ICMP port unreachable may surface as ConnectionReset on UDP recv;
                    // ignore it so normal handshake timeout/retransmit logic stays deterministic.
                }
                Err(_) => {
                    break;
                }
            }
        }

        self.advance_timers(now_ms, &mut events);
        events
    }

    /// Queue a Protocol 71 `CLC_VOIP_OPUS` packet to attach to the next transmitted
    /// client command datagram (`CL_WritePacket`). Ignored on legacy Protocol 68 sessions.
    pub(crate) fn queue_voip_packet(&mut self, packet: ClientVoipPacket) {
        if self.protocol_mode == ProtocolMode::Ioq3 {
            self.pending_voip_packet = Some(packet);
        }
    }

    /// Encode and transmit a Quake III client command packet containing `CLC_CLIENTCOMMAND`
    /// entries and a `CLC_MOVE` keyed-delta `UserCmd` batch over `NetChan`.
    ///
    /// # Errors
    ///
    /// Returns [`NetClientError::ProtocolError`] when not connected or if the message
    /// overflows `MAX_MSGLEN`, or [`NetClientError::IoError`] if UDP transmission fails.
    pub(crate) fn send_usercmds(
        &mut self,
        server_id: i32,
        msg_ack: i32,
        reliable_ack: i32,
        cmds: &[UserCmd],
        reliable_cmds: &[(i32, &str)],
    ) -> Result<(), NetClientError> {
        self.send_usercmds_with_mode(
            server_id,
            msg_ack,
            reliable_ack,
            cmds,
            reliable_cmds,
            MoveDeltaMode::Delta,
        )
    }

    /// Encode and transmit a Quake III client command packet with an explicit [`MoveDeltaMode`].
    ///
    /// # Errors
    ///
    /// Returns [`NetClientError::ProtocolError`] when not connected or if the message
    /// overflows `MAX_MSGLEN`, or [`NetClientError::IoError`] if UDP transmission fails.
    pub(crate) fn send_usercmds_with_mode(
        &mut self,
        server_id: i32,
        msg_ack: i32,
        reliable_ack: i32,
        cmds: &[UserCmd],
        reliable_cmds: &[(i32, &str)],
        delta_mode: MoveDeltaMode,
    ) -> Result<(), NetClientError> {
        if !matches!(
            self.state,
            NetSessionState::Connected | NetSessionState::Active
        ) || self.netchan.is_none()
        {
            return Err(NetClientError::ProtocolError(
                "cannot send usercmds while not connected".to_owned(),
            ));
        }

        self.last_server_id = server_id;
        for &(seq, text) in reliable_cmds {
            self.record_client_reliable(seq, text);
        }

        let ack_server_cmd = self.server_command_for_ack(reliable_ack).to_owned();
        let pending_voip = if self.protocol_mode == ProtocolMode::Ioq3 {
            self.pending_voip_packet.take()
        } else {
            self.pending_voip_packet = None;
            None
        };
        let mut payload = encode_client_command_payload(&ClientCommandPacket {
            server_id,
            msg_ack,
            reliable_ack,
            checksum_feed: self.checksum_feed,
            ack_server_cmd: &ack_server_cmd,
            cmds,
            reliable_cmds,
            delta_mode,
            voip_packet: pending_voip.as_ref(),
        })?;

        let now_ms = self.last_poll_ms;
        let remote_addr = self.remote_addr;
        let Some(chan) = self.netchan.as_mut() else {
            return Err(NetClientError::ProtocolError(
                "netchan not initialized".to_owned(),
            ));
        };

        if chan.compat {
            cl_netchan_encode(
                &mut payload,
                chan.challenge,
                server_id,
                msg_ack,
                &ack_server_cmd,
            );
        }

        let mut send_err: Option<io::Error> = None;
        let mut sink = |_sock: NetSrc, datagram: &[u8], _adr| {
            if send_err.is_none()
                && let Err(err) = self.socket.send_to(datagram, remote_addr)
            {
                send_err = Some(err);
            }
        };

        chan.transmit(payload.len(), &payload, now_ms, &mut sink)
            .map_err(|err| NetClientError::ProtocolError(err.to_string()))?;
        while chan.unsent_fragments {
            chan.transmit_next_fragment(now_ms, &mut sink);
        }

        if let Some(err) = send_err {
            return Err(NetClientError::IoError(err));
        }

        self.last_packet_sent_ms = now_ms;
        Ok(())
    }

    /// Transmit a reliable `"disconnect"` client command packet burst to the server
    /// (matching `CL_Disconnect` sending `"disconnect"` 3 times for UDP loss resilience).
    ///
    /// Does nothing if the session does not yet have an active `NetChan`.
    pub(crate) fn send_disconnect(&mut self) {
        if !matches!(
            self.state,
            NetSessionState::Connected | NetSessionState::Active
        ) || self.netchan.is_none()
        {
            return;
        }

        let next_seq = self.reliable_sequence.wrapping_add(1);
        let server_id = self.last_server_id;
        let msg_ack = self.incoming_sequence();
        let reliable_ack = self.server_command_sequence;
        let cmds = [(next_seq, "disconnect")];
        for _ in 0..DISCONNECT_BURST_COUNT {
            let _ = self.send_usercmds(server_id, msg_ack, reliable_ack, &[], &cmds);
        }
    }

    /// Notify the server with a `"disconnect"` burst (when connected) and reset the
    /// session back to [`NetSessionState::Disconnected`].
    pub(crate) fn disconnect(&mut self) {
        self.send_disconnect();
        self.reset_to_disconnected();
    }

    /// Perform a one-shot out-of-band `getstatus` query against `target` with a deadline
    /// of `timeout_ms` milliseconds.
    ///
    /// # Errors
    ///
    /// Returns [`NetClientError::BindFailed`], [`NetClientError::IoError`],
    /// [`NetClientError::Timeout`], or [`NetClientError::ProtocolError`].
    pub(crate) fn query_server_status(
        target: SocketAddr,
        timeout_ms: u64,
    ) -> Result<String, NetClientError> {
        let bind_addr = bind_addr_for_target(target, BindScope::AnyInterface);
        let socket = UdpSocket::bind(bind_addr).map_err(NetClientError::BindFailed)?;

        let total_timeout = Duration::from_millis(timeout_ms.max(1));
        let deadline = Instant::now() + total_timeout;

        let request = build_oob_print("getstatus");
        socket.send_to(&request, target)?;

        let mut buf = vec![0_u8; MAX_MSGLEN];
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(NetClientError::Timeout(format!(
                    "getstatus timed out after {timeout_ms} ms for {target}"
                )));
            }
            let remaining = deadline.saturating_duration_since(now);
            socket
                .set_read_timeout(Some(remaining))
                .map_err(NetClientError::BindFailed)?;

            match socket.recv_from(&mut buf) {
                Ok((len, from)) => {
                    if !same_socket_endpoint(from, target) {
                        continue;
                    }
                    let packet = &buf[..len];
                    if !is_oob_packet(packet) {
                        return Err(NetClientError::ProtocolError(
                            "non-OOB reply received for getstatus".to_owned(),
                        ));
                    }
                    return parse_status_response_body(packet);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(NetClientError::Timeout(format!(
                        "getstatus timed out after {timeout_ms} ms for {target}"
                    )));
                }
                Err(err) => return Err(NetClientError::IoError(err)),
            }
        }
    }

    fn handle_oob_packet(
        &mut self,
        packet: &[u8],
        from: SocketAddr,
        now_ms: i32,
        events: &mut Vec<NetServerEvent>,
    ) {
        let mut msg = Msg::from_bytes(packet);
        msg.begin_reading_oob();
        let _ = msg.read_long();

        let header_line = msg.read_string_line();
        let header_trimmed = header_line.trim_end_matches('\r');

        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(header_trimmed.as_bytes()));
        if cmd.argc() == 0 {
            return;
        }

        let command = String::from_utf8_lossy(cmd.argv(0));

        if command.eq_ignore_ascii_case("challengeResponse") {
            self.handle_challenge_response(&cmd, from, now_ms, events);
        } else if command.eq_ignore_ascii_case("connectResponse") {
            self.handle_connect_response(&cmd, from, now_ms, events);
        } else if command.eq_ignore_ascii_case("print") {
            if same_socket_endpoint(from, self.remote_addr) {
                self.last_packet_recv_ms = now_ms;
                let text = read_oob_body_text(&cmd, &mut msg);
                self.handle_oob_print(&text, now_ms, events);
            }
        } else if command.eq_ignore_ascii_case("disconnect")
            && same_socket_endpoint(from, self.remote_addr)
        {
            let reason = read_oob_reason_text(&cmd, &mut msg);
            self.last_disconnect_phase = Some(self.state);
            self.reset_to_disconnected();
            events.push(NetServerEvent::Disconnected(reason));
        }
    }

    fn handle_oob_print(&mut self, text: &str, now_ms: i32, events: &mut Vec<NetServerEvent>) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            self.last_server_message = Some(trimmed.to_owned());
        }
        events.push(NetServerEvent::Print(text.to_owned()));

        if !matches!(
            self.state,
            NetSessionState::Challenging | NetSessionState::Connecting
        ) {
            return;
        }

        if let Some(target_mode) = detect_protocol_mismatch_target(trimmed) {
            if self.forced_protocol_mode.is_none() && target_mode != self.protocol_mode {
                self.protocol_mode = target_mode;
                self.forced_protocol_mode = Some(target_mode);
                self.connect_started_ms = now_ms;
                self.last_resend_ms = now_ms;
                self.last_packet_sent_ms = now_ms;
                events.push(NetServerEvent::Print(format!(
                    "Auto-switching to protocol {} and retrying...\n",
                    target_mode.version()
                )));
                match self.state {
                    NetSessionState::Connecting => self.send_connect_packet(),
                    NetSessionState::Challenging => self.send_getchallenge_packet(),
                    NetSessionState::Disconnected
                    | NetSessionState::Connected
                    | NetSessionState::Active => {}
                }
                return;
            }
            self.disconnect_with_reason(trimmed, events);
            return;
        }

        if self.state == NetSessionState::Challenging && is_game_mismatch_message(trimmed) {
            if self.challenge_format != ChallengeRequestFormat::Plain {
                self.challenge_format = ChallengeRequestFormat::Plain;
                self.connect_started_ms = now_ms;
                self.last_resend_ms = now_ms;
                self.last_packet_sent_ms = now_ms;
                self.send_getchallenge_packet();
                return;
            }
            self.disconnect_with_reason(trimmed, events);
            return;
        }

        if self.state == NetSessionState::Connecting && is_bad_challenge_message(trimmed) {
            if !self.retried_bad_challenge {
                self.retried_bad_challenge = true;
                self.state = NetSessionState::Challenging;
                self.connect_started_ms = now_ms;
                self.last_resend_ms = now_ms;
                self.last_packet_sent_ms = now_ms;
                self.connect_packet_count = 1;
                self.send_getchallenge_packet();
                return;
            }
            self.disconnect_with_reason(trimmed, events);
            return;
        }

        if self.state == NetSessionState::Connecting || is_explicit_rejection_message(trimmed) {
            self.disconnect_with_reason(trimmed, events);
        }
    }

    fn disconnect_with_reason(&mut self, reason: &str, events: &mut Vec<NetServerEvent>) {
        let message = if reason.is_empty() {
            "Connection rejected by server".to_owned()
        } else {
            reason.to_owned()
        };
        self.last_disconnect_phase = Some(self.state);
        self.reset_to_disconnected();
        events.push(NetServerEvent::Disconnected(message));
    }

    fn handle_challenge_response(
        &mut self,
        cmd: &CmdSystem,
        from: SocketAddr,
        now_ms: i32,
        events: &mut Vec<NetServerEvent>,
    ) {
        if self.state != NetSessionState::Challenging {
            return;
        }

        let Some(server_challenge) = parse_strict_i32(cmd.argv(1)) else {
            return;
        };

        let client_echo = if cmd.argv(2).is_empty() {
            None
        } else {
            parse_strict_i32(cmd.argv(2))
        };

        let protocol_mode = if let Some(forced) = self.forced_protocol_mode {
            forced
        } else if parse_strict_i32(cmd.argv(3)) == Some(PROTOCOL_IOQ3_VERSION) {
            ProtocolMode::Ioq3
        } else {
            ProtocolMode::Legacy68
        };

        let same_peer = same_socket_endpoint(from, self.remote_addr);
        match protocol_mode {
            ProtocolMode::Legacy68 => {
                if !same_peer && client_echo != Some(self.client_challenge) {
                    return;
                }
            }
            ProtocolMode::Ioq3 => {
                if self.forced_protocol_mode.is_none() && client_echo != Some(self.client_challenge)
                {
                    return;
                }
                if !same_peer && client_echo != Some(self.client_challenge) {
                    return;
                }
            }
        }

        self.protocol_mode = protocol_mode;
        self.challenge = server_challenge;
        self.remote_addr = from;
        self.state = NetSessionState::Connecting;
        self.connect_started_ms = now_ms;
        self.last_packet_recv_ms = now_ms;
        self.last_resend_ms = now_ms;
        self.last_packet_sent_ms = now_ms;
        self.connect_packet_count = 1;

        events.push(NetServerEvent::Challenged {
            challenge: server_challenge,
        });

        self.send_connect_packet();
    }

    fn handle_connect_response(
        &mut self,
        cmd: &CmdSystem,
        from: SocketAddr,
        now_ms: i32,
        events: &mut Vec<NetServerEvent>,
    ) {
        if self.state != NetSessionState::Connecting
            || !same_socket_endpoint(from, self.remote_addr)
        {
            return;
        }

        let echo_raw = cmd.argv(1);
        match self.protocol_mode {
            ProtocolMode::Ioq3 => {
                if parse_strict_i32(echo_raw) != Some(self.challenge) {
                    return;
                }
            }
            ProtocolMode::Legacy68 => {
                if !echo_raw.is_empty() && parse_strict_i32(echo_raw) != Some(self.challenge) {
                    return;
                }
            }
        }

        let mut chan = NetChan::new();
        chan.setup(
            NetSrc::Client,
            socket_addr_to_net_adr(self.remote_addr),
            i32::from(self.qport),
            self.challenge,
            self.protocol_mode.is_legacy_compat(),
        );
        self.netchan = Some(chan);
        self.state = NetSessionState::Connected;
        self.connect_started_ms = now_ms;
        self.last_packet_recv_ms = now_ms;
        events.push(NetServerEvent::Connected);
    }

    fn handle_netchan_packet(
        &mut self,
        packet: &[u8],
        now_ms: i32,
        events: &mut Vec<NetServerEvent>,
    ) {
        let mut msg = Msg::from_packet(packet, MAX_MSGLEN);
        let (server_message_sequence, challenge, compat) = {
            let Some(chan) = self.netchan.as_mut() else {
                return;
            };
            if !chan.process(&mut msg) {
                return;
            }
            (chan.incoming_sequence, chan.challenge, chan.compat)
        };

        self.last_packet_recv_ms = now_ms;

        let readcount = usize::try_from(msg.readcount().max(0)).unwrap_or(0);
        let cursize = usize::try_from(msg.cursize().max(0))
            .unwrap_or(0)
            .min(msg.data().len());
        let Some(body_slice) = msg.data().get(readcount..cursize) else {
            return;
        };
        let mut raw_payload = body_slice.to_vec();

        if compat {
            let ack = peek_reliable_acknowledge(&raw_payload);
            let reliable_cmd = self.client_reliable_for_ack(ack).to_owned();
            cl_netchan_decode(
                &mut raw_payload,
                challenge,
                server_message_sequence,
                &reliable_cmd,
            );
        }

        let kind = self.inspect_server_payload(&raw_payload);
        match kind {
            ServerPacketKind::Gamestate => {
                self.state = NetSessionState::Active;
                events.push(NetServerEvent::GamestateReceived {
                    server_message_sequence,
                    raw_payload,
                });
            }
            ServerPacketKind::Snapshot => {
                events.push(NetServerEvent::SnapshotPacket {
                    server_message_sequence,
                    raw_payload,
                });
            }
        }
    }

    fn inspect_server_payload(&mut self, raw_payload: &[u8]) -> ServerPacketKind {
        let mut msg = Msg::from_bytes(raw_payload);
        msg.begin_reading();

        let reliable_ack = msg.read_long();
        if msg.readcount() > msg.cursize() {
            return ServerPacketKind::Snapshot;
        }
        self.reliable_acknowledge = reliable_ack;

        let mut kind = ServerPacketKind::Snapshot;

        loop {
            if msg.readcount() > msg.cursize() {
                break;
            }
            let cmd = msg.read_byte();
            if msg.readcount() > msg.cursize() || cmd == SVC_EOF {
                break;
            }
            match cmd {
                SVC_NOP => {}
                SVC_SERVERCOMMAND => {
                    let seq = msg.read_long();
                    if msg.readcount() > msg.cursize() {
                        break;
                    }
                    let text = msg.read_string();
                    if msg.readcount() > msg.cursize() {
                        break;
                    }
                    self.record_server_command(seq, &text);
                }
                SVC_GAMESTATE => {
                    kind = ServerPacketKind::Gamestate;
                    self.try_extract_gamestate_metadata(&mut msg);
                }
                // `SVC_SNAPSHOT` and all other connected server messages are surfaced
                // as `NetServerEvent::SnapshotPacket`.
                _ => {
                    break;
                }
            }
        }

        kind
    }

    fn try_extract_gamestate_metadata(&mut self, msg: &mut Msg) {
        let server_cmd_seq = msg.read_long();
        if msg.readcount() > msg.cursize() {
            return;
        }
        self.server_command_sequence = server_cmd_seq;

        let null_state = EntityState::default();
        loop {
            let sub_cmd = msg.read_byte();
            if msg.readcount() > msg.cursize() {
                return;
            }
            if sub_cmd == SVC_EOF {
                break;
            }
            if sub_cmd == SVC_CONFIGSTRING {
                let idx = msg.read_short();
                if msg.readcount() > msg.cursize() || !(0..MAX_CONFIGSTRINGS).contains(&idx) {
                    return;
                }
                let raw_cs = msg.read_big_string();
                if msg.readcount() > msg.cursize() {
                    return;
                }
                if idx == 0 {
                    if let Ok(map_bytes) = info_value_for_key(raw_cs.as_bytes(), b"mapname")
                        && !map_bytes.is_empty()
                    {
                        self.server_map_name =
                            Some(String::from_utf8_lossy(&map_bytes).into_owned());
                    }
                } else if idx == 1 {
                    if let Ok(id_bytes) = info_value_for_key(raw_cs.as_bytes(), b"sv_serverid")
                        && let Ok(parsed) = String::from_utf8_lossy(&id_bytes).trim().parse::<i32>()
                    {
                        self.last_server_id = parsed;
                    }
                    if let Ok(pure_bytes) = info_value_for_key(raw_cs.as_bytes(), b"sv_pure") {
                        self.gamestate_sv_pure = String::from_utf8_lossy(&pure_bytes)
                            .trim()
                            .parse::<i32>()
                            .is_ok_and(|v| v != 0);
                    }
                    if let Ok(paks_bytes) = info_value_for_key(raw_cs.as_bytes(), b"sv_paks") {
                        self.gamestate_sv_paks = String::from_utf8_lossy(&paks_bytes).into_owned();
                    }
                }
            } else if sub_cmd == SVC_BASELINE {
                let Ok(entity_num) = msg.read_bits(GENTITYNUM_BITS) else {
                    return;
                };
                if msg.readcount() > msg.cursize() || !(0..MAX_GENTITIES).contains(&entity_num) {
                    return;
                }
                let _ = msg.read_delta_entity(&null_state, entity_num);
                if msg.readcount() > msg.cursize() {
                    return;
                }
            } else {
                return;
            }
        }

        let client_num = msg.read_long();
        if msg.readcount() > msg.cursize() {
            return;
        }
        let checksum_feed = msg.read_long();
        if msg.readcount() > msg.cursize() {
            return;
        }
        self.client_num = Some(client_num);
        self.checksum_feed = checksum_feed;
    }

    fn advance_timers(&mut self, now_ms: i32, events: &mut Vec<NetServerEvent>) {
        match self.state {
            NetSessionState::Disconnected => {}
            NetSessionState::Challenging | NetSessionState::Connecting => {
                if now_ms.wrapping_sub(self.connect_started_ms) >= self.connect_timeout_ms {
                    self.last_disconnect_phase = Some(self.state);
                    self.reset_to_disconnected();
                    events.push(NetServerEvent::Disconnected(
                        "Server connection timed out".to_owned(),
                    ));
                    return;
                }
                if now_ms.wrapping_sub(self.last_resend_ms) >= RETRANSMIT_TIMEOUT_MS {
                    self.last_resend_ms = now_ms;
                    self.last_packet_sent_ms = now_ms;
                    self.connect_packet_count = self.connect_packet_count.saturating_add(1);
                    match self.state {
                        NetSessionState::Challenging => {
                            self.send_getchallenge_packet();
                        }
                        NetSessionState::Connecting => {
                            self.send_connect_packet();
                        }
                        NetSessionState::Disconnected
                        | NetSessionState::Connected
                        | NetSessionState::Active => {}
                    }
                }
            }
            NetSessionState::Connected => {
                let effective_timeout = if self.inactivity_timeout_ms > 0 {
                    self.connect_timeout_ms.min(self.inactivity_timeout_ms)
                } else {
                    self.connect_timeout_ms
                };
                if now_ms.wrapping_sub(self.last_packet_recv_ms) >= effective_timeout {
                    self.last_disconnect_phase = Some(NetSessionState::Connected);
                    self.reset_to_disconnected();
                    events.push(NetServerEvent::Disconnected(
                        "Server connection timed out".to_owned(),
                    ));
                }
            }
            NetSessionState::Active => {
                if self.inactivity_timeout_ms > 0
                    && now_ms.wrapping_sub(self.last_packet_recv_ms) >= self.inactivity_timeout_ms
                {
                    self.last_disconnect_phase = Some(NetSessionState::Active);
                    self.reset_to_disconnected();
                    events.push(NetServerEvent::Disconnected(
                        "Server connection timed out".to_owned(),
                    ));
                }
            }
        }
    }

    fn send_getchallenge_packet(&self) {
        let pkt = if self.challenge_format == ChallengeRequestFormat::Plain
            || self.connect_packet_count.is_multiple_of(2)
        {
            build_plain_getchallenge_packet()
        } else {
            build_getchallenge_packet(self.client_challenge)
        };
        let _ = self.socket.send_to(&pkt, self.remote_addr);
    }

    fn send_connect_packet(&self) {
        let info = self.userinfo.format_connect_string(
            self.protocol_mode.version(),
            self.qport,
            self.challenge,
        );
        let pkt = build_connect_packet(&info);
        let _ = self.socket.send_to(&pkt, self.remote_addr);
    }

    fn record_client_reliable(&mut self, seq: i32, text: &str) {
        if seq.wrapping_sub(self.reliable_sequence) > 0 {
            self.reliable_sequence = seq;
        }
        let slot = reliable_slot(seq);
        if let Some(entry) = self.client_reliable_commands.get_mut(slot) {
            entry.clear();
            entry.push_str(truncate_utf8(text, MAX_STRING_CHARS - 1));
        }
    }

    fn client_reliable_for_ack(&self, ack: i32) -> &str {
        if ack <= 0 {
            return "";
        }
        let slot = reliable_slot(ack);
        self.client_reliable_commands
            .get(slot)
            .map_or("", String::as_str)
    }

    fn record_server_command(&mut self, seq: i32, text: &str) {
        if seq.wrapping_sub(self.server_command_sequence) <= 0 {
            return;
        }
        self.server_command_sequence = seq;
        let slot = reliable_slot(seq);
        if let Some(entry) = self.server_commands.get_mut(slot) {
            entry.clear();
            entry.push_str(text);
        }
    }

    fn server_command_for_ack(&self, ack: i32) -> &str {
        if ack <= 0 {
            return "";
        }
        let slot = reliable_slot(ack);
        self.server_commands.get(slot).map_or("", String::as_str)
    }

    fn reset_to_disconnected(&mut self) {
        self.state = NetSessionState::Disconnected;
        self.netchan = None;
        self.challenge = 0;
        self.client_challenge = 0;
        self.connect_packet_count = 0;
        self.client_num = None;
        self.checksum_feed = 0;
        self.last_server_id = 0;
        self.server_map_name = None;
        self.gamestate_sv_pure = false;
        self.gamestate_sv_paks.clear();
        self.forced_protocol_mode = None;
        self.challenge_format = ChallengeRequestFormat::Extended;
        self.retried_bad_challenge = false;
        self.reliable_sequence = 0;
        self.reliable_acknowledge = 0;
        self.server_command_sequence = 0;
        for entry in &mut self.client_reliable_commands {
            entry.clear();
        }
        for entry in &mut self.server_commands {
            entry.clear();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChallengeRequestFormat {
    Extended,
    Plain,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServerPacketKind {
    Gamestate,
    Snapshot,
}

struct ClientCommandPacket<'a> {
    server_id: i32,
    msg_ack: i32,
    reliable_ack: i32,
    checksum_feed: i32,
    ack_server_cmd: &'a str,
    cmds: &'a [UserCmd],
    reliable_cmds: &'a [(i32, &'a str)],
    delta_mode: MoveDeltaMode,
    voip_packet: Option<&'a ClientVoipPacket>,
}

fn encode_client_command_payload(pkt: &ClientCommandPacket<'_>) -> Result<Vec<u8>, NetClientError> {
    let mut msg = Msg::new(MAX_MSGLEN);
    msg.bitstream();

    msg.write_long(pkt.server_id);
    msg.write_long(pkt.msg_ack);
    msg.write_long(pkt.reliable_ack);

    for &(seq, text) in pkt.reliable_cmds {
        msg.write_byte(CLC_CLIENTCOMMAND);
        msg.write_long(seq);
        msg.write_string(text);
    }

    if let Some(voip_pkt) = pkt.voip_packet {
        voip_pkt.write_to_msg(&mut msg);
    }

    if !pkt.cmds.is_empty() {
        let start = pkt.cmds.len().saturating_sub(MAX_PACKET_USERCMDS);
        let slice = &pkt.cmds[start..];
        let count_i32 = i32::try_from(slice.len()).unwrap_or(0);

        msg.write_byte(pkt.delta_mode.opcode());
        msg.write_byte(count_i32);

        let key = pkt.checksum_feed
            ^ pkt.msg_ack
            ^ hash_key(pkt.ack_server_cmd.as_bytes(), HASH_KEY_MAXLEN);
        let mut old_cmd = UserCmd::default();
        for cmd in slice {
            msg.write_delta_usercmd_key(key, &old_cmd, cmd);
            old_cmd = *cmd;
        }
    }

    msg.write_byte(CLC_EOF);

    if msg.overflowed() {
        return Err(NetClientError::ProtocolError(
            "client command packet overflowed MAX_MSGLEN".to_owned(),
        ));
    }

    let cursize = usize::try_from(msg.cursize().max(0))
        .unwrap_or(0)
        .min(msg.data().len());
    Ok(msg.data()[..cursize].to_vec())
}

fn is_oob_packet(packet: &[u8]) -> bool {
    packet.starts_with(&OOB_HEADER)
}

fn build_oob_print(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut packet = Vec::with_capacity(OOB_HEADER.len().saturating_add(bytes.len()));
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(bytes);
    packet
}

fn build_getchallenge_packet(client_challenge: i32) -> Vec<u8> {
    build_oob_print(&format!(
        "getchallenge {client_challenge} {GAMENAME_FOR_MASTER}"
    ))
}

fn build_plain_getchallenge_packet() -> Vec<u8> {
    build_oob_print("getchallenge")
}

/// Detect whether a server OOB `print` message reports a protocol version mismatch
/// targeting protocol 68 or 71 (e.g. `"Server uses protocol version 71."`).
fn detect_protocol_mismatch_target(text: &str) -> Option<ProtocolMode> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("protocol") {
        return None;
    }
    let after_protocol = lower.split("protocol").nth(1).unwrap_or("");
    for token in after_protocol.split(|c: char| !c.is_ascii_digit()) {
        if token.is_empty() {
            continue;
        }
        if let Ok(ver) = token.parse::<i32>() {
            return match ver {
                PROTOCOL_IOQ3_VERSION => Some(ProtocolMode::Ioq3),
                PROTOCOL_LEGACY_VERSION => Some(ProtocolMode::Legacy68),
                _ => None,
            };
        }
    }
    None
}

fn is_game_mismatch_message(text: &str) -> bool {
    text.to_ascii_lowercase().contains("game mismatch")
}

fn is_bad_challenge_message(text: &str) -> bool {
    text.to_ascii_lowercase().contains("bad challenge")
}

fn is_explicit_rejection_message(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "server is full",
        "invalid password",
        "incorrect password",
        "bad password",
        "password",
        "banned",
        "rejected",
        "refused",
        "denied",
        "kicked",
        "not allowed",
        "userinfo",
        "high pings",
        "low pings",
        "protocol version",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Build a Huffman-compressed `connect "<userinfo>"` OOB packet matching `CL_CheckForResend`
/// and `NET_OutOfBandData` (`Huff_Compress(&mbuf, 12)`).
fn build_connect_packet(userinfo: &str) -> Vec<u8> {
    let info_bytes = userinfo.as_bytes();
    let prefix = b"connect \"";
    let raw_len = OOB_HEADER.len() + prefix.len() + info_bytes.len() + 1;
    let buf_len = raw_len
        .saturating_add(CONNECT_HUFF_SLACK)
        .max(MAX_PACKETLEN);
    let mut buf = vec![0_u8; buf_len];

    let mut cursor = 0_usize;
    buf[cursor..cursor + OOB_HEADER.len()].copy_from_slice(&OOB_HEADER);
    cursor += OOB_HEADER.len();
    buf[cursor..cursor + prefix.len()].copy_from_slice(prefix);
    cursor += prefix.len();
    buf[cursor..cursor + info_bytes.len()].copy_from_slice(info_bytes);
    cursor += info_bytes.len();
    buf[cursor] = b'"';
    cursor += 1;

    let compressed_len = huff_compress(&mut buf, CONNECT_HUFF_OFFSET, cursor);
    buf.truncate(compressed_len.min(buf.len()));
    buf
}

fn parse_status_response_body(packet: &[u8]) -> Result<String, NetClientError> {
    let body = &packet[OOB_HEADER.len()..];
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_end_matches('\0');
    let (header, rest) = match trimmed.split_once('\n') {
        Some((h, r)) => (h.trim_end_matches('\r'), r),
        None => (trimmed.trim_end_matches('\r'), ""),
    };
    if !header.eq_ignore_ascii_case("statusResponse") {
        return Err(NetClientError::ProtocolError(format!(
            "unexpected OOB response {header:?} for getstatus"
        )));
    }
    Ok(rest.to_owned())
}

fn read_oob_body_text(cmd: &CmdSystem, msg: &mut Msg) -> String {
    let body = msg.read_string();
    if !body.is_empty() {
        body
    } else if cmd.argc() > 1 {
        String::from_utf8_lossy(&cmd.args()).into_owned()
    } else {
        String::new()
    }
}

fn read_oob_reason_text(cmd: &CmdSystem, msg: &mut Msg) -> String {
    if cmd.argc() > 1 {
        String::from_utf8_lossy(&cmd.args()).into_owned()
    } else {
        msg.read_string().trim_end_matches(['\r', '\n']).to_owned()
    }
}

fn peek_reliable_acknowledge(raw_payload: &[u8]) -> i32 {
    let mut msg = Msg::from_bytes(raw_payload);
    msg.begin_reading();
    msg.read_long()
}

/// Legacy protocol-68 client-to-server XOR payload scrambler (`CL_Netchan_Encode`).
fn cl_netchan_encode(
    payload: &mut [u8],
    challenge: i32,
    server_id: i32,
    message_acknowledge: i32,
    server_cmd: &str,
) {
    let initial_key = (challenge ^ server_id ^ message_acknowledge).to_le_bytes()[0];
    xor_scramble_from(payload, CL_ENCODE_START, initial_key, server_cmd);
}

/// Legacy protocol-68 server-to-client XOR payload unscrambler (`CL_Netchan_Decode`).
fn cl_netchan_decode(
    payload: &mut [u8],
    challenge: i32,
    server_message_sequence: i32,
    reliable_cmd: &str,
) {
    let initial_key = (challenge ^ server_message_sequence).to_le_bytes()[0];
    xor_scramble_from(payload, CL_DECODE_START, initial_key, reliable_cmd);
}

fn xor_scramble_from(payload: &mut [u8], start: usize, initial_key: u8, key_cmd: &str) {
    if payload.len() <= start {
        return;
    }
    let raw_bytes = key_cmd.as_bytes();
    let end = raw_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(raw_bytes.len());
    let cmd_bytes = &raw_bytes[..end];

    let mut index = 0_usize;
    let mut key = initial_key;

    for (i, byte) in payload.iter_mut().enumerate().skip(start) {
        if !cmd_bytes.is_empty() {
            if index >= cmd_bytes.len() {
                index = 0;
            }
            if let Some(&ch) = cmd_bytes.get(index) {
                let sanitized = if ch > 127 || ch == b'%' { b'.' } else { ch };
                let term = if (i & 1) != 0 {
                    sanitized.wrapping_shl(1)
                } else {
                    sanitized
                };
                key ^= term;
                index += 1;
            }
        }
        *byte ^= key;
    }
}

fn same_socket_endpoint(a: SocketAddr, b: SocketAddr) -> bool {
    match (a, b) {
        (SocketAddr::V4(va), SocketAddr::V4(vb)) => va == vb,
        (SocketAddr::V6(va), SocketAddr::V6(vb)) => {
            va.ip() == vb.ip() && va.port() == vb.port() && va.scope_id() == vb.scope_id()
        }
        _ => false,
    }
}

fn bind_addr_for_target(target: SocketAddr, scope: BindScope) -> SocketAddr {
    match (target, scope) {
        (SocketAddr::V4(_), BindScope::AnyInterface) => {
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        }
        (SocketAddr::V4(_), BindScope::LoopbackOnly) => {
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        }
        (SocketAddr::V6(_), BindScope::AnyInterface) => {
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
        }
        (SocketAddr::V6(_), BindScope::LoopbackOnly) => {
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0))
        }
    }
}

fn parse_nonzero_port(port_str: &str, full_input: &str) -> Result<u16, NetClientError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NetClientError::InvalidAddress(format!(
            "invalid port {port_str:?} in {full_input:?}"
        )));
    }
    let port = port_str.parse::<u16>().map_err(|err| {
        NetClientError::InvalidAddress(format!("port out of range in {full_input:?}: {err}"))
    })?;
    if port == 0 {
        return Err(NetClientError::InvalidAddress(format!(
            "port must be non-zero in {full_input:?}"
        )));
    }
    Ok(port)
}

fn parse_strict_i32(bytes: &[u8]) -> Option<i32> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<i32>().ok()
}

fn derive_qport(local_port: u16, now_ms: i32) -> u16 {
    let time_low = u16::from_le_bytes([now_ms.to_le_bytes()[0], now_ms.to_le_bytes()[1]]);
    let qport = local_port ^ time_low;
    if qport == 0 { 1 } else { qport }
}

fn derive_client_challenge(remote_addr: SocketAddr, local_port: u16, now_ms: i32) -> i32 {
    let mut hash = now_ms.cast_unsigned() ^ 0x51a3_c0de_u32;
    match remote_addr {
        SocketAddr::V4(v4) => {
            for byte in v4.ip().octets() {
                hash = hash.wrapping_mul(16_777_619) ^ u32::from(byte);
            }
            hash = hash.wrapping_mul(16_777_619) ^ u32::from(v4.port());
        }
        SocketAddr::V6(v6) => {
            for byte in v6.ip().octets() {
                hash = hash.wrapping_mul(16_777_619) ^ u32::from(byte);
            }
            hash = hash.wrapping_mul(16_777_619) ^ u32::from(v6.port());
        }
    }
    hash = hash.wrapping_mul(16_777_619) ^ u32::from(local_port);
    let challenge = hash.cast_signed();
    if challenge == 0 { 1 } else { challenge }
}

fn reliable_slot(sequence: i32) -> usize {
    usize::try_from(sequence & MAX_RELIABLE_MASK_I32).unwrap_or(0)
}

fn sanitize_userinfo_field(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_USERINFO_FIELD_LEN));
    for byte in raw.bytes() {
        if !q_isprint(i32::from(byte)) || matches!(byte, b'\\' | b';' | b'"') {
            continue;
        }
        if cleaned.len() >= MAX_USERINFO_FIELD_LEN {
            break;
        }
        cleaned.push(char::from(byte));
    }
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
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

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::io;
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
    use std::thread;
    use std::time::{Duration, Instant};

    use ioq3_qcommon::cmd::CmdSystem;
    use ioq3_qcommon::entity_state::EntityState;
    use ioq3_qcommon::huffman::huff_decompress;
    use ioq3_qcommon::msg::{Msg, UserCmd, hash_key};
    use ioq3_qcommon::net::{FRAGMENT_SIZE, MAX_MSGLEN, NetAdr, NetChan, NetSrc};
    use ioq3_qcommon::net_ip::socket_addr_to_net_adr;
    use ioq3_qcommon::q_shared::{info_validate, info_value_for_key};

    use super::{
        AddressFamily, BindScope, CLC_CLIENTCOMMAND, CLC_EOF, CLC_MOVE, CLC_MOVENODELTA,
        CONNECT_HUFF_OFFSET, ClientUserInfo, DEFAULT_SERVER_PORT, MoveDeltaMode, NetClientError,
        NetServerEvent, NetSessionState, OOB_HEADER, PROTOCOL_IOQ3_VERSION,
        PROTOCOL_LEGACY_VERSION, ProtocolMode, SVC_BASELINE, SVC_CONFIGSTRING, SVC_EOF,
        SVC_GAMESTATE, SVC_NOP, SVC_SERVERCOMMAND, SVC_SNAPSHOT, UdpClientSession,
        bind_addr_for_target, build_oob_print, cl_netchan_decode, cl_netchan_encode,
        parse_server_addr, query_server_status, resolve_server_addr, same_socket_endpoint,
        select_resolved_addr,
    };

    fn recv_with_timeout(sock: &UdpSocket, timeout_ms: u64) -> Option<(Vec<u8>, SocketAddr)> {
        sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)))
            .expect("set read timeout");
        let mut buf = vec![0_u8; MAX_MSGLEN];
        match sock.recv_from(&mut buf) {
            Ok((len, from)) => {
                buf.truncate(len);
                Some((buf, from))
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(err) => panic!("unexpected UDP recv error: {err}"),
        }
    }

    fn poll_until_events(
        session: &mut UdpClientSession,
        now_ms: i32,
        timeout_ms: u64,
    ) -> Vec<NetServerEvent> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let events = session.poll(now_ms);
            if !events.is_empty() || Instant::now() >= deadline {
                return events;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn build_large_gamestate_payload(
        reliable_ack: i32,
        server_cmd_seq: i32,
        server_cmd_text: &str,
        client_num: i32,
        checksum_feed: i32,
    ) -> Vec<u8> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        msg.write_long(reliable_ack);
        msg.write_byte(SVC_NOP);
        msg.write_byte(SVC_SERVERCOMMAND);
        msg.write_long(server_cmd_seq);
        msg.write_string(server_cmd_text);

        msg.write_byte(SVC_GAMESTATE);
        msg.write_long(server_cmd_seq);

        // Emit enough configstrings to guarantee payload exceeds FRAGMENT_SIZE (1300 bytes)
        // even after static Huffman compression so NetChan splits it into multiple fragments.
        for idx in 0..24_i32 {
            msg.write_byte(SVC_CONFIGSTRING);
            msg.write_short(idx);
            let value = format!(
                "\\sv_hostname\\RustArena-{idx}\\mapname\\q3dm1\\g_gametype\\0\\fraglimit\\20\\timelimit\\15\\seed\\{:08x}\\padding\\abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ_{idx}",
                idx.wrapping_mul(0x0123_4567)
            );
            msg.write_big_string(&value);
        }

        // Include one entity baseline (`write_delta_entity` writes `GENTITYNUM_BITS` itself).
        let null_ent = EntityState::default();
        let mut baseline = EntityState {
            number: 7,
            e_type: 1,
            modelindex: 3,
            ..EntityState::default()
        };
        baseline.pos.tr_base = [128.0, -64.0, 32.0];
        msg.write_byte(SVC_BASELINE);
        msg.write_delta_entity(&null_ent, Some(&baseline), true);

        msg.write_byte(SVC_EOF);
        msg.write_long(client_num);
        msg.write_long(checksum_feed);
        msg.write_byte(SVC_EOF);

        let cursize = usize::try_from(msg.cursize()).expect("positive cursize");
        assert!(
            cursize > FRAGMENT_SIZE,
            "gamestate payload ({cursize} bytes) must exceed FRAGMENT_SIZE ({FRAGMENT_SIZE}) to exercise NetChan fragmentation"
        );
        msg.data()[..cursize].to_vec()
    }

    fn build_snapshot_payload(reliable_ack: i32, server_time: i32) -> Vec<u8> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        msg.write_long(reliable_ack);
        msg.write_byte(SVC_SNAPSHOT);
        msg.write_long(server_time);
        msg.write_byte(0);
        msg.write_byte(0);
        msg.write_byte(SVC_EOF);
        let cursize = usize::try_from(msg.cursize()).expect("positive cursize");
        msg.data()[..cursize].to_vec()
    }

    fn decompress_connect_userinfo(packet: &[u8]) -> String {
        assert!(
            packet.starts_with(&OOB_HEADER),
            "connect packet must begin with OOB_HEADER"
        );
        assert_eq!(
            &packet[4..CONNECT_HUFF_OFFSET],
            b"connect ",
            "bytes 4..12 must be uncompressed 'connect '"
        );
        let mut buf = vec![0_u8; MAX_MSGLEN];
        buf[..packet.len()].copy_from_slice(packet);
        let new_len = huff_decompress(&mut buf, MAX_MSGLEN, CONNECT_HUFF_OFFSET, packet.len());
        buf.truncate(new_len);

        let mut msg = Msg::from_bytes(&buf);
        msg.begin_reading_oob();
        let _ = msg.read_long();
        let line = msg.read_string_line();
        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(line.as_bytes()));
        assert_eq!(
            String::from_utf8_lossy(cmd.argv(0)),
            "connect",
            "decompressed command verb must be 'connect'"
        );
        String::from_utf8_lossy(cmd.argv(1)).into_owned()
    }

    #[test]
    fn parse_server_addr_handles_default_port_explicit_port_ipv6_and_invalid() {
        let default_v4 = parse_server_addr("127.0.0.1").expect("bare IPv4 must parse");
        assert_eq!(
            default_v4,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, DEFAULT_SERVER_PORT)),
            "bare IPv4 should default to port 27960"
        );

        let custom_v4 = parse_server_addr("127.0.0.1:27965").expect("IPv4:port must parse");
        assert_eq!(
            custom_v4,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 27965)),
            "explicit IPv4 port should be preserved"
        );

        let trimmed = parse_server_addr("  127.0.0.1:27961  ").expect("trimmed IPv4:port");
        assert_eq!(trimmed.port(), 27961, "surrounding whitespace is trimmed");

        let bare_v6 = parse_server_addr("::1").expect("bare IPv6 must parse");
        assert_eq!(
            bare_v6,
            SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                DEFAULT_SERVER_PORT,
                0,
                0
            )),
            "bare IPv6 should default to port 27960"
        );

        let bracketed_v6 = parse_server_addr("[::1]").expect("bracketed IPv6 without port");
        assert_eq!(
            bracketed_v6.port(),
            DEFAULT_SERVER_PORT,
            "bracketed IPv6 without port defaults to 27960"
        );

        let bracketed_v6_port =
            parse_server_addr("[::1]:27970").expect("bracketed IPv6 with explicit port");
        assert_eq!(
            bracketed_v6_port,
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 27970, 0, 0)),
            "bracketed IPv6 explicit port preserved"
        );

        let localhost = parse_server_addr("localhost").expect("localhost resolution");
        assert_eq!(
            localhost.port(),
            DEFAULT_SERVER_PORT,
            "hostname without port defaults to 27960"
        );

        for bad in [
            "",
            "   ",
            "127.0.0.1:0",
            "127.0.0.1:99999",
            "127.0.0.1:abc",
            "127.0.0.1:",
            ":27960",
            "999.999.999.999",
            "127.0.0.1.5",
            "[::1",
            "[::1]extra",
            "[::1]:0",
            "127.0.0.1:27960:extra",
            "127.0.0.1 27960",
        ] {
            let err = parse_server_addr(bad);
            assert!(
                matches!(err, Err(NetClientError::InvalidAddress(_))),
                "address {bad:?} must fail with InvalidAddress, got {err:?}"
            );
        }
    }

    #[test]
    fn userinfo_formats_valid_q3_connect_string_and_sanitizes_fields() {
        let info = ClientUserInfo {
            name: "Sarge\\;\"1".to_owned(),
            model: "visor/red".to_owned(),
            rate: 25_000,
            snaps: 20,
            handicap: 95,
        };
        let connect_str = info.format_connect_string(PROTOCOL_LEGACY_VERSION, 12345, 777_888);
        assert!(
            info_validate(connect_str.as_bytes()),
            "formatted connect string must pass Q3 info_validate: {connect_str}"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"name").expect("name key"),
            b"Sarge1",
            "blacklisted characters must be stripped from name"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"model").expect("model key"),
            b"visor/red",
            "model key preserved"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"rate").expect("rate key"),
            b"25000",
            "rate key preserved"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"snaps").expect("snaps key"),
            b"20",
            "snaps key preserved"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"handicap").expect("handicap key"),
            b"95",
            "handicap key preserved"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"protocol").expect("protocol key"),
            b"68",
            "protocol key formatted as 68"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"qport").expect("qport key"),
            b"12345",
            "qport key preserved"
        );
        assert_eq!(
            info_value_for_key(connect_str.as_bytes(), b"challenge").expect("challenge key"),
            b"777888",
            "challenge key preserved"
        );

        let empty_fields = ClientUserInfo {
            name: "\\;\"".to_owned(),
            model: String::new(),
            rate: 10,
            snaps: 0,
            handicap: 999,
        };
        let clamped = empty_fields.format_connect_string(PROTOCOL_IOQ3_VERSION, 1, 2);
        assert_eq!(
            info_value_for_key(clamped.as_bytes(), b"name").expect("fallback name"),
            b"UnnamedPlayer",
            "empty sanitized name falls back to UnnamedPlayer"
        );
        assert_eq!(
            info_value_for_key(clamped.as_bytes(), b"model").expect("fallback model"),
            b"sarge",
            "empty model falls back to sarge"
        );
        assert_eq!(
            info_value_for_key(clamped.as_bytes(), b"rate").expect("clamped rate"),
            b"1000",
            "rate clamps to minimum 1000"
        );
        assert_eq!(
            info_value_for_key(clamped.as_bytes(), b"snaps").expect("clamped snaps"),
            b"1",
            "snaps clamps to minimum 1"
        );
        assert_eq!(
            info_value_for_key(clamped.as_bytes(), b"handicap").expect("clamped handicap"),
            b"100",
            "handicap clamps to maximum 100"
        );
        assert_eq!(
            info_value_for_key(clamped.as_bytes(), b"protocol").expect("protocol 71"),
            b"71",
            "protocol 71 formatted cleanly"
        );
    }

    struct Protocol68ConnectedRig {
        server_sock: UdpSocket,
        client_addr: SocketAddr,
        server_chan: NetChan,
        server_challenge: i32,
        session: UdpClientSession,
    }

    fn complete_protocol_68_challenge(
        server_sock: &UdpSocket,
        session: &mut UdpClientSession,
        server_challenge: i32,
    ) -> SocketAddr {
        let (pkt1, client_addr) =
            recv_with_timeout(server_sock, 500).expect("receive getchallenge");
        assert!(pkt1.starts_with(&OOB_HEADER), "getchallenge has OOB header");
        let text1 = String::from_utf8_lossy(&pkt1[4..]);
        assert!(
            text1.starts_with("getchallenge "),
            "expected getchallenge packet, got {text1:?}"
        );

        let ch_reply = build_oob_print(&format!("challengeResponse {server_challenge}"));
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send challengeResponse");

        let events = poll_until_events(session, 1_050, 500);
        assert_eq!(
            events,
            vec![NetServerEvent::Challenged {
                challenge: server_challenge
            }],
            "poll must emit Challenged event"
        );
        assert_eq!(
            session.state(),
            NetSessionState::Connecting,
            "state must advance to Connecting"
        );
        assert_eq!(
            session.protocol_mode(),
            ProtocolMode::Legacy68,
            "bare challengeResponse negotiates Legacy68"
        );
        assert_eq!(
            session.protocol(),
            PROTOCOL_LEGACY_VERSION,
            "protocol number must be 68"
        );
        assert_eq!(
            session.challenge(),
            server_challenge,
            "challenge updated to server token"
        );
        client_addr
    }

    fn establish_protocol_68_session() -> Protocol68ConnectedRig {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind mock server");
        let server_addr = server_sock.local_addr().expect("mock server addr");

        let userinfo = ClientUserInfo {
            name: "Ranger".to_owned(),
            model: "grunt".to_owned(),
            rate: 25_000,
            snaps: 20,
            handicap: 100,
        };
        let mut session = UdpClientSession::connect_with_bind(
            &server_addr.to_string(),
            userinfo,
            BindScope::LoopbackOnly,
            1_000,
        )
        .expect("connect session");
        assert_eq!(
            session.state(),
            NetSessionState::Challenging,
            "initial state must be Challenging"
        );
        assert_eq!(session.remote_addr(), server_addr, "remote_addr recorded");
        assert_eq!(
            session.local_addr().ip(),
            Ipv4Addr::LOCALHOST,
            "LoopbackOnly binds 127.0.0.1"
        );

        let server_challenge = 421_337_i32;
        let client_addr =
            complete_protocol_68_challenge(&server_sock, &mut session, server_challenge);

        let (pkt2, from2) = recv_with_timeout(&server_sock, 500).expect("receive connect packet");
        assert_eq!(from2, client_addr, "connect originates from client socket");
        let decoded_userinfo = decompress_connect_userinfo(&pkt2);
        assert_eq!(
            info_value_for_key(decoded_userinfo.as_bytes(), b"name").expect("name"),
            b"Ranger",
            "connect userinfo preserves name"
        );
        assert_eq!(
            info_value_for_key(decoded_userinfo.as_bytes(), b"protocol").expect("protocol"),
            b"68",
            "connect userinfo advertises protocol 68"
        );
        assert_eq!(
            info_value_for_key(decoded_userinfo.as_bytes(), b"challenge").expect("challenge"),
            server_challenge.to_string().as_bytes(),
            "connect userinfo echoes server challenge"
        );
        let qport_str = String::from_utf8(
            info_value_for_key(decoded_userinfo.as_bytes(), b"qport").expect("qport"),
        )
        .expect("utf8 qport");
        let parsed_qport: u16 = qport_str.parse().expect("numeric qport");
        assert_eq!(parsed_qport, session.qport(), "qport matches session");

        let mut server_chan = NetChan::new();
        server_chan.setup(
            NetSrc::Server,
            socket_addr_to_net_adr(client_addr),
            i32::from(parsed_qport),
            server_challenge,
            true,
        );
        let conn_reply = build_oob_print("connectResponse");
        server_sock
            .send_to(&conn_reply, client_addr)
            .expect("send connectResponse");

        assert_eq!(
            poll_until_events(&mut session, 1_100, 500),
            vec![NetServerEvent::Connected],
            "poll must emit Connected event"
        );
        assert_eq!(
            session.state(),
            NetSessionState::Connected,
            "state must advance to Connected"
        );

        Protocol68ConnectedRig {
            server_sock,
            client_addr,
            server_chan,
            server_challenge,
            session,
        }
    }

    fn send_server_legacy_packet(
        server_sock: &UdpSocket,
        client_addr: SocketAddr,
        server_chan: &mut NetChan,
        server_challenge: i32,
        plain_payload: &[u8],
        now_ms: i32,
    ) -> usize {
        let mut wire = plain_payload.to_vec();
        cl_netchan_decode(
            &mut wire,
            server_challenge,
            server_chan.outgoing_sequence,
            "",
        );
        let mut fragment_count = 0_usize;
        let mut sink = |_sock: NetSrc, data: &[u8], _adr: NetAdr| {
            fragment_count += 1;
            server_sock
                .send_to(data, client_addr)
                .expect("send server fragment");
        };
        server_chan
            .transmit(wire.len(), &wire, now_ms, &mut sink)
            .expect("transmit server packet");
        while server_chan.unsent_fragments {
            server_chan.transmit_next_fragment(now_ms, &mut sink);
        }
        fragment_count
    }

    fn recv_and_decode_legacy_client_body(
        server_sock: &UdpSocket,
        server_chan: &mut NetChan,
        server_challenge: i32,
        server_id: i32,
        msg_ack: i32,
        server_cmd_text: &str,
    ) -> Vec<u8> {
        let (cl_pkt, _) = recv_with_timeout(server_sock, 500).expect("receive client packet");
        let mut srv_msg = Msg::from_packet(&cl_pkt, MAX_MSGLEN);
        assert!(
            server_chan.process(&mut srv_msg),
            "server NetChan must accept client packet"
        );
        let rc = usize::try_from(srv_msg.readcount()).expect("readcount");
        let cs = usize::try_from(srv_msg.cursize()).expect("cursize");
        let mut body = srv_msg.data()[rc..cs].to_vec();
        cl_netchan_encode(
            &mut body,
            server_challenge,
            server_id,
            msg_ack,
            server_cmd_text,
        );
        body
    }

    fn verify_legacy_usercmds_and_disconnect(
        rig: &mut Protocol68ConnectedRig,
        server_id: i32,
        expected_checksum_feed: i32,
        server_cmd_text: &str,
    ) {
        let msg_ack = rig.session.incoming_sequence();
        let reliable_ack = rig.session.server_command_sequence();
        let cmd1 = UserCmd {
            server_time: 1_160,
            angles: [100, 16_384, 0],
            buttons: 1,
            weapon: 5,
            forward_move: 127,
            right_move: -64,
            up_move: 0,
        };
        let cmd2 = UserCmd {
            server_time: 1_180,
            angles: [120, 16_500, 0],
            buttons: 3,
            weapon: 5,
            forward_move: 127,
            right_move: 0,
            up_move: 127,
        };
        rig.session
            .send_usercmds(
                server_id,
                msg_ack,
                reliable_ack,
                &[cmd1, cmd2],
                &[(1, "say glhf")],
            )
            .expect("send usercmds");
        assert_eq!(rig.session.outgoing_sequence(), 2, "outgoing sequence is 2");

        let decoded_body = recv_and_decode_legacy_client_body(
            &rig.server_sock,
            &mut rig.server_chan,
            rig.server_challenge,
            server_id,
            msg_ack,
            server_cmd_text,
        );
        let mut reader = Msg::from_bytes(&decoded_body);
        reader.begin_reading();
        assert_eq!(reader.read_long(), server_id, "decoded server_id");
        assert_eq!(reader.read_long(), msg_ack, "decoded msg_ack");
        assert_eq!(reader.read_long(), reliable_ack, "decoded reliable_ack");
        assert_eq!(reader.read_byte(), CLC_CLIENTCOMMAND, "CLC_CLIENTCOMMAND");
        assert_eq!(reader.read_long(), 1, "reliable command sequence");
        assert_eq!(reader.read_string(), "say glhf", "reliable command text");
        assert_eq!(reader.read_byte(), CLC_MOVE, "CLC_MOVE opcode");
        assert_eq!(reader.read_byte(), 2, "2 usercmds");
        let expected_key =
            expected_checksum_feed ^ msg_ack ^ hash_key(server_cmd_text.as_bytes(), 32);
        let mut dec1 = UserCmd::default();
        let mut dec2 = UserCmd::default();
        reader.read_delta_usercmd_key(expected_key, &UserCmd::default(), &mut dec1);
        reader.read_delta_usercmd_key(expected_key, &dec1, &mut dec2);
        assert_eq!(dec1, cmd1, "first UserCmd decoded bit-for-bit");
        assert_eq!(dec2, cmd2, "second UserCmd decoded bit-for-bit");
        assert_eq!(reader.read_byte(), CLC_EOF, "CLC_EOF terminator");

        rig.session.disconnect();
        assert_eq!(
            rig.session.state(),
            NetSessionState::Disconnected,
            "disconnect resets state to Disconnected"
        );
        assert_eq!(
            rig.session.outgoing_sequence(),
            0,
            "outgoing_sequence is 0 after disconnect"
        );

        let disc_body = recv_and_decode_legacy_client_body(
            &rig.server_sock,
            &mut rig.server_chan,
            rig.server_challenge,
            server_id,
            msg_ack,
            server_cmd_text,
        );
        let mut dreader = Msg::from_bytes(&disc_body);
        dreader.begin_reading();
        let _ = (
            dreader.read_long(),
            dreader.read_long(),
            dreader.read_long(),
        );
        assert_eq!(dreader.read_byte(), CLC_CLIENTCOMMAND, "disconnect opcode");
        assert_eq!(dreader.read_long(), 2, "disconnect reliable seq increments");
        assert_eq!(dreader.read_string(), "disconnect", "disconnect command");
        assert_eq!(dreader.read_byte(), CLC_EOF, "disconnect CLC_EOF");
    }

    #[test]
    fn full_localhost_udp_roundtrip_protocol_68_fragmented_gamestate_usercmds_and_disconnect() {
        let mut rig = establish_protocol_68_session();

        let server_cmd_seq = 1_i32;
        let server_cmd_text = "print \"Welcome to Q3A\"\n";
        let expected_client_num = 3_i32;
        let expected_checksum_feed = 0x1a2b_3c4d_i32;
        let expected_gamestate = build_large_gamestate_payload(
            0,
            server_cmd_seq,
            server_cmd_text,
            expected_client_num,
            expected_checksum_feed,
        );
        let fragment_count = send_server_legacy_packet(
            &rig.server_sock,
            rig.client_addr,
            &mut rig.server_chan,
            rig.server_challenge,
            &expected_gamestate,
            1_110,
        );
        assert!(
            fragment_count >= 2,
            "gamestate must span at least 2 UDP fragments, sent {fragment_count}"
        );

        let events = poll_until_events(&mut rig.session, 1_120, 500);
        assert_eq!(
            events,
            vec![NetServerEvent::GamestateReceived {
                server_message_sequence: 1,
                raw_payload: expected_gamestate,
            }],
            "client must reassemble all fragments and emit exact decoded gamestate payload"
        );
        assert_eq!(
            rig.session.state(),
            NetSessionState::Active,
            "receiving gamestate transitions session to Active"
        );
        assert_eq!(
            rig.session.client_num(),
            Some(expected_client_num),
            "client_num extracted from gamestate"
        );
        assert_eq!(
            rig.session.checksum_feed(),
            expected_checksum_feed,
            "checksum_feed extracted from gamestate"
        );
        assert_eq!(
            rig.session.server_command_sequence(),
            server_cmd_seq,
            "server_command_sequence recorded from SVC_SERVERCOMMAND"
        );
        assert_eq!(rig.session.incoming_sequence(), 1, "incoming sequence is 1");

        let print_pkt = build_oob_print("print\nFrag limit is 20\n");
        rig.server_sock
            .send_to(&print_pkt, rig.client_addr)
            .expect("send OOB print");
        assert_eq!(
            poll_until_events(&mut rig.session, 1_130, 500),
            vec![NetServerEvent::Print("Frag limit is 20\n".to_owned())],
            "OOB print delivered"
        );

        let expected_snap = build_snapshot_payload(0, 1_150);
        let _ = send_server_legacy_packet(
            &rig.server_sock,
            rig.client_addr,
            &mut rig.server_chan,
            rig.server_challenge,
            &expected_snap,
            1_150,
        );
        assert_eq!(
            poll_until_events(&mut rig.session, 1_160, 500),
            vec![NetServerEvent::SnapshotPacket {
                server_message_sequence: 2,
                raw_payload: expected_snap,
            }],
            "snapshot packet decoded and delivered"
        );

        verify_legacy_usercmds_and_disconnect(
            &mut rig,
            99,
            expected_checksum_feed,
            server_cmd_text,
        );
    }

    #[test]
    fn protocol_71_fragmented_gamestate_checksum_and_usercmd_cap() {
        let (server_sock, client_addr, mut server_chan, mut session) =
            establish_protocol_71_session();

        let bogus_packet = [2_u8, 0, 0, 0, 0xde, 0xad, 0xbe, 0xef, 0, 0, 0, 0];
        server_sock
            .send_to(&bogus_packet, client_addr)
            .expect("send bogus checksum packet");
        thread::sleep(Duration::from_millis(10));
        assert!(
            session.poll(5_070).is_empty(),
            "bad checksum packet must be dropped by protocol-71 NetChan"
        );

        let expected_gamestate = build_large_gamestate_payload(0, 1, "print \"p71\"\n", 2, 0x2468);
        let mut fragments = 0_usize;
        let mut sink = |_sock: NetSrc, data: &[u8], _adr: NetAdr| {
            fragments += 1;
            server_sock
                .send_to(data, client_addr)
                .expect("send p71 gamestate fragment");
        };
        server_chan
            .transmit(
                expected_gamestate.len(),
                &expected_gamestate,
                5_080,
                &mut sink,
            )
            .expect("transmit p71 gamestate");
        while server_chan.unsent_fragments {
            server_chan.transmit_next_fragment(5_080, &mut sink);
        }
        assert!(
            fragments >= 2,
            "p71 gamestate should span >= 2 fragments, got {fragments}"
        );

        assert_eq!(
            poll_until_events(&mut session, 5_090, 500),
            vec![NetServerEvent::GamestateReceived {
                server_message_sequence: 1,
                raw_payload: expected_gamestate,
            }],
            "p71 fragmented gamestate reassembled accurately"
        );
        assert_eq!(session.client_num(), Some(2), "p71 client_num extracted");
        assert_eq!(
            session.checksum_feed(),
            0x2468,
            "p71 checksum_feed extracted"
        );

        let batch: Vec<UserCmd> = (0..40_i32)
            .map(|i| UserCmd {
                server_time: 6_000 + i * 10,
                forward_move: 100,
                ..UserCmd::default()
            })
            .collect();
        session
            .send_usercmds(5, 1, 1, &batch, &[])
            .expect("send clamped usercmd batch");

        let (pkt, _) = recv_with_timeout(&server_sock, 500).expect("receive clamped batch");
        let mut srv_msg = Msg::from_packet(&pkt, MAX_MSGLEN);
        assert!(
            server_chan.process(&mut srv_msg),
            "server accepts clamped usercmd batch"
        );
        let rc = usize::try_from(srv_msg.readcount()).expect("rc");
        let cs = usize::try_from(srv_msg.cursize()).expect("cs");
        let mut reader = Msg::from_bytes(&srv_msg.data()[rc..cs]);
        reader.begin_reading();
        let _ = (reader.read_long(), reader.read_long(), reader.read_long());
        assert_eq!(reader.read_byte(), CLC_MOVE, "CLC_MOVE opcode");
        assert_eq!(
            reader.read_byte(),
            32,
            "oversized command slice clamps to MAX_PACKET_USERCMDS (32)"
        );
    }

    fn establish_protocol_71_session() -> (UdpSocket, SocketAddr, NetChan, UdpClientSession) {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind mock ioq3 server");
        let server_addr = server_sock.local_addr().expect("mock server addr");

        let mut session =
            UdpClientSession::connect(&server_addr.to_string(), ClientUserInfo::default(), 5_000)
                .expect("connect ioq3 session");

        let (pkt1, client_addr) =
            recv_with_timeout(&server_sock, 500).expect("receive getchallenge");
        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(&pkt1[4..]));
        let client_challenge: i32 = String::from_utf8_lossy(cmd.argv(1))
            .parse()
            .expect("numeric client challenge");

        let server_challenge = 987_654_i32;
        let ch_reply = build_oob_print(&format!(
            "challengeResponse {server_challenge} {client_challenge} {PROTOCOL_IOQ3_VERSION}"
        ));
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send ioq3 challengeResponse");

        assert_eq!(
            poll_until_events(&mut session, 5_020, 500),
            vec![NetServerEvent::Challenged {
                challenge: server_challenge
            }],
            "ioq3 challenge accepted"
        );
        assert_eq!(
            session.protocol_mode(),
            ProtocolMode::Ioq3,
            "version 71 selects ProtocolMode::Ioq3"
        );
        assert_eq!(session.protocol(), 71, "protocol is 71");

        let (pkt2, _) = recv_with_timeout(&server_sock, 500).expect("receive ioq3 connect");
        let decoded_info = decompress_connect_userinfo(&pkt2);
        assert_eq!(
            info_value_for_key(decoded_info.as_bytes(), b"protocol").expect("protocol"),
            b"71",
            "ioq3 connect advertises protocol 71"
        );

        let bad_conn = build_oob_print("connectResponse 111111");
        server_sock
            .send_to(&bad_conn, client_addr)
            .expect("send bad connectResponse");
        thread::sleep(Duration::from_millis(10));
        assert!(
            session.poll(5_040).is_empty(),
            "wrong challenge in connectResponse must be ignored"
        );
        assert_eq!(
            session.state(),
            NetSessionState::Connecting,
            "state stays Connecting after spoofed connectResponse"
        );

        let good_conn = build_oob_print(&format!("connectResponse {server_challenge}"));
        server_sock
            .send_to(&good_conn, client_addr)
            .expect("send valid connectResponse");
        assert_eq!(
            poll_until_events(&mut session, 5_060, 500),
            vec![NetServerEvent::Connected],
            "valid ioq3 connectResponse transitions to Connected"
        );

        let mut server_chan = NetChan::new();
        server_chan.setup(
            NetSrc::Server,
            socket_addr_to_net_adr(client_addr),
            i32::from(session.qport()),
            server_challenge,
            false,
        );
        (server_sock, client_addr, server_chan, session)
    }

    #[test]
    fn full_localhost_udp_roundtrip_protocol_71_with_checksums_and_server_disconnect() {
        let (server_sock, client_addr, mut server_chan, mut session) =
            establish_protocol_71_session();

        session.set_checksum_feed(0x55aa_1234);
        let cmd_in = UserCmd {
            server_time: 5_100,
            angles: [0, 8192, 0],
            buttons: 16,
            weapon: 2,
            forward_move: 64,
            right_move: 64,
            up_move: 0,
        };
        session
            .send_usercmds_with_mode(7, 0, 0, &[cmd_in], &[], MoveDeltaMode::NoDelta)
            .expect("send ioq3 usercmd");

        let (cl_pkt, _) = recv_with_timeout(&server_sock, 500).expect("receive ioq3 usercmd");
        let mut srv_msg = Msg::from_packet(&cl_pkt, MAX_MSGLEN);
        assert!(
            server_chan.process(&mut srv_msg),
            "server NetChan with checksums must accept ioq3 packet"
        );
        let rc = usize::try_from(srv_msg.readcount()).expect("rc");
        let cs = usize::try_from(srv_msg.cursize()).expect("cs");
        let mut reader = Msg::from_bytes(&srv_msg.data()[rc..cs]);
        reader.begin_reading();
        assert_eq!(reader.read_long(), 7, "server_id");
        assert_eq!(reader.read_long(), 0, "msg_ack");
        assert_eq!(reader.read_long(), 0, "reliable_ack");
        assert_eq!(
            reader.read_byte(),
            CLC_MOVENODELTA,
            "MoveDeltaMode::NoDelta emits CLC_MOVENODELTA"
        );
        assert_eq!(reader.read_byte(), 1, "one UserCmd");
        let mut decoded = UserCmd::default();
        reader.read_delta_usercmd_key(0x55aa_1234, &UserCmd::default(), &mut decoded);
        assert_eq!(decoded, cmd_in, "ioq3 UserCmd decoded identically");
        assert_eq!(reader.read_byte(), CLC_EOF, "CLC_EOF terminator");

        let disc = build_oob_print("disconnect Server shutting down");
        server_sock
            .send_to(&disc, client_addr)
            .expect("send OOB disconnect");
        assert_eq!(
            poll_until_events(&mut session, 5_120, 500),
            vec![NetServerEvent::Disconnected(
                "Server shutting down".to_owned()
            )],
            "server OOB disconnect emits Disconnected event"
        );
        assert_eq!(
            session.state(),
            NetSessionState::Disconnected,
            "state resets to Disconnected after server OOB disconnect"
        );
        assert_eq!(
            session.reliable_acknowledge(),
            0,
            "reliable_acknowledge reset on disconnect"
        );
    }

    #[test]
    fn retransmit_pacing_3000ms_and_clean_handshake_timeout() {
        let silent_server = UdpSocket::bind("127.0.0.1:0").expect("bind silent server");
        let server_addr = silent_server.local_addr().expect("silent server addr");

        let mut session =
            UdpClientSession::connect(&server_addr.to_string(), ClientUserInfo::default(), 0)
                .expect("connect to silent server");
        session.set_connect_timeout_ms(9_000);
        session.set_userinfo(ClientUserInfo {
            name: "Pacer".to_owned(),
            ..ClientUserInfo::default()
        });

        // Initial `getchallenge` sent immediately at t = 0.
        assert!(
            recv_with_timeout(&silent_server, 500).is_some(),
            "initial getchallenge must be sent on connect"
        );
        assert_eq!(session.connect_packet_count(), 1, "initial packet count 1");

        // Before 3000ms: no retransmit.
        assert!(session.poll(1_000).is_empty(), "no event at 1000ms");
        assert!(session.poll(2_999).is_empty(), "no event at 2999ms");
        assert!(
            recv_with_timeout(&silent_server, 30).is_none(),
            "no retransmit before 3000ms elapsed"
        );
        assert_eq!(session.connect_packet_count(), 1, "still 1 packet sent");

        // At 3000ms: 2nd `getchallenge` sent.
        assert!(session.poll(3_000).is_empty(), "no timeout yet at 3000ms");
        assert!(
            recv_with_timeout(&silent_server, 500).is_some(),
            "2nd getchallenge must fire at 3000ms"
        );
        assert_eq!(session.connect_packet_count(), 2, "packet count is 2");

        // At 5999ms: no retransmit. At 6000ms: 3rd `getchallenge` sent.
        assert!(session.poll(5_999).is_empty(), "no event at 5999ms");
        assert!(
            recv_with_timeout(&silent_server, 30).is_none(),
            "no retransmit at 5999ms"
        );
        assert!(session.poll(6_000).is_empty(), "no timeout yet at 6000ms");
        assert!(
            recv_with_timeout(&silent_server, 500).is_some(),
            "3rd getchallenge must fire at 6000ms"
        );
        assert_eq!(session.connect_packet_count(), 3, "packet count is 3");

        // At 9000ms: clean handshake timeout -> Disconnected, no 4th packet.
        let events = session.poll(9_000);
        assert_eq!(
            events,
            vec![NetServerEvent::Disconnected(
                "Server connection timed out".to_owned()
            )],
            "handshake timeout must emit Disconnected"
        );
        assert_eq!(
            session.state(),
            NetSessionState::Disconnected,
            "state becomes Disconnected on timeout"
        );
        assert!(
            recv_with_timeout(&silent_server, 30).is_none(),
            "no packet sent after timeout"
        );
        assert!(
            session.poll(12_000).is_empty(),
            "subsequent polls while Disconnected return empty"
        );
    }

    #[test]
    fn connecting_phase_retransmit_and_connected_inactivity_timeout() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind server");
        let server_addr = server_sock.local_addr().expect("server addr");

        let mut session =
            UdpClientSession::connect(&server_addr.to_string(), ClientUserInfo::default(), 100)
                .expect("connect");
        session.set_connect_timeout_ms(10_000);
        session.set_inactivity_timeout_ms(5_000);

        let (_, client_addr) = recv_with_timeout(&server_sock, 500).expect("getchallenge");
        let ch_reply = build_oob_print("challengeResponse 555");
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send challengeResponse");

        let events = poll_until_events(&mut session, 200, 500);
        assert_eq!(
            events,
            vec![NetServerEvent::Challenged { challenge: 555 }],
            "challenged at 200ms"
        );
        // Drain initial connect packet sent immediately at 200ms.
        let (first_conn, _) = recv_with_timeout(&server_sock, 500).expect("initial connect");
        assert_eq!(
            &first_conn[4..CONNECT_HUFF_OFFSET],
            b"connect ",
            "initial connect packet received"
        );

        // Before 3200ms: no resend. At 3200ms: resend connect packet.
        assert!(session.poll(3_199).is_empty(), "no resend at 3199ms");
        assert!(
            recv_with_timeout(&server_sock, 25).is_none(),
            "no connect resend before 3000ms"
        );
        assert!(session.poll(3_200).is_empty(), "resend connect at 3200ms");
        let (second_conn, _) = recv_with_timeout(&server_sock, 500).expect("resent connect");
        assert_eq!(
            &second_conn[4..CONNECT_HUFF_OFFSET],
            b"connect ",
            "resent connect packet received after 3000ms"
        );

        // Now complete connection and verify inactivity timeout triggers cleanly.
        let conn_ok = build_oob_print("connectResponse");
        server_sock
            .send_to(&conn_ok, client_addr)
            .expect("send connectResponse");
        let events = poll_until_events(&mut session, 3_250, 500);
        assert_eq!(
            events,
            vec![NetServerEvent::Connected],
            "connected at 3250ms"
        );
        assert!(
            session.poll(8_249).is_empty(),
            "no inactivity timeout before 5000ms elapsed"
        );
        let timeout_events = session.poll(8_250);
        assert_eq!(
            timeout_events,
            vec![NetServerEvent::Disconnected(
                "Server connection timed out".to_owned()
            )],
            "inactivity timeout emits Disconnected"
        );
        assert_eq!(
            session.state(),
            NetSessionState::Disconnected,
            "state resets to Disconnected after inactivity timeout"
        );
    }

    #[test]
    fn query_server_status_roundtrip_and_timeout() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind status mock");
        let server_addr = server_sock.local_addr().expect("status mock addr");

        let expected_body = "\\sv_hostname\\Q3 Rust Arena\\mapname\\q3dm17\n12 20 \"Visor\"\n";
        let server_thread = thread::spawn(move || {
            let (req, from) = recv_with_timeout(&server_sock, 1_000).expect("receive getstatus");
            assert_eq!(
                req,
                build_oob_print("getstatus"),
                "query must send OOB getstatus"
            );
            let resp = build_oob_print(&format!("statusResponse\n{expected_body}"));
            server_sock
                .send_to(&resp, from)
                .expect("send statusResponse");
        });

        let status = query_server_status(server_addr, 1_000).expect("getstatus succeeds");
        server_thread.join().expect("server thread finished");
        assert_eq!(status, expected_body, "statusResponse body matches");

        // Verify timeout against a silent UDP socket.
        let silent = UdpSocket::bind("127.0.0.1:0").expect("bind silent socket");
        let silent_addr = silent.local_addr().expect("silent addr");
        let err = UdpClientSession::query_server_status(silent_addr, 40);
        assert!(
            matches!(err, Err(NetClientError::Timeout(_))),
            "silent server must produce NetClientError::Timeout, got {err:?}"
        );
    }

    #[test]
    fn error_display_source_and_disconnected_send_rejected() {
        let silent = UdpSocket::bind("127.0.0.1:0").expect("bind socket");
        let addr = silent.local_addr().expect("local addr");
        let mut session =
            UdpClientSession::connect(&addr.to_string(), ClientUserInfo::default(), 0)
                .expect("connect");

        // Cannot send usercmds before Connected.
        let err = session
            .send_usercmds(1, 0, 0, &[], &[])
            .expect_err("send_usercmds while Challenging must fail");
        assert!(
            matches!(err, NetClientError::ProtocolError(_)),
            "expected ProtocolError while Challenging, got {err:?}"
        );
        assert!(
            !err.to_string().is_empty(),
            "ProtocolError Display is non-empty"
        );
        assert!(err.source().is_none(), "ProtocolError has no source");

        // send_disconnect while Challenging is a clean no-op; disconnect resets state.
        session.send_disconnect();
        session.disconnect();
        assert_eq!(
            session.state(),
            NetSessionState::Disconnected,
            "disconnected cleanly"
        );

        let inv = NetClientError::InvalidAddress("bad".to_owned());
        assert!(
            inv.to_string().contains("bad"),
            "InvalidAddress Display includes detail"
        );
        assert!(inv.source().is_none(), "InvalidAddress has no source");

        let bind_err =
            NetClientError::BindFailed(io::Error::new(io::ErrorKind::AddrInUse, "port busy"));
        assert!(
            bind_err.to_string().contains("port busy"),
            "BindFailed Display includes cause"
        );
        assert!(bind_err.source().is_some(), "BindFailed exposes source");

        let io_err = NetClientError::from(io::Error::new(io::ErrorKind::BrokenPipe, "pipe"));
        assert!(
            io_err.to_string().contains("pipe"),
            "IoError Display includes cause"
        );
        assert!(io_err.source().is_some(), "IoError exposes source");

        let timeout_err = NetClientError::Timeout("30s".to_owned());
        assert!(
            timeout_err.to_string().contains("30s"),
            "Timeout Display includes detail"
        );
        assert!(timeout_err.source().is_none(), "Timeout has no source");
    }

    #[test]
    fn live_udp_client_crossplay_against_dedicated_server_protocol_68_and_71() {
        use std::path::Path;
        use std::thread;

        use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
        use ioq3_server::dedicated::DedicatedServerRunner;
        use ioq3_server::sv_client::ProtocolCompat;
        use ioq3_server::sv_loopback::{LocalServer, LocalServerConfig};

        let basedir = Path::new(DEFAULT_BASEDIR);
        let Ok(paks) = PakSet::open(basedir) else {
            return;
        };

        for (compat, expected_proto, expected_mode) in [
            (
                ProtocolCompat::Legacy,
                PROTOCOL_LEGACY_VERSION,
                ProtocolMode::Legacy68,
            ),
            (
                ProtocolCompat::Modern,
                PROTOCOL_IOQ3_VERSION,
                ProtocolMode::Ioq3,
            ),
        ] {
            let config = LocalServerConfig {
                protocol: expected_proto,
                protocol_compat: compat,
                max_clients: 8,
                ..LocalServerConfig::default()
            };
            let local = LocalServer::spawn_from_pak_set("q3dm1", &paks, config)
                .expect("spawn q3dm1 dedicated server");
            let mut server = DedicatedServerRunner::bind_with_local_server(
                SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
                local,
            )
            .expect("bind dedicated UDP socket");
            let server_addr = server.local_addr().expect("server bound addr");

            let mut client = UdpClientSession::connect_addr(
                server_addr,
                ClientUserInfo {
                    name: "CrossPlayTester".to_owned(),
                    model: "sarge".to_owned(),
                    ..ClientUserInfo::default()
                },
                BindScope::LoopbackOnly,
                1000,
            )
            .expect("connect UDP client to dedicated server");

            let mut got_gamestate = false;
            let mut got_snapshot = false;
            let mut now_ms = 1000_i32;

            for tick in 0..80 {
                now_ms += 50;
                let _ = server.poll_and_step(now_ms, 50);
                thread::sleep(Duration::from_millis(2));
                for event in client.poll(now_ms) {
                    match event {
                        NetServerEvent::GamestateReceived { .. } => {
                            got_gamestate = true;
                        }
                        NetServerEvent::SnapshotPacket { .. } => {
                            got_snapshot = true;
                        }
                        NetServerEvent::Disconnected(reason) => {
                            panic!("unexpected disconnect on protocol {expected_proto}: {reason}");
                        }
                        _ => {}
                    }
                }
                if client.state() == NetSessionState::Active {
                    let cmd = UserCmd {
                        server_time: now_ms,
                        forward_move: 127,
                        ..UserCmd::default()
                    };
                    let server_id = client.server_id();
                    let msg_ack = client.incoming_sequence();
                    let rel_ack = client.server_command_sequence();
                    client
                        .send_usercmds(server_id, msg_ack, rel_ack, &[cmd], &[])
                        .expect("send usercmd over cross-play UDP");
                }
                if got_gamestate && got_snapshot && tick >= 8 {
                    break;
                }
            }

            assert_eq!(
                client.protocol_mode(),
                expected_mode,
                "client should auto-negotiate protocol {expected_proto}"
            );
            assert_eq!(client.server_map_name(), Some("q3dm1"));
            assert!(got_gamestate, "gamestate missing on {expected_proto}");
            assert!(got_snapshot, "snapshot missing on {expected_proto}");

            client.disconnect();
            let _ = server.poll_and_step(now_ms + 50, 50);
        }
    }

    #[test]
    fn server_print_rejection_server_is_full_disconnects_cleanly() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind mock server");
        let server_addr = server_sock.local_addr().expect("mock server addr");

        let mut session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1_000,
        )
        .expect("connect");

        let (_, client_addr) = recv_with_timeout(&server_sock, 500).expect("getchallenge");
        let ch_reply = build_oob_print("challengeResponse 12345");
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send challengeResponse");
        let _ = poll_until_events(&mut session, 1_050, 500);
        assert_eq!(session.state(), NetSessionState::Connecting);
        let _ = recv_with_timeout(&server_sock, 500).expect("connect packet");

        let reject = build_oob_print("print\nServer is full.\n");
        server_sock
            .send_to(&reject, client_addr)
            .expect("send Server is full");
        let events = poll_until_events(&mut session, 1_100, 500);

        assert_eq!(
            session.state(),
            NetSessionState::Disconnected,
            "Server is full must disconnect cleanly"
        );
        assert_eq!(
            session.last_disconnect_phase(),
            Some(NetSessionState::Connecting),
            "disconnect phase recorded as Connecting"
        );
        assert!(
            events.contains(&NetServerEvent::Print("Server is full.\n".to_owned())),
            "exact server print emitted: {events:?}"
        );
        assert!(
            events.contains(&NetServerEvent::Disconnected("Server is full.".to_owned())),
            "Disconnected carries server rejection reason: {events:?}"
        );
    }

    #[test]
    fn protocol_mismatch_print_auto_switches_68_to_71_and_succeeds() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind mock p71 server");
        let server_addr = server_sock.local_addr().expect("mock server addr");

        let mut session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            2_000,
        )
        .expect("connect");

        let (_, client_addr) = recv_with_timeout(&server_sock, 500).expect("getchallenge");
        // Reply without version 71 so client initially sends protocol 68.
        let ch_reply = build_oob_print("challengeResponse 77777");
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send bare challengeResponse");
        let _ = poll_until_events(&mut session, 2_050, 500);
        assert_eq!(session.protocol(), PROTOCOL_LEGACY_VERSION);

        let (pkt_68, _) = recv_with_timeout(&server_sock, 500).expect("receive p68 connect");
        let info_68 = decompress_connect_userinfo(&pkt_68);
        assert_eq!(
            info_value_for_key(info_68.as_bytes(), b"protocol").expect("protocol"),
            b"68",
            "first connect attempt uses protocol 68"
        );

        // Server rejects protocol 68 and announces protocol 71.
        let proto_err = build_oob_print("print\nServer uses protocol version 71 (yours is 68).\n");
        server_sock
            .send_to(&proto_err, client_addr)
            .expect("send protocol mismatch");
        let events = poll_until_events(&mut session, 2_100, 500);

        assert_eq!(
            session.state(),
            NetSessionState::Connecting,
            "session stays Connecting while auto-retrying with protocol 71"
        );
        assert_eq!(
            session.protocol_mode(),
            ProtocolMode::Ioq3,
            "protocol mode auto-switched to Ioq3 (71)"
        );
        assert!(
            events.iter().any(
                |e| matches!(e, NetServerEvent::Print(m) if m.contains("protocol version 71"))
            ),
            "server mismatch print surfaced: {events:?}"
        );

        // Client immediately sends a second connect packet with protocol 71.
        let (pkt_71, _) =
            recv_with_timeout(&server_sock, 500).expect("receive retried p71 connect");
        let info_71 = decompress_connect_userinfo(&pkt_71);
        assert_eq!(
            info_value_for_key(info_71.as_bytes(), b"protocol").expect("protocol"),
            b"71",
            "retried connect attempt advertises protocol 71"
        );

        let ok = build_oob_print("connectResponse 77777");
        server_sock
            .send_to(&ok, client_addr)
            .expect("send p71 connectResponse");
        let conn_events = poll_until_events(&mut session, 2_150, 500);
        assert_eq!(
            conn_events,
            vec![NetServerEvent::Connected],
            "auto-switched protocol 71 handshake succeeds"
        );
        assert_eq!(session.state(), NetSessionState::Connected);
    }

    #[test]
    fn getchallenge_falls_back_to_plain_packet_on_game_mismatch_and_alternating_retries() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind legacy server");
        let server_addr = server_sock.local_addr().expect("legacy addr");

        let mut session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            0,
        )
        .expect("connect");

        let (pkt1, client_addr) = recv_with_timeout(&server_sock, 500).expect("1st getchallenge");
        assert!(
            String::from_utf8_lossy(&pkt1[4..]).starts_with("getchallenge "),
            "first attempt includes client challenge and gamename"
        );

        // On 2nd attempt (3000ms), client sends plain `getchallenge` for strict Q3A 1.32 servers.
        let _ = session.poll(3_000);
        let (pkt2, _) = recv_with_timeout(&server_sock, 500).expect("2nd getchallenge");
        assert_eq!(
            &pkt2[4..],
            b"getchallenge",
            "2nd attempt falls back to plain getchallenge"
        );

        let reply = build_oob_print("challengeResponse 9999");
        server_sock
            .send_to(&reply, client_addr)
            .expect("send bare challengeResponse");
        let events = poll_until_events(&mut session, 3_050, 500);
        assert_eq!(events, vec![NetServerEvent::Challenged { challenge: 9999 }]);
        assert_eq!(session.state(), NetSessionState::Connecting);
    }

    #[test]
    fn resolve_server_addr_ipv6_literals_scope_ids_and_dns_aaaa_selection() {
        let doc_ip = Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 5);
        assert_eq!(
            parse_server_addr("[::1]").expect("bracketed ::1"),
            SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::LOCALHOST,
                DEFAULT_SERVER_PORT,
                0,
                0
            ))
        );
        assert_eq!(
            parse_server_addr("[::1]:27960").expect("bracketed ::1:27960"),
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 27960, 0, 0))
        );
        assert_eq!(
            parse_server_addr("[2001:db8::5]:27965").expect("bracketed 2001:db8::5:27965"),
            SocketAddr::V6(SocketAddrV6::new(doc_ip, 27965, 0, 0))
        );
        assert_eq!(
            parse_server_addr("[2001:db8::5]").expect("bracketed 2001:db8::5 default port"),
            SocketAddr::V6(SocketAddrV6::new(doc_ip, DEFAULT_SERVER_PORT, 0, 0))
        );
        assert_eq!(
            parse_server_addr("2001:db8::5").expect("bare 2001:db8::5 default port"),
            SocketAddr::V6(SocketAddrV6::new(doc_ip, DEFAULT_SERVER_PORT, 0, 0))
        );
        let link_local = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        assert_eq!(
            parse_server_addr("[fe80::1%2]").expect("bracketed link-local scope default port"),
            SocketAddr::V6(SocketAddrV6::new(link_local, DEFAULT_SERVER_PORT, 0, 2))
        );
        assert_eq!(
            parse_server_addr("[fe80::1%2]:27965").expect("bracketed link-local scope with port"),
            SocketAddr::V6(SocketAddrV6::new(link_local, 27965, 0, 2))
        );

        // Family enforcement on numeric literals.
        assert!(matches!(
            resolve_server_addr("[::1]:27960", AddressFamily::Ipv4Only),
            Err(NetClientError::InvalidAddress(_))
        ));
        assert!(matches!(
            resolve_server_addr("127.0.0.1:27960", AddressFamily::Ipv6Only),
            Err(NetClientError::InvalidAddress(_))
        ));
        assert_eq!(
            resolve_server_addr("[2001:db8::5]:27965", AddressFamily::Ipv6Only)
                .expect("ipv6 allowed under Ipv6Only"),
            SocketAddr::V6(SocketAddrV6::new(doc_ip, 27965, 0, 0))
        );

        // Simulated DNS AAAA-only and dual-stack A + AAAA resolution.
        let v4 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 10), 27960));
        let v6 = SocketAddr::V6(SocketAddrV6::new(doc_ip, 27960, 0, 0));
        assert_eq!(
            select_resolved_addr([v6], AddressFamily::Any, "v6only.example")
                .expect("AAAA fallback"),
            v6
        );
        assert_eq!(
            select_resolved_addr([v6], AddressFamily::Ipv6Only, "v6only.example")
                .expect("AAAA under Ipv6Only"),
            v6
        );
        assert!(matches!(
            select_resolved_addr([v6], AddressFamily::Ipv4Only, "v6only.example"),
            Err(NetClientError::InvalidAddress(_))
        ));
        assert_eq!(
            select_resolved_addr([v6, v4], AddressFamily::Any, "dual.example")
                .expect("dual-stack Any prefers IPv4"),
            v4
        );
        assert_eq!(
            select_resolved_addr([v4, v6], AddressFamily::Ipv6Only, "dual.example")
                .expect("dual-stack Ipv6Only selects AAAA"),
            v6
        );

        // Bind address selection for IPv4 vs IPv6 and LoopbackOnly vs AnyInterface.
        assert_eq!(
            bind_addr_for_target(v4, BindScope::LoopbackOnly),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        );
        assert_eq!(
            bind_addr_for_target(v4, BindScope::AnyInterface),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        );
        assert_eq!(
            bind_addr_for_target(v6, BindScope::LoopbackOnly),
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0))
        );
        assert_eq!(
            bind_addr_for_target(v6, BindScope::AnyInterface),
            SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
        );

        // IPv6 endpoint identity ignores flowinfo while enforcing ip, port, and scope_id.
        let v6_flow = SocketAddr::V6(SocketAddrV6::new(doc_ip, 27960, 42, 0));
        let v6_diff_scope = SocketAddr::V6(SocketAddrV6::new(doc_ip, 27960, 0, 3));
        assert!(same_socket_endpoint(v6, v6_flow));
        assert!(!same_socket_endpoint(v6, v6_diff_scope));
        assert!(!same_socket_endpoint(v4, v6));
    }

    fn complete_ipv6_protocol_71_handshake(
        server_sock: &UdpSocket,
        session: &mut UdpClientSession,
        server_challenge: i32,
    ) -> (SocketAddr, NetChan) {
        let (pkt1, client_addr) =
            recv_with_timeout(server_sock, 500).expect("receive IPv6 getchallenge");
        assert!(
            client_addr.is_ipv6(),
            "client packet must arrive from IPv6 socket, got {client_addr}"
        );
        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(&pkt1[4..]));
        let client_challenge: i32 = String::from_utf8_lossy(cmd.argv(1))
            .parse()
            .expect("numeric client challenge");

        let ch_reply = build_oob_print(&format!(
            "challengeResponse {server_challenge} {client_challenge} {PROTOCOL_IOQ3_VERSION}"
        ));
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send IPv6 challengeResponse");
        assert_eq!(
            poll_until_events(session, 1_020, 500),
            vec![NetServerEvent::Challenged {
                challenge: server_challenge
            }],
            "IPv6 client enters Connecting on challengeResponse"
        );
        assert_eq!(session.protocol_mode(), ProtocolMode::Ioq3);

        let (pkt2, from2) = recv_with_timeout(server_sock, 500).expect("receive IPv6 connect");
        assert_eq!(from2, client_addr);
        let info = decompress_connect_userinfo(&pkt2);
        assert_eq!(
            info_value_for_key(info.as_bytes(), b"protocol").expect("protocol"),
            b"71"
        );

        let conn_reply = build_oob_print(&format!("connectResponse {server_challenge}"));
        server_sock
            .send_to(&conn_reply, client_addr)
            .expect("send IPv6 connectResponse");
        assert_eq!(
            poll_until_events(session, 1_040, 500),
            vec![NetServerEvent::Connected],
            "IPv6 client reaches Connected"
        );

        let mut server_chan = NetChan::new();
        server_chan.setup(
            NetSrc::Server,
            socket_addr_to_net_adr(client_addr),
            i32::from(session.qport()),
            server_challenge,
            false,
        );
        (client_addr, server_chan)
    }

    #[test]
    fn live_ipv6_loopback_udp_handshake_gamestate_usercmds_and_status() {
        let Ok(server_sock) = UdpSocket::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::LOCALHOST,
            0,
            0,
            0,
        ))) else {
            return;
        };
        let server_addr = server_sock.local_addr().expect("IPv6 mock server addr");
        assert!(server_addr.is_ipv6());

        // 1. Live `connect_addr` with `BindScope::LoopbackOnly` binds `[::1]:0`.
        let mut session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "V6Quaker".to_owned(),
                ..ClientUserInfo::default()
            },
            BindScope::LoopbackOnly,
            1_000,
        )
        .expect("connect_addr over IPv6 loopback");
        assert_eq!(
            session.local_addr().ip(),
            Ipv6Addr::LOCALHOST,
            "LoopbackOnly IPv6 session must bind [::1]"
        );

        let (client_addr, mut server_chan) =
            complete_ipv6_protocol_71_handshake(&server_sock, &mut session, 654_321);

        // Send fragmented gamestate over IPv6 NetChan.
        let gamestate = build_large_gamestate_payload(0, 1, "print \"IPv6 Arena\"\n", 4, 0x6606);
        let mut sink = |_sock: NetSrc, data: &[u8], _adr: NetAdr| {
            server_sock
                .send_to(data, client_addr)
                .expect("send IPv6 gamestate fragment");
        };
        server_chan
            .transmit(gamestate.len(), &gamestate, 1_060, &mut sink)
            .expect("transmit IPv6 gamestate");
        while server_chan.unsent_fragments {
            server_chan.transmit_next_fragment(1_060, &mut sink);
        }
        assert_eq!(
            poll_until_events(&mut session, 1_080, 500),
            vec![NetServerEvent::GamestateReceived {
                server_message_sequence: 1,
                raw_payload: gamestate,
            }]
        );
        assert_eq!(session.state(), NetSessionState::Active);
        assert_eq!(session.client_num(), Some(4));

        // Transmit a UserCmd over IPv6 NetChan and verify server decodes it.
        let move_cmd = UserCmd {
            server_time: 1_100,
            forward_move: 127,
            buttons: 1,
            ..UserCmd::default()
        };
        session
            .send_usercmds(9, 1, 1, &[move_cmd], &[(1, "say ipv6")])
            .expect("send IPv6 usercmd");
        let (cl_pkt, _) = recv_with_timeout(&server_sock, 500).expect("receive IPv6 usercmd");
        let mut srv_msg = Msg::from_packet(&cl_pkt, MAX_MSGLEN);
        assert!(
            server_chan.process(&mut srv_msg),
            "server NetChan accepts IPv6 client packet"
        );
        session.disconnect();
        assert_eq!(session.state(), NetSessionState::Disconnected);
    }

    #[test]
    fn live_ipv6_loopback_connect_string_and_query_server_status() {
        let Ok(status_sock) = UdpSocket::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::LOCALHOST,
            0,
            0,
            0,
        ))) else {
            return;
        };
        let status_addr = status_sock.local_addr().expect("IPv6 status addr");
        let target_str = format!("[::1]:{}", status_addr.port());

        let any_session = UdpClientSession::connect(&target_str, ClientUserInfo::default(), 2_000)
            .expect("connect [::1]:port");
        assert_eq!(
            any_session.local_addr().ip(),
            Ipv6Addr::UNSPECIFIED,
            "AnyInterface IPv6 session must bind [::]"
        );
        assert_eq!(any_session.remote_addr(), status_addr);
        let (_, from_any) =
            recv_with_timeout(&status_sock, 500).expect("receive getchallenge from [::]:0");
        assert!(from_any.is_ipv6());

        let expected_body = "\\sv_hostname\\IPv6 Status\\mapname\\q3dm17\n10 5 \"Visor\"\n";
        let responder = thread::spawn(move || {
            let (req, from) = recv_with_timeout(&status_sock, 1_000).expect("receive IPv6 status");
            assert_eq!(req, build_oob_print("getstatus"));
            assert!(from.is_ipv6());
            let resp = build_oob_print(&format!("statusResponse\n{expected_body}"));
            status_sock
                .send_to(&resp, from)
                .expect("send IPv6 statusResponse");
        });
        let status_body = query_server_status(status_addr, 1_000).expect("IPv6 getstatus");
        responder.join().expect("IPv6 status responder joined");
        assert_eq!(status_body, expected_body);
    }
}
