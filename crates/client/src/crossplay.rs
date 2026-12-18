//! Quake III Arena 1.32b/c (protocol 68) & ioquake3 (protocol 71) cross-play
//! verification, `sv_pure` pak-checksum negotiation, LAN UDP server discovery,
//! `getinfo`/`getstatus` entry parsing, and OOB wire-parity diagnostics.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired into platform.rs after parallel client modules complete"
    )
)]

use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::huffman::{huff_compress, huff_decompress};
use ioq3_qcommon::master::{
    NUM_SERVER_PORTS, ParsedPlayerStatus, ParsedServerStatus, SERVER_PORT, build_getinfo_packet,
    build_getstatus_packet, build_lan_getinfo_packet, parse_info_response, parse_status_response,
};
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::net::{MAX_MSGLEN, MAX_PACKETLEN};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_qcommon::vfs::VirtualFs;

use crate::net_client::{
    CONNECT_HUFF_OFFSET, ClientUserInfo, GAMENAME_FOR_MASTER, OOB_HEADER, PROTOCOL_IOQ3_VERSION,
    PROTOCOL_LEGACY_VERSION, ProtocolMode,
};

const CONNECT_HUFF_SLACK: usize = 512;
const LAN_POLL_SLEEP_MS: u64 = 2;
const MAX_LAN_RECV_PER_POLL: usize = 256;
const MIN_CP_TOKEN_COUNT: i32 = 6;
const MAX_CP_PAKS: usize = 1024;
const LEGACY_HUFF_LENGTH_BYTE_LIMIT: u8 = 0x20;

/// Supported Quake III Arena cross-play network wire protocols.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum CrossPlayProtocol {
    /// Original Quake III Arena 1.32b/c wire protocol (`68`).
    ///
    /// Uses legacy `NetChan` compatibility framing with XOR payload scrambling
    /// (`CL_Netchan_Encode` / `SV_Netchan_Encode`) and no per-packet checksum.
    #[default]
    Quake3Legacy68,
    /// Modern ioquake3 wire protocol (`71`).
    ///
    /// Uses `NetChan` per-packet header checksums and omits legacy XOR scrambling.
    Ioq3Modern71,
}

impl CrossPlayProtocol {
    /// Numeric wire protocol version advertised in `connect` and `challengeResponse`.
    #[must_use]
    pub(crate) const fn version(self) -> i32 {
        match self {
            Self::Quake3Legacy68 => PROTOCOL_LEGACY_VERSION,
            Self::Ioq3Modern71 => PROTOCOL_IOQ3_VERSION,
        }
    }

    /// Whether connected `NetChan` packets apply legacy XOR payload scrambling.
    #[must_use]
    pub(crate) const fn uses_xor_scramble(self) -> bool {
        matches!(self, Self::Quake3Legacy68)
    }

    /// Whether connected `NetChan` packets include per-packet header checksums.
    #[must_use]
    pub(crate) const fn uses_packet_checksum(self) -> bool {
        matches!(self, Self::Ioq3Modern71)
    }

    /// Map a numeric protocol version (`68` or `71`) into [`CrossPlayProtocol`].
    #[must_use]
    pub(crate) const fn from_version(version: i32) -> Option<Self> {
        match version {
            PROTOCOL_LEGACY_VERSION => Some(Self::Quake3Legacy68),
            PROTOCOL_IOQ3_VERSION => Some(Self::Ioq3Modern71),
            _ => None,
        }
    }

    /// Convert from [`ProtocolMode`] negotiated by [`crate::net_client::UdpClientSession`].
    #[must_use]
    pub(crate) const fn from_protocol_mode(mode: ProtocolMode) -> Self {
        match mode {
            ProtocolMode::Legacy68 => Self::Quake3Legacy68,
            ProtocolMode::Ioq3 => Self::Ioq3Modern71,
        }
    }

    /// Convert into [`ProtocolMode`] for [`crate::net_client::UdpClientSession`].
    #[must_use]
    pub(crate) const fn to_protocol_mode(self) -> ProtocolMode {
        match self {
            Self::Quake3Legacy68 => ProtocolMode::Legacy68,
            Self::Ioq3Modern71 => ProtocolMode::Ioq3,
        }
    }

    /// Human-readable description of the wire protocol.
    #[must_use]
    pub(crate) const fn wire_name(self) -> &'static str {
        match self {
            Self::Quake3Legacy68 => "Quake III Arena 1.32b/c (protocol 68)",
            Self::Ioq3Modern71 => "ioquake3 (protocol 71)",
        }
    }

    /// Parse an out-of-band `challengeResponse` datagram and negotiate the
    /// active cross-play wire protocol.
    ///
    /// - `challengeResponse <serverChallenge>` (1.32b/c) -> [`Self::Quake3Legacy68`]
    /// - `challengeResponse <serverChallenge> <clientChallenge> 68` -> [`Self::Quake3Legacy68`]
    /// - `challengeResponse <serverChallenge> <clientChallenge> 71` -> [`Self::Ioq3Modern71`]
    #[must_use]
    pub(crate) fn negotiate_from_challenge_response(packet: &[u8]) -> Option<ChallengeNegotiation> {
        if !packet.starts_with(&OOB_HEADER) {
            return None;
        }
        let mut msg = Msg::from_bytes(packet);
        msg.begin_reading_oob();
        let _ = msg.read_long();
        let line = msg.read_string_line();
        let trimmed = line.trim_end_matches('\r');

        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(trimmed.as_bytes()));
        if cmd.argc() < 2 {
            return None;
        }
        let verb = String::from_utf8_lossy(cmd.argv(0));
        if !verb.eq_ignore_ascii_case("challengeResponse") {
            return None;
        }
        let server_challenge = parse_strict_i32(cmd.argv(1))?;
        let client_challenge = if cmd.argv(2).is_empty() {
            None
        } else {
            Some(parse_strict_i32(cmd.argv(2))?)
        };
        let protocol = if cmd.argv(3).is_empty() {
            Self::Quake3Legacy68
        } else {
            let advertised = parse_strict_i32(cmd.argv(3))?;
            Self::from_version(advertised)?
        };

        Some(ChallengeNegotiation {
            server_challenge,
            client_challenge,
            protocol,
        })
    }

    /// Diagnose wire compatibility between a client protocol selection and a
    /// server's advertised protocol version.
    #[must_use]
    pub(crate) const fn diagnose_compatibility(
        client: Self,
        server_protocol: i32,
    ) -> ProtocolCompatibility {
        if client.version() == server_protocol {
            return ProtocolCompatibility::Compatible(client);
        }
        let hint = match server_protocol {
            PROTOCOL_LEGACY_VERSION => {
                "Server speaks Quake III Arena 1.32b/c (protocol 68); switch client to legacy protocol 68."
            }
            PROTOCOL_IOQ3_VERSION => {
                "Server speaks ioquake3 (protocol 71); switch client to modern protocol 71."
            }
            _ => "Server advertises an unsupported Quake III network protocol version.",
        };
        ProtocolCompatibility::Mismatch {
            client,
            server_protocol,
            hint,
        }
    }
}

/// Parsed fields and negotiated protocol from an OOB `challengeResponse` packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ChallengeNegotiation {
    /// Server-issued challenge token echoed in `connect`.
    pub(crate) server_challenge: i32,
    /// Optional client challenge nonce echoed by ioquake3 servers.
    pub(crate) client_challenge: Option<i32>,
    /// Negotiated cross-play protocol (`68` or `71`).
    pub(crate) protocol: CrossPlayProtocol,
}

/// Compatibility assessment between a client protocol and a server protocol.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProtocolCompatibility {
    /// Client and server speak the exact same wire protocol.
    Compatible(CrossPlayProtocol),
    /// Client and server protocol versions differ.
    Mismatch {
        /// Client's configured protocol.
        client: CrossPlayProtocol,
        /// Protocol version advertised by the server.
        server_protocol: i32,
        /// Actionable diagnostic hint.
        hint: &'static str,
    },
}

/// Outcome of validating a client's loaded `.pk3` checksums against a server's
/// `CS_SYSTEMINFO` pure pak policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PureCheckOutcome {
    /// Server requires `sv_pure 1` and the client possesses every required `.pk3` checksum.
    PureOk,
    /// Server requires `sv_pure 1` and the client is missing one or more required `.pk3` checksums.
    UnpureMissingPaks(Vec<i32>),
    /// Server has `sv_pure 0`; pure pak verification is disabled.
    PureDisabled,
}

/// Outcome of validating a client's `cp` command on a `sv_pure 1` server
/// (`SV_VerifyPaks_f` in `code/server/sv_client.c`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CpVerificationOutcome {
    /// Pure client verification succeeded (`pureAuthentic = 1`).
    Authentic,
    /// Client sent an outdated `cp` command from an older `serverId`; ignore per bug #475.
    OutdatedServerId,
    /// Client `cp` command was malformed or failed checksum verification (`Unpure Client`).
    UnpureRejected,
}

/// Pure-server `.pk3` manifest parsed from `CS_SYSTEMINFO` (`sv_pure`, `sv_serverid`,
/// `sv_paks`, `sv_pakNames`, `sv_referencedPaks`, `sv_referencedPakNames`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct PurePakList {
    /// Server instance identifier (`sv_serverid`).
    pub(crate) server_id: i32,
    /// All server-loaded `.pk3` checksums (`sv_paks`).
    pub(crate) pak_checksums: Vec<i32>,
    /// All server-loaded `.pk3` basenames (`sv_pakNames`).
    pub(crate) pak_names: Vec<String>,
    /// Whether `sv_pure` is enabled on the server (`sv_pure != 0`).
    pub(crate) pure_enabled: bool,
    /// Referenced `.pk3` checksums (`sv_referencedPaks`).
    pub(crate) referenced_pak_checksums: Vec<i32>,
    /// Referenced `.pk3` `gamedir/basename` names (`sv_referencedPakNames`).
    pub(crate) referenced_pak_names: Vec<String>,
}

impl PurePakList {
    /// Parse `sv_pure`, `sv_serverid`, `sv_paks`, `sv_pakNames`, `sv_referencedPaks`,
    /// and `sv_referencedPakNames` from a Quake III `CS_SYSTEMINFO` `\key\value` string.
    #[must_use]
    pub(crate) fn parse_systeminfo_paks(systeminfo: &str) -> Self {
        let raw = systeminfo.as_bytes();
        let pure_enabled = info_value_str(raw, b"sv_pure")
            .and_then(|val| val.trim().parse::<i32>().ok())
            .is_some_and(|val| val != 0);
        let server_id = info_value_str(raw, b"sv_serverid")
            .and_then(|val| val.trim().parse::<i32>().ok())
            .unwrap_or(0);
        let pak_checksums =
            info_value_str(raw, b"sv_paks").map_or_default(|val| parse_i32_tokens(&val));
        let pak_names =
            info_value_str(raw, b"sv_pakNames").map_or_default(|val| parse_string_tokens(&val));
        let referenced_pak_checksums =
            info_value_str(raw, b"sv_referencedPaks").map_or_default(|val| parse_i32_tokens(&val));
        let referenced_pak_names = info_value_str(raw, b"sv_referencedPakNames")
            .map_or_default(|val| parse_string_tokens(&val));

        Self {
            server_id,
            pak_checksums,
            pak_names,
            pure_enabled,
            referenced_pak_checksums,
            referenced_pak_names,
        }
    }

    /// Format an authentic Quake III `cp` client pure-verification command from a list
    /// of client-loaded `.pk3` pure checksums (`CL_SendPureChecksums`).
    ///
    /// Produces `cp <serverId> <cgame_checksum> <ui_checksum> @ <ref1> <ref2> ... <encoded_xor>`,
    /// keeping only unique checksums permitted by `self.pak_checksums` (when populated)
    /// and encoding the trailing XOR parity word matching `FS_ReferencedPakPureChecksums`.
    #[must_use]
    pub(crate) fn format_cp_client_command(&self, loaded_checksums: &[i32]) -> String {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();

        for &cs in loaded_checksums {
            if !self.pak_checksums.is_empty() && !self.pak_checksums.contains(&cs) {
                continue;
            }
            if seen.insert(cs) {
                unique.push(cs);
            }
        }

        let Some(&primary) = unique.first() else {
            return format!("cp {} @ 0", self.server_id);
        };
        self.format_cp_client_command_with_feed(primary, primary, &unique, 0)
    }

    /// Format a full Q3A `cp` verification command with explicit `cgame` / `ui`
    /// pure checksums, referenced pak pure checksums, and server `checksum_feed`.
    #[must_use]
    pub(crate) fn format_cp_client_command_with_feed(
        &self,
        cgame_pure_checksum: i32,
        ui_pure_checksum: i32,
        referenced_pure_checksums: &[i32],
        checksum_feed: i32,
    ) -> String {
        let mut unique_refs = Vec::new();
        let mut seen = HashSet::new();
        for &cs in referenced_pure_checksums {
            if seen.insert(cs) {
                unique_refs.push(cs);
            }
        }

        let mut xor_acc = checksum_feed;
        let mut tokens = Vec::with_capacity(unique_refs.len().saturating_add(6));
        tokens.push("cp".to_owned());
        tokens.push(self.server_id.to_string());
        tokens.push(cgame_pure_checksum.to_string());
        tokens.push(ui_pure_checksum.to_string());
        tokens.push("@".to_owned());
        for &cs in &unique_refs {
            xor_acc ^= cs;
            tokens.push(cs.to_string());
        }
        let ref_count = i32::try_from(unique_refs.len()).unwrap_or(0);
        xor_acc ^= ref_count;
        tokens.push(xor_acc.to_string());
        tokens.join(" ")
    }

    /// Format an authentic Q3A `cp <serverId> <FS_ReferencedPakPureChecksums>` command
    /// directly from a [`VirtualFs`] instance (`CL_SendPureChecksums`).
    #[must_use]
    pub(crate) fn format_cp_from_vfs(&self, vfs: &VirtualFs) -> String {
        format!(
            "cp {} {}",
            self.server_id,
            vfs.referenced_pak_pure_checksums()
        )
    }

    /// Verify whether a client's `loaded_checksums` satisfy this server's pure pak list.
    ///
    /// Returns [`PureCheckOutcome::PureDisabled`] when `sv_pure == 0`,
    /// [`PureCheckOutcome::PureOk`] when every required server pak checksum is present,
    /// or [`PureCheckOutcome::UnpureMissingPaks`] listing missing checksums in server order.
    #[must_use]
    pub(crate) fn verify_client_against_server(
        &self,
        loaded_checksums: &[i32],
    ) -> PureCheckOutcome {
        if !self.pure_enabled {
            return PureCheckOutcome::PureDisabled;
        }
        let required = if self.referenced_pak_checksums.is_empty() {
            &self.pak_checksums
        } else {
            &self.referenced_pak_checksums
        };
        let loaded_set: HashSet<i32> = loaded_checksums.iter().copied().collect();
        let mut missing = Vec::new();
        let mut seen_missing = HashSet::new();
        for &req in required {
            if !loaded_set.contains(&req) && seen_missing.insert(req) {
                missing.push(req);
            }
        }
        if missing.is_empty() {
            PureCheckOutcome::PureOk
        } else {
            PureCheckOutcome::UnpureMissingPaks(missing)
        }
    }
}

/// Server-side verification parameters mirroring `SV_VerifyPaks_f` (`code/server/sv_client.c`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PureServerVerifier<'a> {
    /// Minimum accepted `sv.checksumFeedServerId`.
    pub(crate) min_server_id: i32,
    /// Server `sv.checksumFeed` XOR seed.
    pub(crate) checksum_feed: i32,
    /// Expected `vm/cgame.qvm` pure pak checksum (`FS_FileIsInPAK("vm/cgame.qvm")`).
    pub(crate) expected_cgame_checksum: i32,
    /// Expected `vm/ui.qvm` pure pak checksum (`FS_FileIsInPAK("vm/ui.qvm")`).
    pub(crate) expected_ui_checksum: i32,
    /// All server-loaded `.pk3` pure checksums (`FS_LoadedPakPureChecksums`).
    pub(crate) allowed_pure_checksums: &'a [i32],
}

impl PureServerVerifier<'_> {
    /// Verify a client's `cp ...` command string against `SV_VerifyPaks_f` rules.
    #[must_use]
    pub(crate) fn verify_cp_command(&self, command: &str) -> CpVerificationOutcome {
        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(command.as_bytes()));
        let argc = cmd.argc();
        if argc < 2 || !String::from_utf8_lossy(cmd.argv(0)).eq_ignore_ascii_case("cp") {
            return CpVerificationOutcome::UnpureRejected;
        }
        let Some(client_server_id) = parse_strict_i32(cmd.argv(1)) else {
            return CpVerificationOutcome::UnpureRejected;
        };
        if client_server_id < self.min_server_id {
            return CpVerificationOutcome::OutdatedServerId;
        }
        if argc < MIN_CP_TOKEN_COUNT {
            return CpVerificationOutcome::UnpureRejected;
        }
        let Some(cgame_cs) = parse_strict_i32(cmd.argv(2)) else {
            return CpVerificationOutcome::UnpureRejected;
        };
        let Some(ui_cs) = parse_strict_i32(cmd.argv(3)) else {
            return CpVerificationOutcome::UnpureRejected;
        };
        if cgame_cs != self.expected_cgame_checksum || ui_cs != self.expected_ui_checksum {
            return CpVerificationOutcome::UnpureRejected;
        }
        if cmd.argv(4) != b"@" {
            return CpVerificationOutcome::UnpureRejected;
        }

        let mut client_tokens =
            Vec::with_capacity(usize::try_from(argc.saturating_sub(5)).unwrap_or(0));
        for idx in 5..argc {
            let Some(val) = parse_strict_i32(cmd.argv(idx)) else {
                return CpVerificationOutcome::UnpureRejected;
            };
            client_tokens.push(val);
        }
        let Some((&encoded_tail, client_paks)) = client_tokens.split_last() else {
            return CpVerificationOutcome::UnpureRejected;
        };
        if client_paks.is_empty() || client_paks.len() > MAX_CP_PAKS {
            return CpVerificationOutcome::UnpureRejected;
        }

        // Reject duplicate client checksums and any checksum not loaded by the server.
        let mut seen = HashSet::with_capacity(client_paks.len());
        let mut expected_xor = self.checksum_feed;
        for &cs in client_paks {
            if !seen.insert(cs) || !self.allowed_pure_checksums.contains(&cs) {
                return CpVerificationOutcome::UnpureRejected;
            }
            expected_xor ^= cs;
        }
        let count_i32 = i32::try_from(client_paks.len()).unwrap_or(0);
        expected_xor ^= count_i32;

        if expected_xor == encoded_tail {
            CpVerificationOutcome::Authentic
        } else {
            CpVerificationOutcome::UnpureRejected
        }
    }
}

/// Parsed LAN / browser server entry produced from a Quake III `infoResponse` datagram.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LanServerEntry {
    /// Server UDP socket address.
    pub(crate) addr: SocketAddr,
    /// Server hostname (`hostname` or `sv_hostname`).
    pub(crate) hostname: String,
    /// Current map name (`mapname`).
    pub(crate) mapname: String,
    /// Currently connected client count (`clients`).
    pub(crate) clients: u32,
    /// Maximum client slots (`sv_maxclients`).
    pub(crate) max_clients: u32,
    /// Active gametype (`gametype` or `g_gametype`).
    pub(crate) gametype: i32,
    /// Advertised network protocol version (`protocol`, e.g. `68` or `71`).
    pub(crate) protocol: i32,
    /// Whether `sv_pure` is enabled on the server (`pure` / `sv_pure != 0`).
    pub(crate) pure: bool,
    /// Measured round-trip latency in milliseconds.
    pub(crate) ping_ms: u32,
}

/// Parsed server status entry from a Quake III `statusResponse` datagram (`getstatus`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LanStatusEntry {
    /// Normalized server browser entry fields.
    pub(crate) server: LanServerEntry,
    /// Echoed `challenge` token, if present in the info string.
    pub(crate) challenge: Option<String>,
    /// Connected player score/ping/name rows.
    pub(crate) players: Vec<ParsedPlayerStatus>,
}

/// Parse an authentic Quake III `\xff\xff\xff\xffinfoResponse\n\key\val...` datagram
/// into a [`LanServerEntry`].
///
/// Returns `None` if the 4-byte OOB header is missing, the header line is not
/// `infoResponse`, or the trailing info string contains no valid key/value pairs.
#[must_use]
pub(crate) fn parse_info_response_packet(
    packet: &[u8],
    from: SocketAddr,
    ping_ms: u32,
) -> Option<LanServerEntry> {
    if !packet.starts_with(&OOB_HEADER) {
        return None;
    }
    let parsed = parse_info_response(packet)?;
    Some(lan_entry_from_parsed(&parsed, from, ping_ms))
}

/// Parse an authentic Quake III `\xff\xff\xff\xffstatusResponse\n\key\val...\n...`
/// datagram into a [`LanStatusEntry`].
#[must_use]
pub(crate) fn parse_status_response_packet(
    packet: &[u8],
    from: SocketAddr,
    ping_ms: u32,
) -> Option<LanStatusEntry> {
    if !packet.starts_with(&OOB_HEADER) {
        return None;
    }
    let parsed = parse_status_response(packet)?;
    let challenge = parsed.info_value("challenge").map(ToOwned::to_owned);
    let server = lan_entry_from_parsed(&parsed, from, ping_ms);
    Some(LanStatusEntry {
        server,
        challenge,
        players: parsed.players,
    })
}

/// Default loopback LAN scan targets covering Quake III ports `27960..27964`.
#[must_use]
pub(crate) fn default_localhost_lan_targets() -> Vec<SocketAddr> {
    (0..NUM_SERVER_PORTS)
        .map(|offset| {
            SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::LOCALHOST,
                SERVER_PORT.wrapping_add(offset),
            ))
        })
        .collect()
}

/// Default IPv4 broadcast LAN scan targets covering Quake III ports `27960..27964`.
#[must_use]
pub(crate) fn default_broadcast_lan_targets() -> Vec<SocketAddr> {
    (0..NUM_SERVER_PORTS)
        .map(|offset| {
            SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::BROADCAST,
                SERVER_PORT.wrapping_add(offset),
            ))
        })
        .collect()
}

#[derive(Clone, Debug)]
struct PendingLanProbe {
    target: SocketAddr,
    challenge: String,
    sent_at: Instant,
    is_broadcast: bool,
}

/// Scan `targets` over non-blocking UDP with out-of-band `getinfo <challenge>` probes,
/// validate each responder's echoed `challenge`, and return all discovered
/// [`LanServerEntry`] records within `timeout_ms` milliseconds.
///
/// # Errors
///
/// Returns an [`io::Error`] if binding or configuring the local UDP scanner socket fails.
pub(crate) fn scan_lan_servers(
    targets: &[SocketAddr],
    timeout_ms: u64,
) -> Result<Vec<LanServerEntry>, io::Error> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }

    let (sock_v4, sock_v6) = bind_lan_scanner_sockets(targets)?;
    let (probes, has_broadcast) = send_lan_probes(targets, sock_v4.as_ref(), sock_v6.as_ref());
    if probes.is_empty() {
        return Ok(Vec::new());
    }

    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let mut recv_buf = vec![0_u8; MAX_MSGLEN];
    let mut discovered = Vec::new();
    let mut responded_addrs = HashSet::new();

    while Instant::now() < deadline {
        if let Some(sock) = sock_v4.as_ref() {
            drain_lan_socket(
                sock,
                &mut recv_buf,
                &probes,
                &mut responded_addrs,
                &mut discovered,
            );
        }
        if let Some(sock) = sock_v6.as_ref() {
            drain_lan_socket(
                sock,
                &mut recv_buf,
                &probes,
                &mut responded_addrs,
                &mut discovered,
            );
        }
        if !has_broadcast && discovered.len() >= probes.len() {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        thread::sleep(remaining.min(Duration::from_millis(LAN_POLL_SLEEP_MS)));
    }

    Ok(discovered)
}

fn bind_lan_scanner_sockets(
    targets: &[SocketAddr],
) -> Result<(Option<UdpSocket>, Option<UdpSocket>), io::Error> {
    let sock_v4 = if targets.iter().any(SocketAddr::is_ipv4) {
        let sock = UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))?;
        sock.set_nonblocking(true)?;
        if targets.iter().any(|addr| is_ipv4_broadcast(*addr)) {
            sock.set_broadcast(true)?;
        }
        Some(sock)
    } else {
        None
    };

    let sock_v6 = if targets.iter().any(SocketAddr::is_ipv6) {
        let sock = UdpSocket::bind(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::UNSPECIFIED,
            0,
            0,
            0,
        )))?;
        sock.set_nonblocking(true)?;
        Some(sock)
    } else {
        None
    };

    Ok((sock_v4, sock_v6))
}

fn send_lan_probes(
    targets: &[SocketAddr],
    sock_v4: Option<&UdpSocket>,
    sock_v6: Option<&UdpSocket>,
) -> (Vec<PendingLanProbe>, bool) {
    let mut probes = Vec::with_capacity(targets.len());
    let mut unique_targets = HashSet::with_capacity(targets.len());
    let mut has_broadcast = false;

    for (idx, &target) in targets.iter().enumerate() {
        if !unique_targets.insert(target) {
            continue;
        }
        let challenge = format!("lan_{idx:02x}_{:04x}", target.port());
        let packet = build_getinfo_packet(&challenge);
        let send_res = match target {
            SocketAddr::V4(_) => sock_v4.map_or(Ok(0), |sock| sock.send_to(&packet, target)),
            SocketAddr::V6(_) => sock_v6.map_or(Ok(0), |sock| sock.send_to(&packet, target)),
        };
        if send_res.is_ok() {
            let is_broadcast = is_ipv4_broadcast(target);
            if is_broadcast {
                has_broadcast = true;
            }
            probes.push(PendingLanProbe {
                target,
                challenge,
                sent_at: Instant::now(),
                is_broadcast,
            });
        }
    }

    (probes, has_broadcast)
}

/// Build an original Quake III Arena 1.32b/c connectionless `getchallenge` datagram
/// (`\xff\xff\xff\xffgetchallenge`).
#[must_use]
pub(crate) fn build_legacy_getchallenge_packet() -> Vec<u8> {
    build_oob_packet("getchallenge")
}

/// Build an ioquake3 connectionless `getchallenge <nonce> Quake3Arena` datagram.
#[must_use]
pub(crate) fn build_ioq3_getchallenge_packet(client_challenge: i32) -> Vec<u8> {
    build_oob_packet(&format!(
        "getchallenge {client_challenge} {GAMENAME_FOR_MASTER}"
    ))
}

/// Build a Huffman-compressed `connect "<userinfo>"` OOB datagram starting
/// compression at byte offset [`CONNECT_HUFF_OFFSET`] (`12`), matching
/// `CL_CheckForResend` / `NET_OutOfBandData`.
#[must_use]
pub(crate) fn build_huffman_connect_packet(userinfo: &str) -> Vec<u8> {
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

/// Build an out-of-band `rcon <password> <command>` datagram matching
/// `CL_Rcon_f` (`code/client/cl_main.c`).
#[must_use]
pub(crate) fn build_rcon_packet(password: &str, command: &str) -> Vec<u8> {
    build_oob_packet(&format!("rcon {password} {command}"))
}

/// Single OOB wire-layout verification entry inside [`WireParityReport`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WireParityCheck {
    /// Short identifier of the OOB packet layout (`getchallenge`, `connect`, etc.).
    pub(crate) name: &'static str,
    /// Protocol versions verified by this check.
    pub(crate) protocol_scope: &'static str,
    /// Whether the layout passed byte-for-byte parity verification.
    pub(crate) passed: bool,
    /// Human-readable diagnostic summary.
    pub(crate) detail: String,
}

/// Aggregated OOB wire-layout parity verification report returned by
/// [`verify_oob_packet_layouts`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WireParityReport {
    /// Individual OOB layout checks in verification order.
    pub(crate) checks: Vec<WireParityCheck>,
}

impl WireParityReport {
    /// Whether every OOB wire-layout check passed.
    #[must_use]
    pub(crate) fn all_passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|check| check.passed)
    }

    /// Number of OOB layout checks that passed.
    #[must_use]
    pub(crate) fn passed_count(&self) -> usize {
        self.checks.iter().filter(|check| check.passed).count()
    }

    /// Return all failing checks (empty when [`Self::all_passed`] is true).
    #[must_use]
    pub(crate) fn failed_checks(&self) -> Vec<&WireParityCheck> {
        self.checks.iter().filter(|check| !check.passed).collect()
    }

    /// Look up a single check by its layout `name`.
    #[must_use]
    pub(crate) fn check_by_name(&self, name: &str) -> Option<&WireParityCheck> {
        self.checks.iter().find(|check| check.name == name)
    }
}

/// Verify exact Quake III Arena 1.32b/c (protocol 68) and ioquake3 (protocol 71)
/// out-of-band wire byte layouts for `getchallenge`, `challengeResponse`,
/// Huffman `connect` (offset 12), `connectResponse`, `getinfo`, `getstatus`, and `rcon`.
#[must_use]
pub(crate) fn verify_oob_packet_layouts() -> WireParityReport {
    let checks = vec![
        verify_getchallenge_layout(),
        verify_challenge_response_layout(),
        verify_huffman_connect_layout(),
        verify_connect_response_layout(),
        verify_getinfo_layout(),
        verify_getstatus_layout(),
        verify_rcon_layout(),
    ];
    WireParityReport { checks }
}

fn verify_getchallenge_layout() -> WireParityCheck {
    let legacy = build_legacy_getchallenge_packet();
    let modern = build_ioq3_getchallenge_packet(123_456);
    let legacy_ok = legacy == b"\xff\xff\xff\xffgetchallenge";
    let modern_ok = modern == b"\xff\xff\xff\xffgetchallenge 123456 Quake3Arena";
    let passed = legacy_ok && modern_ok;
    WireParityCheck {
        name: "getchallenge",
        protocol_scope: "68 & 71",
        passed,
        detail: format!(
            "legacy_len={}, modern_len={}, header_ok={passed}",
            legacy.len(),
            modern.len()
        ),
    }
}

fn verify_challenge_response_layout() -> WireParityCheck {
    let legacy_pkt = build_oob_packet("challengeResponse 991122");
    let modern_pkt = build_oob_packet("challengeResponse 991122 554433 71");
    let compat_pkt = build_oob_packet("challengeResponse 991122 554433 68");

    let legacy_neg = CrossPlayProtocol::negotiate_from_challenge_response(&legacy_pkt);
    let modern_neg = CrossPlayProtocol::negotiate_from_challenge_response(&modern_pkt);
    let compat_neg = CrossPlayProtocol::negotiate_from_challenge_response(&compat_pkt);

    let legacy_ok = legacy_neg
        == Some(ChallengeNegotiation {
            server_challenge: 991_122,
            client_challenge: None,
            protocol: CrossPlayProtocol::Quake3Legacy68,
        });
    let modern_ok = modern_neg
        == Some(ChallengeNegotiation {
            server_challenge: 991_122,
            client_challenge: Some(554_433),
            protocol: CrossPlayProtocol::Ioq3Modern71,
        });
    let compat_ok = compat_neg
        == Some(ChallengeNegotiation {
            server_challenge: 991_122,
            client_challenge: Some(554_433),
            protocol: CrossPlayProtocol::Quake3Legacy68,
        });
    let passed = legacy_ok && modern_ok && compat_ok;
    WireParityCheck {
        name: "challengeResponse",
        protocol_scope: "68 & 71",
        passed,
        detail: format!("legacy_1arg={legacy_ok}, compat_3arg={compat_ok}, modern_71={modern_ok}"),
    }
}

fn verify_huffman_connect_layout() -> WireParityCheck {
    let userinfo = ClientUserInfo::default();
    let info_68 = userinfo.format_connect_string(PROTOCOL_LEGACY_VERSION, 27961, 77_889);
    let info_71 = userinfo.format_connect_string(PROTOCOL_IOQ3_VERSION, 27962, 77_890);

    let pkt_68 = build_huffman_connect_packet(&info_68);
    let pkt_71 = build_huffman_connect_packet(&info_71);

    let ok_68 = verify_single_huffman_connect(&pkt_68, &info_68);
    let ok_71 = verify_single_huffman_connect(&pkt_71, &info_71);
    let passed = ok_68 && ok_71;
    WireParityCheck {
        name: "connect",
        protocol_scope: "68 & 71",
        passed,
        detail: format!(
            "huff_offset={CONNECT_HUFF_OFFSET}, p68_len={} (ok={ok_68}), p71_len={} (ok={ok_71})",
            pkt_68.len(),
            pkt_71.len()
        ),
    }
}

fn verify_single_huffman_connect(packet: &[u8], expected_userinfo: &str) -> bool {
    if packet.len() < CONNECT_HUFF_OFFSET + 2 {
        return false;
    }
    if !packet.starts_with(&OOB_HEADER) {
        return false;
    }
    if packet.get(4..CONNECT_HUFF_OFFSET) != Some(b"connect ".as_slice()) {
        return false;
    }
    if packet
        .get(CONNECT_HUFF_OFFSET)
        .copied()
        .is_none_or(|b| b >= LEGACY_HUFF_LENGTH_BYTE_LIMIT)
    {
        return false;
    }

    let mut scratch = vec![0_u8; MAX_MSGLEN];
    let copy_len = packet.len().min(scratch.len());
    scratch[..copy_len].copy_from_slice(&packet[..copy_len]);
    let decompressed_len = huff_decompress(&mut scratch, MAX_MSGLEN, CONNECT_HUFF_OFFSET, copy_len);
    scratch.truncate(decompressed_len.min(MAX_MSGLEN));

    let mut msg = Msg::from_bytes(&scratch);
    msg.begin_reading_oob();
    let _ = msg.read_long();
    let line = msg.read_string_line();

    let mut cmd = CmdSystem::new();
    cmd.tokenize_string(Some(line.as_bytes()));
    let verb = String::from_utf8_lossy(cmd.argv(0));
    let decoded_userinfo = String::from_utf8_lossy(cmd.argv(1));
    verb == "connect" && decoded_userinfo == expected_userinfo
}

fn verify_connect_response_layout() -> WireParityCheck {
    let legacy = build_oob_packet("connectResponse");
    let modern = build_oob_packet("connectResponse 991122");

    let legacy_tokens = tokenize_oob_line(&legacy);
    let modern_tokens = tokenize_oob_line(&modern);
    let legacy_ok = legacy_tokens.as_deref() == Some(["connectResponse".to_owned()].as_slice());
    let modern_ok = modern_tokens.as_deref()
        == Some(["connectResponse".to_owned(), "991122".to_owned()].as_slice());
    let passed = legacy_ok && modern_ok;
    WireParityCheck {
        name: "connectResponse",
        protocol_scope: "68 & 71",
        passed,
        detail: format!("legacy_bare={legacy_ok}, ioq3_echo={modern_ok}"),
    }
}

fn verify_getinfo_layout() -> WireParityCheck {
    let lan_pkt = build_lan_getinfo_packet();
    let probe_pkt = build_getinfo_packet("abc123");
    let sample_resp = build_oob_packet(
        "infoResponse\n\\challenge\\abc123\\protocol\\68\\hostname\\Q3A Test\\mapname\\q3dm1\\clients\\1\\sv_maxclients\\8\\gametype\\0\\pure\\1",
    );
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, SERVER_PORT));
    let decoded_entry = parse_info_response_packet(&sample_resp, addr, 12);
    let resp_ok = decoded_entry.as_ref().is_some_and(|entry| {
        entry.hostname == "Q3A Test"
            && entry.mapname == "q3dm1"
            && entry.protocol == PROTOCOL_LEGACY_VERSION
            && entry.clients == 1
            && entry.max_clients == 8
            && entry.pure
            && entry.ping_ms == 12
    });
    let req_ok =
        lan_pkt == b"\xff\xff\xff\xffgetinfo xxx" && probe_pkt == b"\xff\xff\xff\xffgetinfo abc123";
    let passed = req_ok && resp_ok;
    WireParityCheck {
        name: "getinfo",
        protocol_scope: "68 & 71",
        passed,
        detail: format!("request_ok={req_ok}, infoResponse_parse_ok={resp_ok}"),
    }
}

fn verify_getstatus_layout() -> WireParityCheck {
    let bare = build_getstatus_packet(None);
    let challenged = build_getstatus_packet(Some("st_42"));
    let sample_resp = build_oob_packet(
        "statusResponse\n\\sv_hostname\\Arena\\mapname\\q3dm17\\protocol\\71\\sv_maxclients\\16\\g_gametype\\0\\sv_pure\\1\\challenge\\st_42\n15 24 \"Sarge\"\n",
    );
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, SERVER_PORT));
    let decoded_status = parse_status_response_packet(&sample_resp, addr, 18);
    let resp_ok = decoded_status.as_ref().is_some_and(|status| {
        status.server.hostname == "Arena"
            && status.server.mapname == "q3dm17"
            && status.server.protocol == PROTOCOL_IOQ3_VERSION
            && status.server.clients == 1
            && status.server.pure
            && status.challenge.as_deref() == Some("st_42")
            && status.players.len() == 1
            && status.players[0].name == "Sarge"
            && status.players[0].score == 15
    });
    let req_ok =
        bare == b"\xff\xff\xff\xffgetstatus" && challenged == b"\xff\xff\xff\xffgetstatus st_42";
    let passed = req_ok && resp_ok;
    WireParityCheck {
        name: "getstatus",
        protocol_scope: "68 & 71",
        passed,
        detail: format!("request_ok={req_ok}, statusResponse_parse_ok={resp_ok}"),
    }
}

fn verify_rcon_layout() -> WireParityCheck {
    let pkt = build_rcon_packet("secretpw", "say \"hello arena\"");
    let exact_bytes = pkt == b"\xff\xff\xff\xffrcon secretpw say \"hello arena\"";
    let mut msg = Msg::from_bytes(&pkt);
    msg.begin_reading_oob();
    let header = msg.read_long();
    let line = msg.read_string_line();
    let preserved_quotes = header == -1 && line == "rcon secretpw say \"hello arena\"";
    let passed = exact_bytes && preserved_quotes;
    WireParityCheck {
        name: "rcon",
        protocol_scope: "68 & 71",
        passed,
        detail: format!("exact_bytes={exact_bytes}, quotes_preserved={preserved_quotes}"),
    }
}

fn build_oob_packet(body: &str) -> Vec<u8> {
    let bytes = body.as_bytes();
    let mut out = Vec::with_capacity(OOB_HEADER.len().saturating_add(bytes.len()));
    out.extend_from_slice(&OOB_HEADER);
    out.extend_from_slice(bytes);
    out
}

fn tokenize_oob_line(packet: &[u8]) -> Option<Vec<String>> {
    if !packet.starts_with(&OOB_HEADER) {
        return None;
    }
    let mut msg = Msg::from_bytes(packet);
    msg.begin_reading_oob();
    let _ = msg.read_long();
    let line = msg.read_string_line();
    let mut cmd = CmdSystem::new();
    cmd.tokenize_string(Some(line.trim_end_matches('\r').as_bytes()));
    let tokens = (0..cmd.argc())
        .map(|i| String::from_utf8_lossy(cmd.argv(i)).into_owned())
        .collect();
    Some(tokens)
}

fn drain_lan_socket(
    socket: &UdpSocket,
    recv_buf: &mut [u8],
    probes: &[PendingLanProbe],
    responded_addrs: &mut HashSet<SocketAddr>,
    discovered: &mut Vec<LanServerEntry>,
) {
    for _ in 0..MAX_LAN_RECV_PER_POLL {
        match socket.recv_from(recv_buf) {
            Ok((len, from)) => {
                if len == 0 || responded_addrs.contains(&from) {
                    continue;
                }
                let packet = &recv_buf[..len];
                if !packet.starts_with(&OOB_HEADER) {
                    continue;
                }
                let Some(parsed) = parse_info_response(packet) else {
                    continue;
                };
                let Some(echoed_challenge) = parsed.info_value("challenge") else {
                    continue;
                };
                let Some(matched_probe) = probes.iter().find(|probe| {
                    probe.challenge == echoed_challenge
                        && (probe.target == from
                            || (probe.is_broadcast && probe.target.port() == from.port()))
                }) else {
                    continue;
                };
                let ping_ms =
                    u32::try_from(matched_probe.sent_at.elapsed().as_millis()).unwrap_or(u32::MAX);
                if responded_addrs.insert(from) {
                    discovered.push(lan_entry_from_parsed(&parsed, from, ping_ms));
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
            Err(_) => {
                break;
            }
        }
    }
}

fn lan_entry_from_parsed(
    parsed: &ParsedServerStatus,
    from: SocketAddr,
    ping_ms: u32,
) -> LanServerEntry {
    let protocol = parsed
        .info_value("protocol")
        .and_then(|val| val.trim().parse::<i32>().ok())
        .unwrap_or(0);
    let pure = parsed
        .info_value("pure")
        .or_else(|| parsed.info_value("sv_pure"))
        .and_then(|val| val.trim().parse::<i32>().ok())
        .is_some_and(|val| val != 0);

    LanServerEntry {
        addr: from,
        hostname: parsed.hostname.clone(),
        mapname: parsed.mapname.clone(),
        clients: u32::try_from(parsed.clients).unwrap_or(u32::MAX),
        max_clients: u32::try_from(parsed.max_clients).unwrap_or(u32::MAX),
        gametype: parsed.gametype,
        protocol,
        pure,
        ping_ms,
    }
}

fn is_ipv4_broadcast(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V4(v4) => {
            let ip = *v4.ip();
            ip == Ipv4Addr::BROADCAST || ip.octets()[3] == 255
        }
        SocketAddr::V6(_) => false,
    }
}

fn info_value_str(info: &[u8], key: &[u8]) -> Option<String> {
    let value = info_value_for_key(info, key).ok()?;
    if value.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&value).into_owned())
}

fn parse_i32_tokens(input: &str) -> Vec<i32> {
    input
        .split_whitespace()
        .filter_map(|tok| tok.parse::<i32>().ok())
        .collect()
}

fn parse_string_tokens(input: &str) -> Vec<String> {
    input.split_whitespace().map(ToOwned::to_owned).collect()
}

fn parse_strict_i32(bytes: &[u8]) -> Option<i32> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<i32>().ok()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use ioq3_qcommon::master::{NUM_SERVER_PORTS, SERVER_PORT, parse_status_response};
    use ioq3_qcommon::msg::UserCmd;
    use ioq3_qcommon::net::MAX_MSGLEN;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::vfs::VirtualFs;
    use ioq3_server::dedicated::DedicatedServerRunner;
    use ioq3_server::sv_client::{ClientState, ProtocolCompat};
    use ioq3_server::sv_loopback::{LocalServer, LocalServerConfig, PureMode};

    use crate::net_client::{
        BindScope, ClientUserInfo, NetServerEvent, NetSessionState, OOB_HEADER,
        PROTOCOL_IOQ3_VERSION, PROTOCOL_LEGACY_VERSION, ProtocolMode, UdpClientSession,
        query_server_status,
    };

    use super::{
        ChallengeNegotiation, CpVerificationOutcome, CrossPlayProtocol, ProtocolCompatibility,
        PureCheckOutcome, PurePakList, PureServerVerifier, build_huffman_connect_packet,
        build_legacy_getchallenge_packet, build_oob_packet, default_broadcast_lan_targets,
        default_localhost_lan_targets, parse_info_response_packet, parse_status_response_packet,
        scan_lan_servers, verify_oob_packet_layouts,
    };

    fn recv_udp_with_timeout(sock: &UdpSocket, timeout_ms: u64) -> Option<(Vec<u8>, SocketAddr)> {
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

    fn spawn_q3dm1_dedicated(
        paks: &PakSet,
        hostname: &str,
        protocol: CrossPlayProtocol,
        pure_mode: PureMode,
    ) -> DedicatedServerRunner {
        let compat = match protocol {
            CrossPlayProtocol::Quake3Legacy68 => ProtocolCompat::Legacy,
            CrossPlayProtocol::Ioq3Modern71 => ProtocolCompat::Modern,
        };
        let config = LocalServerConfig {
            hostname: hostname.to_owned(),
            protocol: protocol.version(),
            protocol_compat: compat,
            pure_mode,
            max_clients: 8,
            ..LocalServerConfig::default()
        };
        let local =
            LocalServer::spawn_from_pak_set("q3dm1", paks, config).expect("spawn q3dm1 server");
        DedicatedServerRunner::bind_with_local_server(
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            local,
        )
        .expect("bind dedicated UDP server")
    }

    #[test]
    fn crossplay_protocol_properties_and_conversions() {
        let p68 = CrossPlayProtocol::Quake3Legacy68;
        assert_eq!(p68.version(), 68, "legacy Q3A protocol version is 68");
        assert!(p68.uses_xor_scramble(), "protocol 68 uses XOR scrambling");
        assert!(
            !p68.uses_packet_checksum(),
            "protocol 68 does not use NetChan packet checksums"
        );
        assert_eq!(
            CrossPlayProtocol::from_version(68),
            Some(p68),
            "version 68 maps to Quake3Legacy68"
        );
        assert_eq!(
            p68.to_protocol_mode(),
            ProtocolMode::Legacy68,
            "converts to ProtocolMode::Legacy68"
        );
        assert_eq!(
            CrossPlayProtocol::from_protocol_mode(ProtocolMode::Legacy68),
            p68,
            "converts from ProtocolMode::Legacy68"
        );
        assert!(
            p68.wire_name().contains("68"),
            "legacy wire_name includes 68"
        );

        let p71 = CrossPlayProtocol::Ioq3Modern71;
        assert_eq!(p71.version(), 71, "modern ioquake3 protocol version is 71");
        assert!(
            !p71.uses_xor_scramble(),
            "protocol 71 omits legacy XOR scrambling"
        );
        assert!(
            p71.uses_packet_checksum(),
            "protocol 71 uses per-packet NetChan checksums"
        );
        assert_eq!(
            CrossPlayProtocol::from_version(71),
            Some(p71),
            "version 71 maps to Ioq3Modern71"
        );
        assert_eq!(
            CrossPlayProtocol::from_version(67),
            None,
            "unsupported demo protocol 67 returns None"
        );
        assert_eq!(
            p71.to_protocol_mode(),
            ProtocolMode::Ioq3,
            "converts to ProtocolMode::Ioq3"
        );
        assert_eq!(
            CrossPlayProtocol::from_protocol_mode(ProtocolMode::Ioq3),
            p71,
            "converts from ProtocolMode::Ioq3"
        );
    }

    #[test]
    fn challenge_response_negotiation_and_compatibility_diagnostics() {
        let p68 = CrossPlayProtocol::Quake3Legacy68;
        let raw_legacy = build_oob_packet("challengeResponse 424242");
        assert_eq!(
            CrossPlayProtocol::negotiate_from_challenge_response(&raw_legacy),
            Some(ChallengeNegotiation {
                server_challenge: 424_242,
                client_challenge: None,
                protocol: CrossPlayProtocol::Quake3Legacy68,
            }),
            "1.32b/c 1-argument challengeResponse negotiates protocol 68"
        );

        let raw_ioq3 = build_oob_packet("challengeResponse 424242 98765 71");
        assert_eq!(
            CrossPlayProtocol::negotiate_from_challenge_response(&raw_ioq3),
            Some(ChallengeNegotiation {
                server_challenge: 424_242,
                client_challenge: Some(98_765),
                protocol: CrossPlayProtocol::Ioq3Modern71,
            }),
            "ioquake3 3-argument challengeResponse negotiates protocol 71"
        );

        assert_eq!(
            CrossPlayProtocol::negotiate_from_challenge_response(b"challengeResponse 1"),
            None,
            "packet without OOB header must be rejected"
        );
        assert_eq!(
            CrossPlayProtocol::diagnose_compatibility(p68, 68),
            ProtocolCompatibility::Compatible(p68),
            "matching protocol 68 is compatible"
        );
        assert!(
            matches!(
                CrossPlayProtocol::diagnose_compatibility(p68, 71),
                ProtocolCompatibility::Mismatch {
                    client: CrossPlayProtocol::Quake3Legacy68,
                    server_protocol: 71,
                    ..
                }
            ),
            "client 68 vs server 71 diagnoses Mismatch"
        );
    }

    #[test]
    fn pure_pak_list_parse_systeminfo_and_cp_command_formatting() {
        let sysinfo = concat!(
            "\\sv_pure\\1",
            "\\sv_serverid\\42",
            "\\sv_paks\\-101 202 -303 404",
            "\\sv_pakNames\\pak8 pak7 pak1 pak0",
            "\\sv_referencedPaks\\-101 404",
            "\\sv_referencedPakNames\\baseq3/pak8 baseq3/pak0"
        );
        let parsed = PurePakList::parse_systeminfo_paks(sysinfo);
        assert!(parsed.pure_enabled, "sv_pure 1 enables pure mode");
        assert_eq!(parsed.server_id, 42, "sv_serverid parsed");
        assert_eq!(
            parsed.pak_checksums,
            vec![-101, 202, -303, 404],
            "sv_paks parsed in order"
        );
        assert_eq!(
            parsed.pak_names,
            vec!["pak8", "pak7", "pak1", "pak0"],
            "sv_pakNames parsed in order"
        );
        assert_eq!(
            parsed.referenced_pak_checksums,
            vec![-101, 404],
            "sv_referencedPaks parsed"
        );
        assert_eq!(
            parsed.referenced_pak_names,
            vec!["baseq3/pak8", "baseq3/pak0"],
            "sv_referencedPakNames parsed"
        );

        assert_eq!(
            parsed.verify_client_against_server(&[-101, 404, 999]),
            PureCheckOutcome::PureOk,
            "client having all referenced paks passes PureOk"
        );
        assert_eq!(
            parsed.verify_client_against_server(&[-101]),
            PureCheckOutcome::UnpureMissingPaks(vec![404]),
            "missing referenced pak 404 reported in UnpureMissingPaks"
        );

        let cp_cmd = parsed.format_cp_client_command(&[-101, 404, -101, 999_999]);
        let expected_xor = compute_cp_xor_tail(0, &[-101, 404]);
        assert_eq!(
            cp_cmd,
            format!("cp 42 -101 -101 @ -101 404 {expected_xor}"),
            "cp command filters non-server paks, deduplicates, and computes XOR tail"
        );

        let verifier = PureServerVerifier {
            min_server_id: 42,
            checksum_feed: 0,
            expected_cgame_checksum: -101,
            expected_ui_checksum: -101,
            allowed_pure_checksums: &parsed.pak_checksums,
        };
        assert_eq!(
            verifier.verify_cp_command(&cp_cmd),
            CpVerificationOutcome::Authentic,
            "formatted cp command passes server SV_VerifyPaks_f verification"
        );

        let unpure_sysinfo = "\\sv_pure\\0\\sv_serverid\\7\\sv_paks\\111 222";
        let unpure = PurePakList::parse_systeminfo_paks(unpure_sysinfo);
        assert_eq!(
            unpure.verify_client_against_server(&[]),
            PureCheckOutcome::PureDisabled,
            "sv_pure 0 returns PureDisabled even with no client paks"
        );
    }

    fn compute_cp_xor_tail(feed: i32, paks: &[i32]) -> i32 {
        let mut acc = feed;
        for &cs in paks {
            acc ^= cs;
        }
        acc ^ i32::try_from(paks.len()).unwrap_or(0)
    }

    #[test]
    fn pure_cp_command_rejects_duplicates_wrong_cgame_and_bad_xor() {
        let verifier = PureServerVerifier {
            min_server_id: 10,
            checksum_feed: 0x1357_2468,
            expected_cgame_checksum: 1001,
            expected_ui_checksum: 1002,
            allowed_pure_checksums: &[1001, 1002, 1003],
        };
        let paks = PurePakList {
            server_id: 10,
            pak_checksums: vec![1001, 1002, 1003],
            pak_names: vec!["pak8".to_owned(), "pak7".to_owned(), "pak0".to_owned()],
            pure_enabled: true,
            referenced_pak_checksums: Vec::new(),
            referenced_pak_names: Vec::new(),
        };

        let valid_cp = paks.format_cp_client_command_with_feed(
            1001,
            1002,
            &[1001, 1003],
            verifier.checksum_feed,
        );
        assert_eq!(
            verifier.verify_cp_command(&valid_cp),
            CpVerificationOutcome::Authentic,
            "valid seeded cp command passes"
        );

        let outdated_cp = format!(
            "cp 9 1001 1002 @ 1001 {}",
            compute_cp_xor_tail(verifier.checksum_feed, &[1001])
        );
        assert_eq!(
            verifier.verify_cp_command(&outdated_cp),
            CpVerificationOutcome::OutdatedServerId,
            "older serverId returns OutdatedServerId per bug #475"
        );

        let dup_cp = format!(
            "cp 10 1001 1002 @ 1001 1001 {}",
            compute_cp_xor_tail(verifier.checksum_feed, &[1001, 1001])
        );
        assert_eq!(
            verifier.verify_cp_command(&dup_cp),
            CpVerificationOutcome::UnpureRejected,
            "duplicate pak checksums in cp must be rejected"
        );

        let wrong_cgame_cp = format!(
            "cp 10 9999 1002 @ 1001 {}",
            compute_cp_xor_tail(verifier.checksum_feed, &[1001])
        );
        assert_eq!(
            verifier.verify_cp_command(&wrong_cgame_cp),
            CpVerificationOutcome::UnpureRejected,
            "mismatched cgame checksum must be rejected"
        );

        let unlisted_pak_cp = format!(
            "cp 10 1001 1002 @ 1001 7777 {}",
            compute_cp_xor_tail(verifier.checksum_feed, &[1001, 7777])
        );
        assert_eq!(
            verifier.verify_cp_command(&unlisted_pak_cp),
            CpVerificationOutcome::UnpureRejected,
            "unlisted client pak checksum must be rejected"
        );

        let bad_xor_cp = "cp 10 1001 1002 @ 1001 12345";
        assert_eq!(
            verifier.verify_cp_command(bad_xor_cp),
            CpVerificationOutcome::UnpureRejected,
            "corrupted XOR tail must be rejected"
        );
    }

    fn touch_core_q3a_assets(vfs: &mut VirtualFs) {
        for asset in ["vm/cgame.qvm", "vm/ui.qvm", "maps/q3dm1.bsp"] {
            let handle = vfs
                .fopen_read(asset)
                .unwrap_or_else(|err| panic!("open {asset} from real baseq3 paks: {err}"));
            vfs.fclose(handle).expect("close real baseq3 asset handle");
        }
    }

    #[test]
    fn real_q3a_baseq3_sv_pure_pak0_through_pak8_md4_and_cp_verification() {
        let baseq3_dir = Path::new(DEFAULT_BASEDIR);
        if !baseq3_dir.is_dir() {
            return;
        }
        let Some(q3a_root) = baseq3_dir.parent() else {
            return;
        };

        let checksum_feed = 0x2468_ace0_i32;
        let mut server_vfs = VirtualFs::startup_with_feed(q3a_root, None, "baseq3", checksum_feed)
            .expect("startup server VirtualFs on real baseq3");

        for idx in 0..=8 {
            let expected_name = format!("pak{idx}");
            let pak = server_vfs
                .paks()
                .into_iter()
                .find(|desc| desc.pak_basename.eq_ignore_ascii_case(&expected_name))
                .unwrap_or_else(|| panic!("expected {expected_name}.pk3 in {DEFAULT_BASEDIR}"));
            assert_ne!(
                pak.checksum, 0,
                "{expected_name}.pk3 must have non-zero MD4 checksum"
            );
            assert_ne!(
                pak.pure_checksum, pak.checksum,
                "{expected_name}.pk3 pure_checksum must incorporate checksum_feed"
            );
        }

        touch_core_q3a_assets(&mut server_vfs);
        let sysinfo = format!(
            "\\sv_pure\\1\\sv_serverid\\17\\sv_paks\\{}\\sv_pakNames\\{}\\sv_referencedPaks\\{}\\sv_referencedPakNames\\{}",
            server_vfs.loaded_pak_checksums(),
            server_vfs.loaded_pak_names(),
            server_vfs.referenced_pak_checksums(),
            server_vfs.referenced_pak_names(),
        );
        let pure_list = PurePakList::parse_systeminfo_paks(&sysinfo);
        assert!(pure_list.pure_enabled, "real sysinfo has sv_pure 1");
        assert_eq!(pure_list.server_id, 17, "real sysinfo has sv_serverid 17");
        assert!(
            pure_list.pak_checksums.len() >= 9 && !pure_list.referenced_pak_checksums.is_empty(),
            "real baseq3 must expose pak0..pak8 and referenced paks"
        );

        let all_regular: Vec<i32> = server_vfs.paks().iter().map(|p| p.checksum).collect();
        assert_eq!(
            pure_list.verify_client_against_server(&all_regular),
            PureCheckOutcome::PureOk,
            "matching client baseq3 paks pass PureOk"
        );
        let missing_ref = pure_list.referenced_pak_checksums[0];
        let incomplete: Vec<i32> = all_regular
            .into_iter()
            .filter(|&cs| cs != missing_ref)
            .collect();
        assert_eq!(
            pure_list.verify_client_against_server(&incomplete),
            PureCheckOutcome::UnpureMissingPaks(vec![missing_ref]),
            "client missing a referenced baseq3 pak must fail with UnpureMissingPaks"
        );

        let mut client_vfs = VirtualFs::startup_with_feed(q3a_root, None, "baseq3", checksum_feed)
            .expect("startup client VirtualFs");
        client_vfs.set_pure_server_paks(&pure_list.pak_checksums, &pure_list.pak_names);
        touch_core_q3a_assets(&mut client_vfs);

        let cp_cmd = pure_list.format_cp_from_vfs(&client_vfs);
        let server_pure: Vec<i32> = server_vfs.paks().iter().map(|p| p.pure_checksum).collect();
        let verifier = PureServerVerifier {
            min_server_id: 17,
            checksum_feed,
            expected_cgame_checksum: server_vfs
                .file_is_in_pak("vm/cgame.qvm")
                .expect("server cgame pure checksum"),
            expected_ui_checksum: server_vfs
                .file_is_in_pak("vm/ui.qvm")
                .expect("server ui pure checksum"),
            allowed_pure_checksums: &server_pure,
        };
        assert_eq!(
            verifier.verify_cp_command(&cp_cmd),
            CpVerificationOutcome::Authentic,
            "real baseq3 VirtualFs cp command must pass authentic SV_VerifyPaks_f check: {cp_cmd}"
        );
    }

    #[test]
    fn verify_oob_packet_layouts_passes_all_seven_q3a_and_ioq3_checks() {
        let report = verify_oob_packet_layouts();
        assert!(
            report.all_passed(),
            "all OOB wire-parity checks must pass; failures: {:?}",
            report.failed_checks()
        );
        assert_eq!(
            report.passed_count(),
            7,
            "all 7 required OOB packet layouts verified"
        );
        for required in [
            "getchallenge",
            "challengeResponse",
            "connect",
            "connectResponse",
            "getinfo",
            "getstatus",
            "rcon",
        ] {
            let check = report
                .check_by_name(required)
                .unwrap_or_else(|| panic!("missing WireParityCheck for {required}"));
            assert!(check.passed, "check {required} failed: {}", check.detail);
        }
    }

    #[test]
    fn parse_info_response_and_status_response_packets_and_lan_target_defaults() {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 27960));
        let info_pkt = build_oob_packet(
            "infoResponse\n\\challenge\\ch99\\protocol\\68\\hostname\\^1Rocket Arena\\mapname\\q3dm1\\clients\\3\\sv_maxclients\\12\\gametype\\0\\pure\\1",
        );
        let entry =
            parse_info_response_packet(&info_pkt, addr, 9).expect("valid infoResponse parses");
        assert_eq!(entry.addr, addr, "addr preserved");
        assert_eq!(entry.hostname, "^1Rocket Arena", "hostname preserved");
        assert_eq!(entry.mapname, "q3dm1", "mapname preserved");
        assert_eq!(entry.clients, 3, "clients parsed");
        assert_eq!(entry.max_clients, 12, "max_clients parsed");
        assert_eq!(entry.gametype, 0, "gametype parsed");
        assert_eq!(entry.protocol, 68, "protocol 68 parsed");
        assert!(entry.pure, "pure 1 parsed as true");
        assert_eq!(entry.ping_ms, 9, "ping_ms preserved");

        assert!(
            parse_info_response_packet(b"infoResponse\n\\hostname\\NoOob", addr, 1).is_none(),
            "missing 0xffffffff OOB header must be rejected"
        );

        let status_pkt = build_oob_packet(
            "statusResponse\n\\sv_hostname\\ioq3 Modern\\mapname\\q3dm17\\protocol\\71\\sv_maxclients\\8\\g_gametype\\3\\sv_pure\\0\\challenge\\st7\n20 15 \"Ranger\"\n12 22 \"Visor\"\n",
        );
        let status =
            parse_status_response_packet(&status_pkt, addr, 14).expect("valid statusResponse");
        assert_eq!(
            status.server.hostname, "ioq3 Modern",
            "status hostname parsed"
        );
        assert_eq!(status.server.protocol, 71, "status protocol 71 parsed");
        assert!(!status.server.pure, "sv_pure 0 parsed as false");
        assert_eq!(status.server.clients, 2, "status client count matches rows");
        assert_eq!(status.players.len(), 2, "two player rows parsed");
        assert_eq!(status.players[0].name, "Ranger", "first player name");
        assert_eq!(status.players[1].name, "Visor", "second player name");

        let localhost_targets = default_localhost_lan_targets();
        let broadcast_targets = default_broadcast_lan_targets();
        assert_eq!(
            localhost_targets.len(),
            usize::from(NUM_SERVER_PORTS),
            "4 localhost LAN ports"
        );
        assert_eq!(
            localhost_targets[0].port(),
            SERVER_PORT,
            "starts at PORT_SERVER (27960)"
        );
        assert_eq!(
            broadcast_targets[0],
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, SERVER_PORT)),
            "broadcast starts at 255.255.255.255:27960"
        );
    }

    #[test]
    fn scan_lan_servers_rejects_spoofed_challenge_and_handles_empty_targets() {
        let empty = scan_lan_servers(&[], 50).expect("empty target scan succeeds");
        assert!(empty.is_empty(), "empty targets produce empty result");

        let spoof_sock = UdpSocket::bind("127.0.0.1:0").expect("bind spoof responder");
        let spoof_addr = spoof_sock.local_addr().expect("spoof addr");
        let good_sock = UdpSocket::bind("127.0.0.1:0").expect("bind good responder");
        let good_addr = good_sock.local_addr().expect("good addr");

        let stop = AtomicBool::new(false);
        let discovered = thread::scope(|scope| {
            let stop_ref = &stop;
            let spoof_handle = scope.spawn(move || {
                while !stop_ref.load(Ordering::Relaxed) {
                    if let Some((_pkt, from)) = recv_udp_with_timeout(&spoof_sock, 20) {
                        let fake = build_oob_packet(
                            "infoResponse\n\\challenge\\WRONG_TOKEN\\protocol\\68\\hostname\\Spoofed\\mapname\\q3dm1\\clients\\0\\sv_maxclients\\8\\gametype\\0\\pure\\0",
                        );
                        let _ = spoof_sock.send_to(&fake, from);
                    }
                }
            });
            let good_handle = scope.spawn(move || {
                while !stop_ref.load(Ordering::Relaxed) {
                    if let Some((pkt, from)) = recv_udp_with_timeout(&good_sock, 20) {
                        let text = String::from_utf8_lossy(&pkt[4..]);
                        if let Some(challenge) = text.strip_prefix("getinfo ") {
                            let reply = build_oob_packet(&format!(
                                "infoResponse\n\\challenge\\{challenge}\\protocol\\71\\hostname\\LegitLAN\\mapname\\q3dm7\\clients\\2\\sv_maxclients\\10\\gametype\\0\\pure\\1"
                            ));
                            let _ = good_sock.send_to(&reply, from);
                        }
                    }
                }
            });

            let found = scan_lan_servers(&[spoof_addr, good_addr], 300).expect("LAN scan succeeds");
            stop_ref.store(true, Ordering::Relaxed);
            spoof_handle.join().expect("spoof responder joined");
            good_handle.join().expect("good responder joined");
            found
        });

        assert_eq!(
            discovered.len(),
            1,
            "spoofed challenge must be rejected while valid responder is accepted"
        );
        assert_eq!(discovered[0].addr, good_addr, "matched good responder addr");
        assert_eq!(discovered[0].hostname, "LegitLAN", "matched good hostname");
        assert_eq!(discovered[0].protocol, 71, "matched protocol 71");
        assert_eq!(discovered[0].clients, 2, "matched client count");
    }

    #[test]
    fn live_udp_scan_lan_servers_discovers_running_dedicated_servers_proto_68_and_71() {
        let Ok(paks) = PakSet::open(Path::new(DEFAULT_BASEDIR)) else {
            return;
        };

        let mut srv_68 = spawn_q3dm1_dedicated(
            &paks,
            "Q3A Legacy 1.32c LAN",
            CrossPlayProtocol::Quake3Legacy68,
            PureMode::Enabled,
        );
        let mut srv_71 = spawn_q3dm1_dedicated(
            &paks,
            "ioq3 Modern 71 LAN",
            CrossPlayProtocol::Ioq3Modern71,
            PureMode::Disabled,
        );
        let silent_sock = UdpSocket::bind("127.0.0.1:0").expect("bind silent port");

        let addr_68 = srv_68.local_addr().expect("srv_68 addr");
        let addr_71 = srv_71.local_addr().expect("srv_71 addr");
        let silent_addr = silent_sock.local_addr().expect("silent addr");

        let stop = AtomicBool::new(false);
        let entries = thread::scope(|scope| {
            let stop_ref = &stop;
            let server_thread = scope.spawn(move || {
                let mut now_ms = 1_000_i32;
                while !stop_ref.load(Ordering::Relaxed) {
                    now_ms += 50;
                    let _ = srv_68.poll_and_step(now_ms, 50);
                    let _ = srv_71.poll_and_step(now_ms, 50);
                    thread::sleep(Duration::from_millis(5));
                }
            });

            let found =
                scan_lan_servers(&[addr_68, addr_71, silent_addr], 1_000).expect("scan live LAN");
            stop_ref.store(true, Ordering::Relaxed);
            server_thread.join().expect("server thread exited cleanly");
            found
        });

        assert_eq!(
            entries.len(),
            2,
            "both live ioq3ded instances (proto 68 and 71) must be discovered, got {entries:?}"
        );
        let e68 = entries
            .iter()
            .find(|e| e.addr == addr_68)
            .expect("discovered protocol 68 server");
        assert_eq!(e68.hostname, "Q3A Legacy 1.32c LAN", "proto 68 hostname");
        assert_eq!(e68.mapname, "q3dm1", "proto 68 mapname");
        assert_eq!(e68.protocol, PROTOCOL_LEGACY_VERSION, "proto 68 version");
        assert_eq!(e68.clients, 0, "proto 68 initial clients");
        assert_eq!(e68.max_clients, 8, "proto 68 max_clients");
        assert!(e68.pure, "proto 68 pure enabled");

        let e71 = entries
            .iter()
            .find(|e| e.addr == addr_71)
            .expect("discovered protocol 71 server");
        assert_eq!(e71.hostname, "ioq3 Modern 71 LAN", "proto 71 hostname");
        assert_eq!(e71.mapname, "q3dm1", "proto 71 mapname");
        assert_eq!(e71.protocol, PROTOCOL_IOQ3_VERSION, "proto 71 version");
        assert_eq!(e71.clients, 0, "proto 71 initial clients");
        assert_eq!(e71.max_clients, 8, "proto 71 max_clients");
        assert!(!e71.pure, "proto 71 pure disabled");
    }

    #[derive(Default)]
    struct ClientProgress {
        got_gamestate: bool,
        snapshots: u32,
    }

    fn step_client_in_match(
        client: &mut UdpClientSession,
        progress: &mut ClientProgress,
        now_ms: i32,
        forward_move: i8,
        right_move: i8,
        label: &str,
    ) {
        for ev in client.poll(now_ms) {
            match ev {
                NetServerEvent::GamestateReceived { .. } => progress.got_gamestate = true,
                NetServerEvent::SnapshotPacket { .. } => progress.snapshots += 1,
                NetServerEvent::Disconnected(reason) => {
                    panic!("{label} disconnected unexpectedly: {reason}");
                }
                _ => {}
            }
        }
        if client.state() == NetSessionState::Active {
            let cmd = UserCmd {
                server_time: now_ms,
                forward_move,
                right_move,
                ..UserCmd::default()
            };
            let sid = client.server_id();
            let ack = client.incoming_sequence();
            let rel = client.server_command_sequence();
            client
                .send_usercmds(sid, ack, rel, &[cmd], &[])
                .expect("send CLC_MOVE");
        }
    }

    fn query_live_status_and_lan(
        server: &mut DedicatedServerRunner,
        server_addr: SocketAddr,
        start_ms: i32,
    ) -> (String, Vec<super::LanServerEntry>, i32) {
        let stop = AtomicBool::new(false);
        thread::scope(|scope| {
            let stop_ref = &stop;
            let mut tick_ms = start_ms;
            let pump = scope.spawn(move || {
                while !stop_ref.load(Ordering::Relaxed) {
                    tick_ms += 50;
                    let _ = server.poll_and_step(tick_ms, 50);
                    thread::sleep(Duration::from_millis(5));
                }
                tick_ms
            });

            let status_text =
                query_server_status(server_addr, 1_000).expect("live getstatus with 2 players");
            let scanned =
                scan_lan_servers(&[server_addr], 1_000).expect("live LAN scan with 2 players");
            stop_ref.store(true, Ordering::Relaxed);
            let final_ms = pump.join().expect("pump thread finished");
            (status_text, scanned, final_ms)
        })
    }

    fn assert_dual_status_and_lan(
        status_body: &str,
        lan_entries: &[super::LanServerEntry],
        expected_proto: i32,
    ) {
        let full_status_wire = build_oob_packet(&format!("statusResponse\n{status_body}"));
        let parsed_status =
            parse_status_response(&full_status_wire).expect("parse live statusResponse");
        assert_eq!(
            parsed_status.players.len(),
            2,
            "getstatus must report 2 active players on proto {expected_proto}"
        );
        let names: Vec<&str> = parsed_status
            .players
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(
            names.contains(&"RangerP1") && names.contains(&"VisorP2"),
            "getstatus must list both connected player names, got {names:?}"
        );
        assert_eq!(
            lan_entries.first().map(|e| e.clients),
            Some(2),
            "LAN getinfo reports 2 connected clients"
        );
    }

    fn run_dual_client_crossplay_for_protocol(paks: &PakSet, protocol: CrossPlayProtocol) {
        let expected_proto = protocol.version();
        let hostname = format!("DualClient Arena P{expected_proto}");
        let mut server = spawn_q3dm1_dedicated(paks, &hostname, protocol, PureMode::Disabled);
        let server_addr = server.local_addr().expect("dedicated server addr");

        let mut client_a = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "RangerP1".to_owned(),
                model: "sarge".to_owned(),
                ..ClientUserInfo::default()
            },
            BindScope::LoopbackOnly,
            2_000,
        )
        .expect("connect client A");
        let mut client_b = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "VisorP2".to_owned(),
                model: "visor".to_owned(),
                ..ClientUserInfo::default()
            },
            BindScope::LoopbackOnly,
            2_000,
        )
        .expect("connect client B");

        let mut prog_a = ClientProgress::default();
        let mut prog_b = ClientProgress::default();
        let mut now_ms = 2_000_i32;

        for _ in 0..100 {
            now_ms += 50;
            let _ = server.poll_and_step(now_ms, 50);
            thread::sleep(Duration::from_millis(2));
            step_client_in_match(&mut client_a, &mut prog_a, now_ms, 127, 0, "client A");
            step_client_in_match(&mut client_b, &mut prog_b, now_ms, 0, -127, "client B");
            if prog_a.got_gamestate
                && prog_b.got_gamestate
                && prog_a.snapshots >= 2
                && prog_b.snapshots >= 2
            {
                break;
            }
        }

        assert!(
            prog_a.got_gamestate && prog_b.got_gamestate,
            "both clients must receive SVC_GAMESTATE on proto {expected_proto}"
        );
        assert!(
            prog_a.snapshots >= 2 && prog_b.snapshots >= 2,
            "both clients must receive live delta snapshots on proto {expected_proto}"
        );
        assert_eq!(
            CrossPlayProtocol::from_protocol_mode(client_a.protocol_mode()),
            protocol,
            "client A negotiated expected protocol"
        );
        assert_eq!(
            CrossPlayProtocol::from_protocol_mode(client_b.protocol_mode()),
            protocol,
            "client B negotiated expected protocol"
        );
        assert_ne!(
            client_a.client_num(),
            client_b.client_num(),
            "simultaneous clients must receive distinct slot numbers"
        );
        assert_eq!(
            server.server().connected_client_count(),
            2,
            "server must track 2 connected clients"
        );

        let (status_body, lan_entries, updated_ms) =
            query_live_status_and_lan(&mut server, server_addr, now_ms);
        now_ms = updated_ms;
        assert_dual_status_and_lan(&status_body, &lan_entries, expected_proto);

        client_a.disconnect();
        client_b.disconnect();
        for _ in 0..10 {
            now_ms += 50;
            let _ = server.poll_and_step(now_ms, 50);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            server.server().connected_client_count(),
            0,
            "both clients must disconnect cleanly on proto {expected_proto}"
        );
    }

    #[test]
    fn live_udp_two_clients_simultaneous_crossplay_proto_68_and_71() {
        let Ok(paks) = PakSet::open(Path::new(DEFAULT_BASEDIR)) else {
            return;
        };
        for protocol in [
            CrossPlayProtocol::Quake3Legacy68,
            CrossPlayProtocol::Ioq3Modern71,
        ] {
            run_dual_client_crossplay_for_protocol(&paks, protocol);
        }
    }

    fn wait_for_raw_connect_and_gamestate(
        legacy_sock: &UdpSocket,
        server: &mut DedicatedServerRunner,
        now_ms: &mut i32,
    ) -> (bool, bool) {
        let mut got_connect_response = false;
        let mut got_netchan_gamestate = false;
        for _ in 0..8 {
            if let Some((pkt, _)) = recv_udp_with_timeout(legacy_sock, 100) {
                if pkt.starts_with(&OOB_HEADER) {
                    if String::from_utf8_lossy(&pkt[4..]).starts_with("connectResponse") {
                        got_connect_response = true;
                    }
                } else {
                    got_netchan_gamestate = true;
                }
            } else {
                *now_ms += 50;
                let _ = server.poll_and_step(*now_ms, 50);
            }
            if got_connect_response && got_netchan_gamestate {
                break;
            }
        }
        (got_connect_response, got_netchan_gamestate)
    }

    #[test]
    fn authentic_q3a_132bc_raw_c_style_wire_packets_interoperate_with_ioq3ded_and_client() {
        let Ok(paks) = PakSet::open(Path::new(DEFAULT_BASEDIR)) else {
            return;
        };

        let mut server = spawn_q3dm1_dedicated(
            &paks,
            "Q3A 1.32b/c Wire Parity",
            CrossPlayProtocol::Quake3Legacy68,
            PureMode::Disabled,
        );
        let server_addr = server.local_addr().expect("p68 server addr");

        // 1. Hand-crafted raw C Q3A 1.32b/c client over raw UDP socket.
        let legacy_sock = UdpSocket::bind("127.0.0.1:0").expect("bind raw legacy socket");
        let raw_getchallenge = build_legacy_getchallenge_packet();
        assert_eq!(
            raw_getchallenge, b"\xff\xff\xff\xffgetchallenge",
            "authentic 1.32b/c getchallenge has no client nonce or gamename"
        );
        legacy_sock
            .send_to(&raw_getchallenge, server_addr)
            .expect("send raw 1.32b/c getchallenge");

        let mut now_ms = 3_000_i32;
        let _ = server.poll_and_step(now_ms, 50);

        let (ch_pkt, from) =
            recv_udp_with_timeout(&legacy_sock, 500).expect("receive ioq3ded challengeResponse");
        assert_eq!(
            from, server_addr,
            "challengeResponse originates from server"
        );
        let negotiated = CrossPlayProtocol::negotiate_from_challenge_response(&ch_pkt)
            .expect("negotiate from ioq3ded challengeResponse");
        assert_eq!(
            negotiated.protocol,
            CrossPlayProtocol::Quake3Legacy68,
            "ioq3ded advertises protocol 68"
        );

        let raw_userinfo = format!(
            "\\name\\Q3Legacy132c\\model\\sarge\\rate\\25000\\snaps\\20\\handicap\\100\\protocol\\68\\qport\\31337\\challenge\\{}",
            negotiated.server_challenge
        );
        let raw_connect = build_huffman_connect_packet(&raw_userinfo);
        assert_eq!(
            &raw_connect[0..12],
            b"\xff\xff\xff\xffconnect ",
            "raw 1.32b/c connect keeps uncompressed 12-byte OOB prefix"
        );
        legacy_sock
            .send_to(&raw_connect, server_addr)
            .expect("send raw 1.32b/c Huffman connect");

        now_ms += 50;
        let _ = server.poll_and_step(now_ms, 50);
        let (got_connect_response, got_netchan_gamestate) =
            wait_for_raw_connect_and_gamestate(&legacy_sock, &mut server, &mut now_ms);
        assert!(
            got_connect_response && got_netchan_gamestate,
            "ioq3ded must accept raw 1.32b/c Huffman connect and send gamestate"
        );

        let legacy_slot = server
            .server()
            .clients()
            .iter()
            .find(|cl| cl.name == "Q3Legacy132c")
            .expect("raw 1.32b/c client allocated on server");
        assert!(
            matches!(
                legacy_slot.state,
                ClientState::Connected | ClientState::Primed | ClientState::Active
            ) && legacy_slot.netchan.compat,
            "raw 1.32b/c slot must be live in protocol-68 compat mode"
        );

        // 2. Simultaneously verify our Rust UdpClientSession accepts ioq3ded's wire handshake.
        let mut rust_client = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "RustClient68".to_owned(),
                ..ClientUserInfo::default()
            },
            BindScope::LoopbackOnly,
            now_ms,
        )
        .expect("connect Rust client to p68 server");

        let mut rust_active = false;
        for _ in 0..60 {
            now_ms += 50;
            let _ = server.poll_and_step(now_ms, 50);
            thread::sleep(Duration::from_millis(2));
            let _ = rust_client.poll(now_ms);
            if rust_client.state() == NetSessionState::Active {
                rust_active = true;
                break;
            }
        }
        assert!(
            rust_active && rust_client.protocol() == PROTOCOL_LEGACY_VERSION,
            "Rust UdpClientSession must accept ioq3ded handshake and reach Active on proto 68"
        );
        rust_client.disconnect();
    }

    #[test]
    fn protocol_mismatch_rejected_cleanly_with_oob_print() {
        let Ok(paks) = PakSet::open(Path::new(DEFAULT_BASEDIR)) else {
            return;
        };

        let mut server = spawn_q3dm1_dedicated(
            &paks,
            "Strict Proto 71",
            CrossPlayProtocol::Ioq3Modern71,
            PureMode::Disabled,
        );
        let server_addr = server.local_addr().expect("p71 server addr");

        let sock = UdpSocket::bind("127.0.0.1:0").expect("bind mismatch probe socket");
        sock.send_to(&build_legacy_getchallenge_packet(), server_addr)
            .expect("send getchallenge");

        let mut now_ms = 4_000_i32;
        let _ = server.poll_and_step(now_ms, 50);
        let (ch_pkt, _) = recv_udp_with_timeout(&sock, 500).expect("receive challengeResponse");
        let neg = CrossPlayProtocol::negotiate_from_challenge_response(&ch_pkt)
            .expect("parse challengeResponse");
        assert_eq!(
            neg.protocol,
            CrossPlayProtocol::Ioq3Modern71,
            "server advertises protocol 71"
        );

        let diag = CrossPlayProtocol::diagnose_compatibility(
            CrossPlayProtocol::Quake3Legacy68,
            neg.protocol.version(),
        );
        assert!(
            matches!(diag, ProtocolCompatibility::Mismatch { .. }),
            "diagnostic detects 68 vs 71 mismatch"
        );

        // Deliberately send a protocol-68 connect packet to the protocol-71 server.
        let wrong_info = format!(
            "\\name\\OldClient\\model\\sarge\\rate\\25000\\snaps\\20\\handicap\\100\\protocol\\68\\qport\\22222\\challenge\\{}",
            neg.server_challenge
        );
        sock.send_to(&build_huffman_connect_packet(&wrong_info), server_addr)
            .expect("send mismatched connect");
        now_ms += 50;
        let _ = server.poll_and_step(now_ms, 50);

        let (reply, _) = recv_udp_with_timeout(&sock, 500).expect("receive mismatch OOB print");
        assert!(reply.starts_with(&OOB_HEADER), "rejection is OOB packet");
        let text = String::from_utf8_lossy(&reply[4..]);
        assert!(
            text.contains("protocol version 71") && text.contains("68"),
            "rejection OOB print must report 71 vs 68 mismatch, got {text:?}"
        );
        assert_eq!(
            server.server().connected_client_count(),
            0,
            "mismatched client must not occupy a server slot"
        );
    }
}
