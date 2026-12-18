//! Quake III Arena master server browser protocol, `getserversResponse` /
//! `getserversExtResponse` binary IPv4/IPv6 parser, LAN discovery, server
//! info/status response parsers, and bounded ping queue.
//!
//! This module ports the connectionless master/server-browser wire logic from
//! `code/client/cl_main.c` (`CL_GlobalServers_f`, `CL_ServersResponsePacket`,
//! `CL_LocalServers_f`, `CL_ServerInfoPacket`, `CL_ServerStatusResponse`,
//! `CL_Ping_f`, `CL_GetPing`) and `code/server/sv_main.c` (`SV_MasterHeartbeat`,
//! `SV_MasterShutdown`).
//!
//! All [`NetAdr`] ports follow the engine's network-byte-order convention
//! (`port.to_be()`), matching `NetAdr::adr_to_string_with_port` and C
//! `CL_ServersResponsePacket`'s `BigShort` conversion.
//!
//! # Examples
//!
//! ```
//! use ioq3_qcommon::master::{
//!     DEFAULT_PROTOCOL, MasterProtocol, ServerQueryFilter, build_getservers_packet,
//!     encode_getservers_response, parse_getservers_response,
//! };
//! use ioq3_qcommon::net::{NetAdr, NetAdrType};
//!
//! let query = build_getservers_packet(
//!     DEFAULT_PROTOCOL,
//!     ServerQueryFilter::All,
//!     MasterProtocol::LegacyIpv4,
//! );
//! assert_eq!(query, b"\xff\xff\xff\xffgetservers 68 empty full");
//!
//! let server = NetAdr {
//!     kind: NetAdrType::Ip,
//!     ip: [192, 0, 2, 10],
//!     port: 27960_u16.to_be(),
//!     ..NetAdr::default()
//! };
//! let wire = encode_getservers_response(&[server], MasterProtocol::LegacyIpv4);
//! let parsed = parse_getservers_response(&wire)?;
//! assert!(parsed.reached_eot);
//! assert_eq!(parsed.addresses, vec![server]);
//! # Ok::<(), ioq3_qcommon::master::MasterParseError>(())
//! ```

use std::fmt;

use crate::net::{NetAdr, NetAdrType};
use crate::q_shared::info_next_pair;

/// Default UDP port for Quake III master servers (`PORT_MASTER` in `code/qcommon/qcommon.h`).
pub const MASTER_PORT: u16 = 27950;

/// Default base UDP port for Quake III game servers (`PORT_SERVER` in `code/qcommon/qcommon.h`).
pub const SERVER_PORT: u16 = 27960;

/// Number of consecutive server ports probed during LAN discovery
/// (`NUM_SERVER_PORTS` in `code/qcommon/qcommon.h`).
pub const NUM_SERVER_PORTS: u16 = 4;

/// Default Quake III Arena protocol version (`PROTOCOL_LEGACY_VERSION` in `code/qcommon/qcommon.h`).
pub const DEFAULT_PROTOCOL: i32 = 68;

/// Maximum concurrent in-flight ping requests tracked by [`ServerPingQueue`]
/// (`MAX_PINGREQUESTS` in `code/qcommon/q_shared.h`).
pub const MAX_PINGREQUESTS: usize = 32;

/// Maximum server addresses decoded from a single master response packet
/// (`MAX_SERVERSPERPACKET` in `code/client/cl_main.c`).
pub const MAX_SERVERSPERPACKET: usize = 256;

/// Four-byte connectionless out-of-band (OOB) datagram prefix (`0xffffffff`).
pub const OOB_HEADER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Default game name sent to `dpmaster` / master servers
/// (`GAMENAME_FOR_MASTER` / `LEGACY_MASTER_GAMENAME` in `code/qcommon/q_shared.h`).
pub const GAMENAME_FOR_MASTER: &str = "Quake3Arena";

/// Modern ioquake3 `dpmaster` heartbeat token (`HEARTBEAT_FOR_MASTER` in `code/qcommon/q_shared.h`).
pub const HEARTBEAT_FOR_MASTER: &str = "DarkPlaces";

/// Legacy Quake III Arena master heartbeat token
/// (`LEGACY_HEARTBEAT_FOR_MASTER` in `code/qcommon/q_shared.h`).
pub const LEGACY_HEARTBEAT_FOR_MASTER: &str = "QuakeArena-1";

/// Pre-dpmaster Quake III Arena 1.32b shutdown flatline token (`"flatline"`).
pub const LEGACY_FLATLINE_TOKEN: &str = "flatline";

/// Wire prefix of a classic IPv4 master server response after [`OOB_HEADER`].
const GETSERVERS_RESPONSE_HEADER: &[u8] = b"getserversResponse";

/// Wire prefix of an extended IPv4/IPv6 master server response after [`OOB_HEADER`].
const GETSERVERS_EXT_RESPONSE_HEADER: &[u8] = b"getserversExtResponse";

/// Wire end-of-transmission marker appended by Quake III / `dpmaster` servers.
const EOT_MARKER: &[u8] = b"\\EOT\0\0\0";

/// Byte size of an IPv4 address plus 2-byte big-endian port in `getserversResponse`.
const IPV4_ENTRY_LEN: usize = 4 + 2;

/// Byte size of an IPv6 address plus 2-byte big-endian port in `getserversExtResponse`.
const IPV6_ENTRY_LEN: usize = 16 + 2;

/// Deterministic `SplitMix64` initial state for generating unique ping challenges.
const INITIAL_CHALLENGE_STATE: u64 = 0x5133_4d41_5354_4552;

/// Filter keywords appended to master server `getservers` / `getserversExt` queries.
///
/// By default Quake III master servers omit both empty and full servers;
/// appending `empty` includes empty servers and appending `full` includes full
/// servers (matching `code/q3_ui/ui_servers2.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ServerQueryFilter {
    /// Request all servers, including empty and full (`empty full`).
    #[default]
    All,
    /// Request non-empty servers, including full ones (`full`).
    NonEmpty,
    /// Request non-full servers, including empty ones (`empty`).
    NotFull,
    /// Request only servers that are neither empty nor full (no filter keywords).
    NonEmptyAndNotFull,
}

impl ServerQueryFilter {
    /// Return the space-prefixed filter suffix appended to a master query command.
    #[must_use]
    pub const fn query_suffix(self) -> &'static str {
        match self {
            Self::All => " empty full",
            Self::NonEmpty => " full",
            Self::NotFull => " empty",
            Self::NonEmptyAndNotFull => "",
        }
    }
}

/// Master server wire protocol mode (`CL_GlobalServers_f` / `CL_ServersResponsePacket`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MasterProtocol {
    /// Classic IPv4-only `getservers` / `getserversResponse` protocol.
    #[default]
    LegacyIpv4,
    /// Extended dual-stack IPv4+IPv6 `getserversExt` / `getserversExtResponse` protocol.
    ExtendedIpv4AndIpv6,
}

/// Error returned by [`parse_getservers_response`] when decoding a master server packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MasterParseError {
    /// Missing `0xffffffff` OOB prefix or unrecognized `getserversResponse` /
    /// `getserversExtResponse` header.
    InvalidHeader,
    /// Packet ended mid-entry before all address and port bytes were present.
    TruncatedEntry,
    /// Encountered an unexpected address delimiter byte (including `/` in a
    /// legacy IPv4 `getserversResponse` packet).
    UnknownDelimiter(u8),
}

impl fmt::Display for MasterParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHeader => write!(
                f,
                "invalid master response header (expected OOB getserversResponse or getserversExtResponse)"
            ),
            Self::TruncatedEntry => write!(f, "truncated server address entry in master response"),
            Self::UnknownDelimiter(byte) => {
                write!(
                    f,
                    "unexpected delimiter byte 0x{byte:02x} in master response"
                )
            }
        }
    }
}

impl std::error::Error for MasterParseError {}

/// Decoded list of server addresses returned by [`parse_getservers_response`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MasterServerList {
    /// Decoded IPv4 and/or IPv6 server addresses (capped at [`MAX_SERVERSPERPACKET`]).
    ///
    /// Ports are stored in network byte order (`port.to_be()`) to match
    /// [`NetAdr::adr_to_string_with_port`].
    pub addresses: Vec<NetAdr>,
    /// Whether the packet terminated with an `EOT` or `EOF` marker.
    pub reached_eot: bool,
}

/// Player row parsed from a Quake III `statusResponse` datagram (`SVC_Status`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedPlayerStatus {
    /// Player score (`PERS_SCORE`).
    pub score: i32,
    /// Player ping in milliseconds.
    pub ping: i32,
    /// Player display name with surrounding quotes stripped and Q3 color codes intact.
    pub name: String,
}

/// Server metadata and optional player list parsed from `infoResponse` or `statusResponse`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedServerStatus {
    /// Raw `(key, value)` info string pairs in wire order.
    pub info: Vec<(String, String)>,
    /// Server hostname (`hostname` or `sv_hostname`).
    pub hostname: String,
    /// Current map name (`mapname`).
    pub mapname: String,
    /// Game type identifier (`gametype` or `g_gametype`).
    pub gametype: i32,
    /// Current connected client count (`clients`, or player count for `statusResponse`).
    pub clients: usize,
    /// Maximum client slots (`sv_maxclients`).
    pub max_clients: usize,
    /// Connected player entries (populated by `statusResponse`, empty for `infoResponse`).
    pub players: Vec<ParsedPlayerStatus>,
}

impl ParsedServerStatus {
    /// Look up an info-string value by ASCII case-insensitive key name.
    #[must_use]
    pub fn info_value(&self, key: &str) -> Option<&str> {
        self.info
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

/// Tracked server ping request inside [`ServerPingQueue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PingEntry {
    /// Destination server address (`NetAdr` with network-byte-order port).
    pub addr: NetAdr,
    /// Client timestamp in milliseconds when the `getinfo` probe was sent.
    pub start_time_ms: i32,
    /// Challenge token sent in `getinfo <challenge>` and verified on reply.
    pub challenge: String,
    /// Round-trip time in milliseconds once a matching `infoResponse` is received.
    pub completed_ping_ms: Option<i32>,
    /// Parsed `infoResponse` metadata once received.
    pub info: Option<ParsedServerStatus>,
}

impl PingEntry {
    /// Return whether this ping slot has received a valid `infoResponse`.
    #[must_use]
    pub const fn is_completed(&self) -> bool {
        self.completed_ping_ms.is_some()
    }
}

/// Bounded in-flight server ping queue (`cl_pinglist[MAX_PINGREQUESTS]` in `code/client/cl_main.c`).
///
/// Tracks at most [`MAX_PINGREQUESTS`] (32) simultaneous ping slots, generates
/// deterministic per-probe challenge tokens to reject spoofed `infoResponse`
/// packets, computes round-trip times in milliseconds, and expires timed-out
/// probes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerPingQueue {
    entries: Vec<PingEntry>,
    next_challenge_seq: u64,
}

impl Default for ServerPingQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerPingQueue {
    /// Create an empty ping queue with capacity [`MAX_PINGREQUESTS`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(MAX_PINGREQUESTS),
            next_challenge_seq: 1,
        }
    }

    /// Enqueue a `getinfo <challenge>` probe for `addr` at timestamp `now_ms`.
    ///
    /// Returns the OOB datagram bytes (`"\xff\xff\xff\xffgetinfo <challenge>"`)
    /// to transmit, or `None` if the queue already holds [`MAX_PINGREQUESTS`]
    /// entries, `addr` is invalid (bad/bot or IP with port 0), or `addr`
    /// already has a pending ping in flight.
    pub fn enqueue_ping(&mut self, addr: NetAdr, now_ms: i32) -> Option<Vec<u8>> {
        if !is_pingable_addr(addr) || self.entries.len() >= MAX_PINGREQUESTS {
            return None;
        }
        if self
            .entries
            .iter()
            .any(|entry| entry.completed_ping_ms.is_none() && NetAdr::compare_adr(entry.addr, addr))
        {
            return None;
        }

        let seq = self.next_challenge_seq;
        self.next_challenge_seq = self.next_challenge_seq.wrapping_add(1);
        let challenge = generate_challenge(seq, addr, now_ms);
        let packet = build_getinfo_packet(&challenge);

        self.entries.push(PingEntry {
            addr,
            start_time_ms: now_ms,
            challenge,
            completed_ping_ms: None,
            info: None,
        });
        Some(packet)
    }

    /// Process an incoming `infoResponse` packet from `from` at `now_ms`.
    ///
    /// Parses the packet, verifies that its `challenge` info key matches a
    /// pending entry for `from`, records the RTT and parsed server info on that
    /// entry, and returns `Some(rtt_ms)`. Returns `None` if the packet is
    /// malformed, does not carry a matching challenge, does not match any
    /// pending slot for `from`, or the slot already completed.
    pub fn handle_info_response(
        &mut self,
        from: NetAdr,
        packet: &[u8],
        now_ms: i32,
    ) -> Option<i32> {
        let parsed = parse_info_response(packet)?;
        let challenge = parsed.info_value("challenge")?;
        if challenge.is_empty() {
            return None;
        }

        let slot = self.entries.iter_mut().find(|entry| {
            entry.completed_ping_ms.is_none()
                && NetAdr::compare_adr(entry.addr, from)
                && entry.challenge == challenge
        })?;

        let elapsed = (i64::from(now_ms) - i64::from(slot.start_time_ms)).max(0);
        let rtt_ms = i32::try_from(elapsed).unwrap_or(i32::MAX);
        slot.completed_ping_ms = Some(rtt_ms);
        slot.info = Some(parsed);
        Some(rtt_ms)
    }

    /// Remove all pending (incomplete) entries whose elapsed time at `now_ms`
    /// is at least `timeout_ms`, returning the number of expired entries removed.
    ///
    /// Completed entries remain intact until drained or cleared.
    pub fn expire_timeouts(&mut self, now_ms: i32, timeout_ms: i32) -> usize {
        let threshold = i64::from(timeout_ms.max(0));
        let before = self.entries.len();
        self.entries.retain(|entry| {
            if entry.completed_ping_ms.is_some() {
                return true;
            }
            let elapsed = i64::from(now_ms) - i64::from(entry.start_time_ms);
            elapsed < threshold
        });
        before.saturating_sub(self.entries.len())
    }

    /// Return a slice of all tracked entries (both pending and completed).
    #[must_use]
    pub fn results(&self) -> &[PingEntry] {
        &self.entries
    }

    /// Iterate over entries that have received a valid `infoResponse`.
    pub fn completed_results(&self) -> impl Iterator<Item = &PingEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.completed_ping_ms.is_some())
    }

    /// Return the total number of occupied slots (pending plus completed).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Return whether no ping slots are currently occupied.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Return the number of in-flight pings still awaiting a response.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.completed_ping_ms.is_none())
            .count()
    }

    /// Return the number of completed ping entries awaiting consumption.
    #[must_use]
    pub fn completed_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.completed_ping_ms.is_some())
            .count()
    }

    /// Remove and return all completed ping entries, freeing their queue slots.
    pub fn drain_completed(&mut self) -> Vec<PingEntry> {
        let mut completed = Vec::new();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.completed_ping_ms.is_some() {
                completed.push(entry);
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        completed
    }

    /// Clear every slot in the ping queue.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Build an out-of-band `getservers` or `getserversExt` master server query
/// datagram for Quake III Arena (`CL_GlobalServers_f` in `code/client/cl_main.c`).
///
/// - [`MasterProtocol::LegacyIpv4`] emits `"\xff\xff\xff\xffgetservers <protocol>[ empty][ full]"`.
/// - [`MasterProtocol::ExtendedIpv4AndIpv6`] emits
///   `"\xff\xff\xff\xffgetserversExt Quake3Arena <protocol> dual[ empty][ full]"`.
#[must_use]
pub fn build_getservers_packet(
    protocol: i32,
    filter: ServerQueryFilter,
    mode: MasterProtocol,
) -> Vec<u8> {
    build_getservers_packet_for_game(GAMENAME_FOR_MASTER, protocol, filter, mode)
}

/// Build an out-of-band `getservers` or `getserversExt` master server query
/// datagram for an explicit `gamename` (`CL_GlobalServers_f`).
///
/// Matches `cl_main.c`: legacy IPv4 queries omit `gamename` when it matches
/// [`GAMENAME_FOR_MASTER`] (`"Quake3Arena"`, case-insensitively) and include it
/// for standalone games; extended queries always include `gamename` and `dual`.
#[must_use]
pub fn build_getservers_packet_for_game(
    gamename: &str,
    protocol: i32,
    filter: ServerQueryFilter,
    mode: MasterProtocol,
) -> Vec<u8> {
    let suffix = filter.query_suffix();
    let payload = match mode {
        MasterProtocol::LegacyIpv4 => {
            if gamename.eq_ignore_ascii_case(GAMENAME_FOR_MASTER) {
                format!("getservers {protocol}{suffix}")
            } else {
                format!("getservers {gamename} {protocol}{suffix}")
            }
        }
        MasterProtocol::ExtendedIpv4AndIpv6 => {
            format!("getserversExt {gamename} {protocol} dual{suffix}")
        }
    };
    build_oob_bytes(payload.as_bytes())
}

/// Build the LAN server discovery broadcast datagram (`CL_LocalServers_f`).
///
/// Emits exact wire bytes `"\xff\xff\xff\xffgetinfo xxx"`.
#[must_use]
pub fn build_lan_getinfo_packet() -> Vec<u8> {
    build_oob_bytes(b"getinfo xxx")
}

/// Build the list of IPv4 broadcast and IPv6 multicast LAN discovery targets
/// across ports `SERVER_PORT..SERVER_PORT + NUM_SERVER_PORTS` (`CL_LocalServers_f`).
#[must_use]
pub fn build_lan_scan_targets() -> Vec<NetAdr> {
    let mut targets = Vec::with_capacity(usize::from(NUM_SERVER_PORTS) * 2);
    for offset in 0..NUM_SERVER_PORTS {
        let port = SERVER_PORT.wrapping_add(offset).to_be();
        targets.push(NetAdr {
            kind: NetAdrType::Broadcast,
            port,
            ..NetAdr::default()
        });
        targets.push(NetAdr {
            kind: NetAdrType::Multicast6,
            port,
            ..NetAdr::default()
        });
    }
    targets
}

/// Build an out-of-band `getinfo <challenge>` server info probe datagram.
#[must_use]
pub fn build_getinfo_packet(challenge: &str) -> Vec<u8> {
    let payload = format!("getinfo {challenge}");
    build_oob_bytes(payload.as_bytes())
}

/// Build an out-of-band `getstatus` server status request datagram, with an
/// optional challenge token (`CL_ServerStatus_f`).
#[must_use]
pub fn build_getstatus_packet(challenge: Option<&str>) -> Vec<u8> {
    match challenge {
        Some(token) if !token.is_empty() => {
            let payload = format!("getstatus {token}");
            build_oob_bytes(payload.as_bytes())
        }
        _ => build_oob_bytes(b"getstatus"),
    }
}

/// Resolve the ioquake3 master heartbeat token for a `com_gamename` value
/// (`SV_MasterHeartbeat` in `code/server/sv_main.c`).
///
/// Returns [`LEGACY_HEARTBEAT_FOR_MASTER`] (`"QuakeArena-1"`) for
/// `"Quake3Arena"` (case-insensitively), and [`HEARTBEAT_FOR_MASTER`]
/// (`"DarkPlaces"`) for standalone games.
#[must_use]
pub fn master_heartbeat_token(gamename: &str) -> &'static str {
    if gamename.eq_ignore_ascii_case(GAMENAME_FOR_MASTER) {
        LEGACY_HEARTBEAT_FOR_MASTER
    } else {
        HEARTBEAT_FOR_MASTER
    }
}

/// Build a master server heartbeat datagram (`SV_MasterHeartbeat` in `code/server/sv_main.c`).
///
/// Emits `"\xff\xff\xff\xffheartbeat <gamename>\n"`.
#[must_use]
pub fn build_master_heartbeat(gamename: &str) -> Vec<u8> {
    let payload = format!("heartbeat {gamename}\n");
    build_oob_bytes(payload.as_bytes())
}

/// Build a master server shutdown/flatline datagram (`SV_MasterShutdown` in `code/server/sv_main.c`).
///
/// In ioquake3, `SV_MasterShutdown` sends a regular `heartbeat <gamename>\n`
/// packet (typically twice) instead of an unauthenticated flatline token so
/// `dpmaster` probes `getinfo` and removes the silent server. Pass
/// [`LEGACY_FLATLINE_TOKEN`] (`"flatline"`) when targeting pre-dpmaster Quake
/// III Arena 1.32b masters.
#[must_use]
pub fn build_master_flatline(gamename: &str) -> Vec<u8> {
    build_master_heartbeat(gamename)
}

/// Parse a binary `getserversResponse` or `getserversExtResponse` datagram from
/// a Quake III master server (`CL_ServersResponsePacket` in `code/client/cl_main.c`).
///
/// Decodes IPv4 entries (`\` + 4-byte IP + 2-byte big-endian port) in both
/// modes, and IPv6 entries (`/` + 16-byte IP + 2-byte big-endian port) in
/// extended mode. Stops cleanly on `EOT\0\0\0` (as well as short `EOT` and
/// `EOF` markers), ignores a single trailing delimiter and zero-port sentinel
/// entries, and bounds the returned list to [`MAX_SERVERSPERPACKET`] entries.
///
/// # Errors
///
/// - [`MasterParseError::InvalidHeader`] if `packet` does not start with
///   [`OOB_HEADER`] followed by `getserversResponse` or `getserversExtResponse`.
/// - [`MasterParseError::UnknownDelimiter`] if an unrecognized entry delimiter
///   byte appears (including `/` inside a legacy IPv4 response).
/// - [`MasterParseError::TruncatedEntry`] if an IPv4 or IPv6 entry ends before
///   all address and port bytes are available.
pub fn parse_getservers_response(packet: &[u8]) -> Result<MasterServerList, MasterParseError> {
    let body = packet
        .strip_prefix(&OOB_HEADER)
        .ok_or(MasterParseError::InvalidHeader)?;

    let (mode, mut rest) = if let Some(after) = body.strip_prefix(GETSERVERS_EXT_RESPONSE_HEADER) {
        (MasterProtocol::ExtendedIpv4AndIpv6, after)
    } else if let Some(after) = body.strip_prefix(GETSERVERS_RESPONSE_HEADER) {
        (MasterProtocol::LegacyIpv4, after)
    } else {
        return Err(MasterParseError::InvalidHeader);
    };

    // Reject unknown commands that merely share a prefix (e.g. `getserversResponse2`).
    if let Some(&first) = rest.first()
        && first.is_ascii_alphanumeric()
    {
        return Err(MasterParseError::InvalidHeader);
    }

    // Skip optional whitespace/newline separating header from the first entry delimiter.
    while let Some(&b) = rest.first() {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            rest = &rest[1..];
        } else {
            break;
        }
    }

    let mut addresses = Vec::new();
    let mut reached_eot = false;

    while let Some((&delim, after_delim)) = rest.split_first() {
        let entry_kind = match (delim, mode) {
            (b'\\', _) => EntryKind::Ipv4,
            (b'/', MasterProtocol::ExtendedIpv4AndIpv6) => EntryKind::Ipv6,
            _ => return Err(MasterParseError::UnknownDelimiter(delim)),
        };

        // Ignore a bare trailing delimiter (`\` or `/`) at the end of the packet.
        if after_delim.is_empty() {
            break;
        }

        if is_eot_marker(after_delim) {
            reached_eot = true;
            break;
        }

        match entry_kind {
            EntryKind::Ipv4 => {
                let entry_bytes = after_delim
                    .get(..IPV4_ENTRY_LEN)
                    .ok_or(MasterParseError::TruncatedEntry)?;
                let ip = [
                    entry_bytes[0],
                    entry_bytes[1],
                    entry_bytes[2],
                    entry_bytes[3],
                ];
                let port_host = u16::from_be_bytes([entry_bytes[4], entry_bytes[5]]);
                if port_host != 0 && addresses.len() < MAX_SERVERSPERPACKET {
                    addresses.push(NetAdr {
                        kind: NetAdrType::Ip,
                        ip,
                        ip6: [0; 16],
                        port: port_host.to_be(),
                        scope_id: 0,
                    });
                }
                rest = &after_delim[IPV4_ENTRY_LEN..];
            }
            EntryKind::Ipv6 => {
                let entry_bytes = after_delim
                    .get(..IPV6_ENTRY_LEN)
                    .ok_or(MasterParseError::TruncatedEntry)?;
                let mut ip6 = [0_u8; 16];
                ip6.copy_from_slice(&entry_bytes[..16]);
                let port_host = u16::from_be_bytes([entry_bytes[16], entry_bytes[17]]);
                if port_host != 0 && addresses.len() < MAX_SERVERSPERPACKET {
                    addresses.push(NetAdr {
                        kind: NetAdrType::Ip6,
                        ip: [0; 4],
                        ip6,
                        port: port_host.to_be(),
                        scope_id: 0,
                    });
                }
                rest = &after_delim[IPV6_ENTRY_LEN..];
            }
        }
    }

    Ok(MasterServerList {
        addresses,
        reached_eot,
    })
}

/// Encode a slice of [`NetAdr`] entries into a binary `getserversResponse` or
/// `getserversExtResponse` datagram terminated with `\EOT\0\0\0`.
///
/// IPv4 addresses are written as `\` + 4-byte IP + 2-byte big-endian port. In
/// [`MasterProtocol::ExtendedIpv4AndIpv6`], IPv6 addresses are written as `/` +
/// 16-byte IP + 2-byte big-endian port; in [`MasterProtocol::LegacyIpv4`],
/// non-IPv4 addresses are skipped.
#[must_use]
pub fn encode_getservers_response(addrs: &[NetAdr], mode: MasterProtocol) -> Vec<u8> {
    let header = match mode {
        MasterProtocol::LegacyIpv4 => GETSERVERS_RESPONSE_HEADER,
        MasterProtocol::ExtendedIpv4AndIpv6 => GETSERVERS_EXT_RESPONSE_HEADER,
    };

    let mut out = Vec::with_capacity(
        OOB_HEADER.len() + header.len() + addrs.len() * (1 + IPV4_ENTRY_LEN) + EOT_MARKER.len(),
    );
    out.extend_from_slice(&OOB_HEADER);
    out.extend_from_slice(header);

    for adr in addrs {
        match (adr.kind, mode) {
            (NetAdrType::Ip, _) => {
                out.push(b'\\');
                out.extend_from_slice(&adr.ip);
                out.extend_from_slice(&u16::from_be(adr.port).to_be_bytes());
            }
            (NetAdrType::Ip6, MasterProtocol::ExtendedIpv4AndIpv6) => {
                out.push(b'/');
                out.extend_from_slice(&adr.ip6);
                out.extend_from_slice(&u16::from_be(adr.port).to_be_bytes());
            }
            _ => {}
        }
    }

    out.extend_from_slice(EOT_MARKER);
    out
}

/// Parse a Quake III `statusResponse` datagram (`CL_ServerStatusResponse` / `SVC_Status`).
///
/// Accepts packets both with and without the leading 4-byte [`OOB_HEADER`].
/// Extracts the server info key-value string from line 2 and parses each
/// subsequent `<score> <ping> "<name>"` line into [`ParsedPlayerStatus`].
/// Returns `None` when the header is missing or malformed, or when no valid
/// info line or player rows are present.
#[must_use]
pub fn parse_status_response(packet: &[u8]) -> Option<ParsedServerStatus> {
    let body = strip_oob_and_nul(packet);
    let nl_pos = body.iter().position(|&b| b == b'\n')?;
    let header_line = trim_trailing_cr(&body[..nl_pos]);
    if !header_line.eq_ignore_ascii_case(b"statusResponse") {
        return None;
    }

    let after_header = &body[nl_pos + 1..];
    let (info_line, players_block) = match after_header.iter().position(|&b| b == b'\n') {
        Some(pos) => (
            trim_trailing_cr(&after_header[..pos]),
            &after_header[pos + 1..],
        ),
        None => (trim_trailing_cr(after_header), &[][..]),
    };

    let info = parse_info_pairs(info_line);
    if !info_line.is_empty() && info.is_empty() {
        return None;
    }

    let mut players = Vec::new();
    for raw_line in players_block.split(|&b| b == b'\n') {
        let line_bytes = trim_trailing_cr(raw_line);
        if line_bytes.is_empty() {
            continue;
        }
        let line_text = String::from_utf8_lossy(line_bytes);
        if let Some(player) = parse_player_line(&line_text) {
            players.push(player);
        }
    }

    if info.is_empty() && players.is_empty() {
        return None;
    }

    Some(build_parsed_server_status(info, players))
}

/// Parse a Quake III `infoResponse` datagram (`CL_ServerInfoPacket` / `SVC_Info`).
///
/// Accepts packets both with and without the leading 4-byte [`OOB_HEADER`].
/// Returns `None` when the header does not match `infoResponse\n` or the
/// trailing info string contains no valid `\key\value` pairs.
#[must_use]
pub fn parse_info_response(packet: &[u8]) -> Option<ParsedServerStatus> {
    let body = strip_oob_and_nul(packet);
    let nl_pos = body.iter().position(|&b| b == b'\n')?;
    let header_line = trim_trailing_cr(&body[..nl_pos]);
    if !header_line.eq_ignore_ascii_case(b"infoResponse") {
        return None;
    }

    let after_header = &body[nl_pos + 1..];
    let info_line = match after_header.iter().position(|&b| b == b'\n') {
        Some(pos) => trim_trailing_cr(&after_header[..pos]),
        None => trim_trailing_cr(after_header),
    };

    let info = parse_info_pairs(info_line);
    if info.is_empty() {
        return None;
    }

    Some(build_parsed_server_status(info, Vec::new()))
}

/// Address entry family selected by the leading delimiter in a master response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    Ipv4,
    Ipv6,
}

fn build_oob_bytes(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(OOB_HEADER.len() + payload.len());
    out.extend_from_slice(&OOB_HEADER);
    out.extend_from_slice(payload);
    out
}

fn is_eot_marker(after_delim: &[u8]) -> bool {
    let Some(tail) = after_delim
        .strip_prefix(b"EOT")
        .or_else(|| after_delim.strip_prefix(b"EOF"))
    else {
        return false;
    };
    tail.is_empty() || matches!(tail, b"\\" | b"/" | b"\n" | b"\r\n") || tail.starts_with(b"\0\0\0")
}

fn strip_oob_and_nul(packet: &[u8]) -> &[u8] {
    let body = packet.strip_prefix(&OOB_HEADER).unwrap_or(packet);
    match body.iter().position(|&b| b == 0) {
        Some(nul) => &body[..nul],
        None => body,
    }
}

fn trim_trailing_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn parse_info_pairs(info_bytes: &[u8]) -> Vec<(String, String)> {
    let mut head = info_bytes;
    let mut pairs = Vec::new();
    while !head.is_empty() {
        let (key, value) = info_next_pair(&mut head);
        if key.is_empty() {
            break;
        }
        pairs.push((
            String::from_utf8_lossy(&key).into_owned(),
            String::from_utf8_lossy(&value).into_owned(),
        ));
    }
    pairs
}

fn build_parsed_server_status(
    info: Vec<(String, String)>,
    players: Vec<ParsedPlayerStatus>,
) -> ParsedServerStatus {
    let lookup = |key: &str| -> Option<&str> {
        info.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    };

    let hostname = lookup("hostname")
        .or_else(|| lookup("sv_hostname"))
        .unwrap_or("")
        .to_owned();
    let mapname = lookup("mapname").unwrap_or("").to_owned();
    let gametype = lookup("gametype")
        .or_else(|| lookup("g_gametype"))
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(0);
    let max_clients = lookup("sv_maxclients")
        .or_else(|| lookup("maxclients"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let clients = if players.is_empty() {
        lookup("clients")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0)
    } else {
        players.len()
    };

    ParsedServerStatus {
        info,
        hostname,
        mapname,
        gametype,
        clients,
        max_clients,
        players,
    }
}

fn split_first_token(input: &str) -> (&str, &str) {
    match input.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&input[..idx], &input[idx..]),
        None => (input, ""),
    }
}

fn parse_player_line(line: &str) -> Option<ParsedPlayerStatus> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (score_tok, rest) = split_first_token(trimmed);
    let score = score_tok.parse::<i32>().ok()?;

    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    let (ping_tok, rest) = split_first_token(rest);
    let ping = ping_tok.parse::<i32>().ok()?;

    let raw_name = rest.trim();
    let name = raw_name
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(raw_name)
        .to_owned();

    Some(ParsedPlayerStatus { score, ping, name })
}

const fn is_pingable_addr(addr: NetAdr) -> bool {
    match addr.kind {
        NetAdrType::Ip | NetAdrType::Ip6 | NetAdrType::Broadcast | NetAdrType::Multicast6 => {
            addr.port != 0
        }
        NetAdrType::Loopback => true,
        NetAdrType::Bad | NetAdrType::Bot | NetAdrType::Unspec => false,
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn generate_challenge(seq: u64, addr: NetAdr, now_ms: i32) -> String {
    let mut mixed = INITIAL_CHALLENGE_STATE
        ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ u64::from(addr.port).rotate_left(17)
        ^ u64::from(u32::from_ne_bytes(now_ms.to_ne_bytes()));
    for &byte in &addr.ip {
        mixed = splitmix64(mixed ^ u64::from(byte));
    }
    for &byte in &addr.ip6 {
        mixed = splitmix64(mixed ^ u64::from(byte));
    }
    let token = splitmix64(mixed);
    format!("q3{seq:04x}{token:016x}")
}
