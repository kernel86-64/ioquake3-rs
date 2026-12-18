//! Server main loop primitives, out-of-band packet parsing/formatting, leaky-bucket
//! rate limiting, and legacy protocol-68 netchan scrambling ported from
//! `code/server/sv_main.c` and `code/server/sv_net_chan.c`.

use std::collections::{HashMap, VecDeque};

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::huffman::{huff_compress, huff_decompress};
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::net::{MAX_MSGLEN, NetAdr, NetAdrType, NetChan, NetChanError, NetSrc};
use ioq3_qcommon::q_shared::{MAX_INFO_STRING, info_set_value_for_key};

/// Byte offset where `SV_Netchan_Encode` begins XOR scrambling (`SV_ENCODE_START`).
pub const SV_ENCODE_START: usize = 4;

/// Byte offset where `SV_Netchan_Decode` begins XOR scrambling (`SV_DECODE_START`).
pub const SV_DECODE_START: usize = 12;

/// Server-to-client end-of-message sentinel byte (`svc_EOF`).
pub const SVC_EOF: i32 = 8;

/// Four-byte connectionless (out-of-band) datagram prefix (`0xffffffff` / `-1`).
pub const OOB_HEADER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Maximum accepted challenge length for `getstatus`/`getinfo` (`SVC_Status`/`SVC_Info`).
pub const MAX_OOB_CHALLENGE_LEN: usize = 128;

/// Maximum per-address leaky buckets tracked concurrently (`MAX_BUCKETS`).
pub const MAX_RATE_BUCKETS: usize = 16_384;

/// Hash table size used by `SVC_HashForAddress` (`MAX_HASHES`).
pub const MAX_RATE_HASHES: usize = 1_024;

/// Default per-IP burst allowance for `getstatus`/`getinfo`/`getchallenge`/`rcon`.
pub const OOB_ADDR_RATE_BURST: i32 = 10;

/// Default per-IP refill period in milliseconds for OOB requests.
pub const OOB_ADDR_RATE_PERIOD_MS: i32 = 1_000;

/// Default global outbound burst allowance for `getstatus`/`getinfo`/`getchallenge`.
pub const OOB_OUTBOUND_RATE_BURST: i32 = 10;

/// Default global outbound refill period in milliseconds for OOB responses.
pub const OOB_OUTBOUND_RATE_PERIOD_MS: i32 = 100;

/// Default server simulation tick rate (`sv_fps = 20` -> 50 ms per tick).
pub const DEFAULT_SV_FPS: i32 = 20;

/// Fallback `sv_fps` applied when configured below `1` (`SV_Frame`).
pub const FALLBACK_SV_FPS: i32 = 10;

/// Default client packet timeout in seconds (`sv_timeout = 200`).
pub const DEFAULT_SV_TIMEOUT_SECS: i32 = 200;

/// Default disconnected client zombie retention window in seconds (`sv_zombietime = 2`).
pub const DEFAULT_SV_ZOMBIETIME_SECS: i32 = 2;

/// Number of consecutive overdue frames before a client is dropped (`++cl->timeoutCount > 5`).
pub const SV_TIMEOUT_GRACE_FRAMES: i32 = 5;

/// Default maximum clamped frame delta in milliseconds (`Com_ModifyMsec` dedicated server clamp).
pub const DEFAULT_MAX_FRAME_MSEC: i32 = 5_000;

/// Interval between periodic master-server heartbeats in milliseconds (`HEARTBEAT_MSEC`).
pub const MASTER_HEARTBEAT_MSEC: i32 = 300 * 1_000;

/// Interval between master-server DNS refreshes in milliseconds (`MASTERDNS_MSEC`).
pub const MASTER_DNS_MSEC: i32 = 24 * 60 * 60 * 1_000;

/// Modern ioquake3 master-server heartbeat token (`HEARTBEAT_FOR_MASTER`).
pub const HEARTBEAT_FOR_MASTER: &str = "DarkPlaces";

/// Legacy Quake III Arena master-server heartbeat token (`LEGACY_HEARTBEAT_FOR_MASTER`).
pub const LEGACY_HEARTBEAT_FOR_MASTER: &str = "QuakeArena-1";

/// Persistent server time wraparound restart threshold (`svs.time > 0x70000000`).
pub const SV_TIME_WRAP_THRESHOLD_MS: i32 = 0x7000_0000;

/// IPv4 + UDP header overhead added by `SV_RateMsec` (`UDPIP_HEADER_SIZE`).
pub const UDPIP_HEADER_SIZE: i32 = 28;

/// IPv6 + UDP header overhead added by `SV_RateMsec` (`UDPIP6_HEADER_SIZE`).
pub const UDPIP6_HEADER_SIZE: i32 = 48;

/// Maximum reported client ping in milliseconds (`SV_CalcPings`).
pub const MAX_PING_MS: i32 = 999;

const FORCED_HEARTBEAT_TIME: i32 = -9_999_999;
const MAX_EXPAND_NEWLINES_LEN: usize = 1021;
const CONNECT_HUFF_OFFSET: usize = 12;

// ============================================================================
// Legacy Protocol-68 Netchan Scrambling & Queued Transmission (sv_net_chan.c)
// ============================================================================

fn xor_scramble_at(payload: &mut [u8], start: usize, initial_key: u8, cmd_bytes: &[u8]) {
    if payload.len() <= start {
        return;
    }

    let cmd_len = cmd_bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(cmd_bytes.len());
    let string = &cmd_bytes[..cmd_len];

    let mut key = initial_key;
    let mut index = 0_usize;

    for (i, byte) in payload.iter_mut().enumerate().skip(start) {
        if !string.is_empty() {
            if index >= string.len() {
                index = 0;
            }
            let ch = string[index];
            let sanitized = if ch > 127 || ch == b'%' { b'.' } else { ch };
            let term = if (i & 1) != 0 {
                sanitized.wrapping_shl(1)
            } else {
                sanitized
            };
            key ^= term;
            index += 1;
        }
        *byte ^= key;
    }
}

/// Scramble a server-to-client protocol-68 netchan payload in place (`SV_Netchan_Encode`).
///
/// Leaves the first [`SV_ENCODE_START`] (4) bytes (`reliableAcknowledge`) untouched and
/// XOR-scrambles the remainder using `key = (challenge ^ outgoing_sequence) as u8` evolved
/// byte-by-byte with `reliable_ack_cmd` (matching `code/server/sv_net_chan.c`).
///
/// Payloads of length `<= SV_ENCODE_START` are left unchanged.
pub fn sv_netchan_encode(
    payload: &mut [u8],
    challenge: i32,
    outgoing_sequence: i32,
    reliable_ack_cmd: &str,
) {
    sv_netchan_encode_bytes(
        payload,
        challenge,
        outgoing_sequence,
        reliable_ack_cmd.as_bytes(),
    );
}

/// Byte-slice variant of [`sv_netchan_encode`] supporting arbitrary non-UTF-8 Q3 bytes.
pub fn sv_netchan_encode_bytes(
    payload: &mut [u8],
    challenge: i32,
    outgoing_sequence: i32,
    reliable_ack_cmd: &[u8],
) {
    let initial_key = (challenge ^ outgoing_sequence).to_le_bytes()[0];
    xor_scramble_at(payload, SV_ENCODE_START, initial_key, reliable_ack_cmd);
}

/// Descramble a client-to-server protocol-68 netchan payload in place (`SV_Netchan_Decode`).
///
/// Leaves the first [`SV_DECODE_START`] (12) bytes (`serverId`, `messageAcknowledge`,
/// `reliableAcknowledge`) untouched and XOR-descrambles the remainder using
/// `key = (challenge ^ server_id ^ message_acknowledge) as u8` evolved byte-by-byte
/// with `reliable_cmd` (matching `code/server/sv_net_chan.c`).
///
/// Payloads of length `<= SV_DECODE_START` are left unchanged.
pub fn sv_netchan_decode(
    payload: &mut [u8],
    challenge: i32,
    server_id: i32,
    message_acknowledge: i32,
    reliable_cmd: &str,
) {
    sv_netchan_decode_bytes(
        payload,
        challenge,
        server_id,
        message_acknowledge,
        reliable_cmd.as_bytes(),
    );
}

/// Byte-slice variant of [`sv_netchan_decode`] supporting arbitrary non-UTF-8 Q3 bytes.
pub fn sv_netchan_decode_bytes(
    payload: &mut [u8],
    challenge: i32,
    server_id: i32,
    message_acknowledge: i32,
    reliable_cmd: &[u8],
) {
    let initial_key = (challenge ^ server_id ^ message_acknowledge).to_le_bytes()[0];
    xor_scramble_at(payload, SV_DECODE_START, initial_key, reliable_cmd);
}

#[derive(Clone, Debug)]
struct QueuedNetchanMessage {
    payload: Vec<u8>,
    client_command_string: String,
}

/// Per-client outgoing netchan message queue (`netchan_start_queue` / bug #462 in `sv_net_chan.c`).
///
/// Buffers messages queued while fragmented packets are still in flight so that
/// protocol-68 encoding is deferred until the message actually reaches the head of
/// the queue and knows the final `outgoing_sequence`.
#[derive(Clone, Debug, Default)]
pub struct SvNetchanQueue {
    queue: VecDeque<QueuedNetchanMessage>,
}

impl SvNetchanQueue {
    /// Create an empty outgoing message queue.
    #[must_use]
    pub fn new() -> Self {
        Self {
            queue: VecDeque::new(),
        }
    }

    /// Number of queued messages waiting behind active fragments.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Whether the queue has no pending messages.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Discard all queued messages (`SV_Netchan_FreeQueue`).
    pub fn clear(&mut self) {
        self.queue.clear();
    }

    /// Append `svc_EOF` and either queue or immediately transmit `msg` (`SV_Netchan_Transmit`).
    ///
    /// # Errors
    ///
    /// Returns [`NetChanError`] when `NetChan::transmit` rejects an oversized message.
    pub fn transmit(
        &mut self,
        chan: &mut NetChan,
        msg: &Msg,
        last_client_cmd: &str,
        now_ms: i32,
        sink: &mut impl FnMut(NetSrc, &[u8], NetAdr),
    ) -> Result<(), NetChanError> {
        let mut copy = msg.clone();
        copy.write_byte(SVC_EOF);
        let len = usize::try_from(copy.cursize())
            .unwrap_or(0)
            .min(copy.data().len());
        let mut payload = copy.data()[..len].to_vec();

        if chan.unsent_fragments || !self.queue.is_empty() {
            self.queue.push_back(QueuedNetchanMessage {
                payload,
                client_command_string: last_client_cmd.to_owned(),
            });
            return Ok(());
        }

        if chan.compat {
            sv_netchan_encode(
                &mut payload,
                chan.challenge,
                chan.outgoing_sequence,
                last_client_cmd,
            );
        }
        chan.transmit(payload.len(), &payload, now_ms, sink)
    }

    /// Transmit the next pending fragment or pop and transmit the next queued message
    /// (`SV_Netchan_TransmitNextFragment`).
    ///
    /// Returns `Ok(true)` if a packet/fragment was sent, or `Ok(false)` when idle.
    ///
    /// # Errors
    ///
    /// Returns [`NetChanError`] if a queued message fails `NetChan::transmit`.
    pub fn transmit_next_fragment(
        &mut self,
        chan: &mut NetChan,
        now_ms: i32,
        sink: &mut impl FnMut(NetSrc, &[u8], NetAdr),
    ) -> Result<bool, NetChanError> {
        if chan.unsent_fragments {
            chan.transmit_next_fragment(now_ms, sink);
            return Ok(true);
        }
        if let Some(mut next) = self.queue.pop_front() {
            if chan.compat {
                sv_netchan_encode(
                    &mut next.payload,
                    chan.challenge,
                    chan.outgoing_sequence,
                    &next.client_command_string,
                );
            }
            chan.transmit(next.payload.len(), &next.payload, now_ms, sink)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Run `Netchan_Process` and, when `chan.compat` is active, apply `SV_Netchan_Decode`
    /// to `msg` in place (`SV_Netchan_Process`).
    pub fn process_incoming(
        chan: &mut NetChan,
        msg: &mut Msg,
        reliable_cmd_for_ack: impl FnOnce(i32) -> String,
    ) -> bool {
        if !chan.process(msg) {
            return false;
        }
        if !chan.compat {
            return true;
        }

        let saved_readcount = msg.readcount();
        let saved_bit = msg.bit();
        let saved_oob = msg.oob();

        msg.bitstream();
        let server_id = msg.read_long();
        let message_acknowledge = msg.read_long();
        let reliable_acknowledge = msg.read_long();

        if saved_oob {
            msg.begin_reading_oob();
        } else {
            msg.begin_reading();
        }
        msg.set_readcount(saved_readcount);
        msg.set_bit(saved_bit);

        let cursize = usize::try_from(msg.cursize())
            .unwrap_or(0)
            .min(msg.data().len());
        let readcount = usize::try_from(saved_readcount).unwrap_or(0).min(cursize);
        let start = readcount.saturating_add(SV_DECODE_START);
        if start < cursize {
            let cmd = reliable_cmd_for_ack(reliable_acknowledge);
            let mut buf = msg.data()[..cursize].to_vec();
            let initial_key = (chan.challenge ^ server_id ^ message_acknowledge).to_le_bytes()[0];
            xor_scramble_at(&mut buf, start, initial_key, cmd.as_bytes());
            msg.overwrite_packet(&buf);
        }

        true
    }
}

// ============================================================================
// Out-of-Band Connectionless Packets (SV_ConnectionlessPacket / SVC_Status / SVC_Info)
// ============================================================================

/// Parsed server-side out-of-band (`0xffffffff`) request (`SV_ConnectionlessPacket`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OobRequest {
    /// `getstatus [challenge]`
    GetStatus(String),
    /// `getinfo [challenge]`
    GetInfo(String),
    /// `getchallenge [client_challenge [gamename]]`
    GetChallenge(String),
    /// `connect "<userinfo>"` (plaintext or Huffman-compressed at offset 12)
    Connect(String),
    /// `rcon <password> <command>`
    Rcon {
        /// Password token supplied by the remote operator.
        password: String,
        /// Raw command text preserving quotes (bug #543).
        command: String,
    },
    /// `ipAuthorize ...`
    IpAuthorize,
    /// Unrecognized or empty out-of-band command line.
    Unknown(String),
}

/// Connected player record formatted in a `statusResponse` body (`SVC_Status`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusPlayer {
    /// Player score (`ps->persistant[PERS_SCORE]`).
    pub score: i32,
    /// Player ping in milliseconds (`cl->ping`).
    pub ping: i32,
    /// Player display name (`cl->name`).
    pub name: String,
}

/// Server metadata formatted into an `infoResponse` info string (`SVC_Info`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfo {
    /// Game name (`com_gamename`, e.g. `"Quake3Arena"`).
    pub gamename: String,
    /// Protocol version (`com_legacyprotocol` or `com_protocol`).
    pub protocol: i32,
    /// Server hostname (`sv_hostname`).
    pub hostname: String,
    /// Loaded map name (`sv_mapname`).
    pub mapname: String,
    /// Number of connected public clients (`clients`).
    pub clients: i32,
    /// Number of connected human clients (`g_humanplayers`).
    pub human_players: i32,
    /// Maximum public client slots (`sv_maxclients - sv_privateClients`).
    pub max_clients: i32,
    /// Active gametype (`sv_gametype`).
    pub gametype: i32,
    /// Pure server flag (`sv_pure`).
    pub pure: i32,
    /// Password-required flag (`g_needpass`).
    pub need_pass: i32,
    /// Optional `VoIP` protocol string (`sv_voipProtocol`).
    pub voip: Option<String>,
    /// Optional minimum ping filter (`sv_minPing`; omitted when `0`).
    pub min_ping: i32,
    /// Optional maximum ping filter (`sv_maxPing`; omitted when `0`).
    pub max_ping: i32,
    /// Optional mod game directory (`fs_game`; omitted when empty).
    pub game: Option<String>,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            gamename: "Quake3Arena".to_owned(),
            protocol: 68,
            hostname: "noname".to_owned(),
            mapname: String::new(),
            clients: 0,
            human_players: 0,
            max_clients: 8,
            gametype: 0,
            pure: 1,
            need_pass: 0,
            voip: None,
            min_ping: 0,
            max_ping: 0,
            game: None,
        }
    }
}

/// Check whether `packet` starts with the 4-byte `0xffffffff` OOB prefix.
#[must_use]
pub fn is_oob_packet(packet: &[u8]) -> bool {
    packet.starts_with(&OOB_HEADER)
}

/// Parse an out-of-band connectionless datagram (`SV_ConnectionlessPacket`).
///
/// Returns `None` if `packet` does not begin with `0xffffffff`.
/// Automatically handles both uncompressed and Q3 Huffman-compressed (`NET_OutOfBandData`)
/// `connect` payloads starting at byte offset 12.
#[must_use]
pub fn parse_oob_packet(packet: &[u8]) -> Option<OobRequest> {
    if !is_oob_packet(packet) {
        return None;
    }

    let decompressed;
    let effective = if is_huffman_connect_packet(packet) {
        let mut buf = vec![0_u8; MAX_MSGLEN];
        let copy_len = packet.len().min(buf.len());
        buf[..copy_len].copy_from_slice(&packet[..copy_len]);
        let new_len = huff_decompress(&mut buf, MAX_MSGLEN, CONNECT_HUFF_OFFSET, copy_len);
        buf.truncate(new_len.min(MAX_MSGLEN));
        decompressed = buf;
        decompressed.as_slice()
    } else {
        packet
    };

    let mut msg = Msg::from_bytes(effective);
    msg.begin_reading_oob();
    let _ = msg.read_long(); // skip 0xffffffff header
    let line = msg.read_string_line();

    let mut cmd = CmdSystem::new();
    cmd.tokenize_string(Some(line.as_bytes()));
    let command_name = String::from_utf8_lossy(cmd.argv(0));

    if command_name.eq_ignore_ascii_case("getstatus") {
        let challenge = String::from_utf8_lossy(cmd.argv(1)).into_owned();
        Some(OobRequest::GetStatus(challenge))
    } else if command_name.eq_ignore_ascii_case("getinfo") {
        let challenge = String::from_utf8_lossy(cmd.argv(1)).into_owned();
        Some(OobRequest::GetInfo(challenge))
    } else if command_name.eq_ignore_ascii_case("getchallenge") {
        let args = String::from_utf8_lossy(&cmd.args()).into_owned();
        Some(OobRequest::GetChallenge(args))
    } else if command_name.eq_ignore_ascii_case("connect") {
        let userinfo = String::from_utf8_lossy(cmd.argv(1)).into_owned();
        Some(OobRequest::Connect(userinfo))
    } else if command_name.eq_ignore_ascii_case("ipAuthorize") {
        Some(OobRequest::IpAuthorize)
    } else if command_name.eq_ignore_ascii_case("rcon") {
        let (password, command) = parse_rcon_line(&line);
        Some(OobRequest::Rcon { password, command })
    } else {
        Some(OobRequest::Unknown(line.trim_end_matches('\r').to_owned()))
    }
}

fn is_huffman_connect_packet(packet: &[u8]) -> bool {
    if packet.len() < CONNECT_HUFF_OFFSET + 2 {
        return false;
    }
    if !packet
        .get(4..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"connect"))
    {
        return false;
    }
    if packet.get(11).copied() != Some(b' ') {
        return false;
    }
    // `Huff_Compress(&mbuf, 12)` writes a 2-byte big-endian uncompressed length at
    // bytes 12..14. For Q3 connect strings (<= MAX_INFO_STRING), byte 12 is < 0x20,
    // whereas plaintext connect arguments begin with printable ASCII ('"', '\\', etc.).
    packet.get(12).copied().is_some_and(|b| b < 0x20)
}

fn parse_rcon_line(line: &str) -> (String, String) {
    // Mirrors `SVC_RemoteCommand` (bug #543): walk past "rcon", spaces, password,
    // and spaces so quotes inside the remote command remain intact.
    let trimmed = line.trim_start_matches(' ').trim_end_matches('\r');
    let after_rcon = if trimmed.len() >= 4 {
        &trimmed[4..]
    } else {
        ""
    };
    let after_spaces = after_rcon.trim_start_matches(' ');
    let pass_end = after_spaces.find(' ').unwrap_or(after_spaces.len());
    let password = after_spaces[..pass_end].to_owned();
    let command = after_spaces[pass_end..].trim_start_matches(' ').to_owned();
    (password, command)
}

/// Format a generic connectionless out-of-band text datagram (`NET_OutOfBandPrint`).
#[must_use]
pub fn format_oob_packet(body: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(OOB_HEADER.len().saturating_add(body.len()));
    out.extend_from_slice(&OOB_HEADER);
    out.extend_from_slice(body.as_bytes());
    if out.len() >= MAX_MSGLEN {
        out.truncate(MAX_MSGLEN - 1);
    }
    out
}

/// Format a master-server heartbeat datagram (`heartbeat <message>\n`).
#[must_use]
pub fn format_heartbeat_packet(message: &str) -> Vec<u8> {
    format_oob_packet(&format!("heartbeat {message}\n"))
}

/// Format a Huffman-compressed `connect` out-of-band datagram (`NET_OutOfBandData`).
#[must_use]
pub fn format_oob_connect_packet(userinfo: &str) -> Vec<u8> {
    let raw = format!("connect \"{userinfo}\"");
    let total = OOB_HEADER.len().saturating_add(raw.len());
    let mut buf = vec![0_u8; MAX_MSGLEN];
    buf[..OOB_HEADER.len()].copy_from_slice(&OOB_HEADER);
    let copy_len = raw.len().min(buf.len().saturating_sub(OOB_HEADER.len()));
    buf[OOB_HEADER.len()..OOB_HEADER.len() + copy_len].copy_from_slice(&raw.as_bytes()[..copy_len]);
    let cursize = total.min(buf.len());
    let compressed_len = huff_compress(&mut buf, CONNECT_HUFF_OFFSET, cursize);
    buf.truncate(compressed_len.min(MAX_MSGLEN));
    buf
}

/// Format an out-of-band `statusResponse` datagram (`SVC_Status`).
///
/// Prepends `0xffffffff`, writes `"statusResponse\n"`, inserts `challenge` into
/// `server_info` using Q3 `Info_SetValueForKey` semantics, and appends one
/// `"<score> <ping> \"<name>\"\n"` line per connected player.
///
/// Returns `None` when `challenge.len() > MAX_OOB_CHALLENGE_LEN` (128 bytes).
#[must_use]
pub fn format_status_response(
    server_info: &str,
    challenge: &str,
    players: &[StatusPlayer],
) -> Option<Vec<u8>> {
    if challenge.len() > MAX_OOB_CHALLENGE_LEN {
        return None;
    }

    let mut info = server_info.as_bytes().to_vec();
    if info.len() >= MAX_INFO_STRING {
        info.truncate(MAX_INFO_STRING - 1);
    }
    let _ = info_set_value_for_key(&mut info, b"challenge", challenge.as_bytes());

    let mut status = String::new();
    for player in players {
        let line = format!("{} {} \"{}\"\n", player.score, player.ping, player.name);
        if status.len().saturating_add(line.len()) >= MAX_MSGLEN {
            break;
        }
        status.push_str(&line);
    }

    let mut packet = Vec::with_capacity(
        OOB_HEADER.len() + "statusResponse\n".len() + info.len() + 1 + status.len(),
    );
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(b"statusResponse\n");
    packet.extend_from_slice(&info);
    packet.push(b'\n');
    packet.extend_from_slice(status.as_bytes());
    if packet.len() >= MAX_MSGLEN {
        packet.truncate(MAX_MSGLEN - 1);
    }
    Some(packet)
}

/// Format an out-of-band `infoResponse` datagram (`SVC_Info`).
///
/// Prepends `0xffffffff`, writes `"infoResponse\n"`, and builds a standard Q3
/// `\key\value` info string matching the exact field set and ordering of `SVC_Info`.
///
/// Returns `None` when `challenge.len() > MAX_OOB_CHALLENGE_LEN` (128 bytes).
#[must_use]
pub fn format_info_response(info: &ServerInfo, challenge: &str) -> Option<Vec<u8>> {
    if challenge.len() > MAX_OOB_CHALLENGE_LEN {
        return None;
    }

    let mut infostring = Vec::new();
    let _ = info_set_value_for_key(&mut infostring, b"challenge", challenge.as_bytes());
    let _ = info_set_value_for_key(&mut infostring, b"gamename", info.gamename.as_bytes());
    let _ = info_set_value_for_key(
        &mut infostring,
        b"protocol",
        info.protocol.to_string().as_bytes(),
    );
    let _ = info_set_value_for_key(&mut infostring, b"hostname", info.hostname.as_bytes());
    let _ = info_set_value_for_key(&mut infostring, b"mapname", info.mapname.as_bytes());
    let _ = info_set_value_for_key(
        &mut infostring,
        b"clients",
        info.clients.to_string().as_bytes(),
    );
    let _ = info_set_value_for_key(
        &mut infostring,
        b"g_humanplayers",
        info.human_players.to_string().as_bytes(),
    );
    let _ = info_set_value_for_key(
        &mut infostring,
        b"sv_maxclients",
        info.max_clients.to_string().as_bytes(),
    );
    let _ = info_set_value_for_key(
        &mut infostring,
        b"gametype",
        info.gametype.to_string().as_bytes(),
    );
    let _ = info_set_value_for_key(&mut infostring, b"pure", info.pure.to_string().as_bytes());
    let _ = info_set_value_for_key(
        &mut infostring,
        b"g_needpass",
        info.need_pass.to_string().as_bytes(),
    );

    if let Some(voip) = info.voip.as_deref()
        && !voip.is_empty()
    {
        let _ = info_set_value_for_key(&mut infostring, b"voip", voip.as_bytes());
    }
    if info.min_ping != 0 {
        let _ = info_set_value_for_key(
            &mut infostring,
            b"minPing",
            info.min_ping.to_string().as_bytes(),
        );
    }
    if info.max_ping != 0 {
        let _ = info_set_value_for_key(
            &mut infostring,
            b"maxPing",
            info.max_ping.to_string().as_bytes(),
        );
    }
    if let Some(game) = info.game.as_deref()
        && !game.is_empty()
    {
        let _ = info_set_value_for_key(&mut infostring, b"game", game.as_bytes());
    }

    let mut packet =
        Vec::with_capacity(OOB_HEADER.len() + "infoResponse\n".len() + infostring.len());
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(b"infoResponse\n");
    packet.extend_from_slice(&infostring);
    if packet.len() >= MAX_MSGLEN {
        packet.truncate(MAX_MSGLEN - 1);
    }
    Some(packet)
}

// ============================================================================
// Leaky Bucket Rate Limiter (SVC_RateLimit / SVC_RateLimitAddress)
// ============================================================================

/// Result of checking a leaky-bucket rate limiter (`SVC_RateLimit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateDecision {
    /// Request fits within the bucket burst/refill allowance (`qfalse` in C).
    Allowed,
    /// Request exceeded the rate limit and should be dropped (`qtrue` in C).
    Limited,
}

/// Single leaky-bucket rate limiter matching `leakyBucket_t` and `SVC_RateLimit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateBucket {
    burst_limit: i32,
    period_ms: i32,
    burst: i32,
    last_time_ms: i32,
    initialized: bool,
}

impl RateBucket {
    /// Create a fresh bucket allowing bursts up to `burst_limit` tokens and leaking
    /// one token every `period_ms` milliseconds.
    #[must_use]
    pub const fn new(burst_limit: i32, period_ms: i32) -> Self {
        Self {
            burst_limit,
            period_ms,
            burst: 0,
            last_time_ms: 0,
            initialized: false,
        }
    }

    /// Create a bucket pre-initialized at `start_time_ms` (as `SVC_BucketForAddress` does).
    #[must_use]
    pub const fn with_start_time(burst_limit: i32, period_ms: i32, start_time_ms: i32) -> Self {
        Self {
            burst_limit,
            period_ms,
            burst: 0,
            last_time_ms: start_time_ms,
            initialized: true,
        }
    }

    /// Configured maximum burst capacity.
    #[must_use]
    pub const fn burst_limit(&self) -> i32 {
        self.burst_limit
    }

    /// Configured refill/leak period per token in milliseconds.
    #[must_use]
    pub const fn period_ms(&self) -> i32 {
        self.period_ms
    }

    /// Current accumulated burst count.
    #[must_use]
    pub const fn burst(&self) -> i32 {
        self.burst
    }

    /// Timestamp of the last leak update in milliseconds.
    #[must_use]
    pub const fn last_time_ms(&self) -> i32 {
        self.last_time_ms
    }

    /// Reset the bucket back to an empty, uninitialized state.
    pub fn reset(&mut self) {
        self.burst = 0;
        self.last_time_ms = 0;
        self.initialized = false;
    }

    /// Check whether this bucket has completely drained and can be reclaimed
    /// (`interval > burst * period || interval < 0` in `SVC_BucketForAddress`).
    #[must_use]
    pub fn is_expired(&self, now_ms: i32) -> bool {
        if !self.initialized {
            return true;
        }
        let Some(interval) = now_ms.checked_sub(self.last_time_ms) else {
            return true;
        };
        let window = self.burst_limit.saturating_mul(self.period_ms);
        interval < 0 || interval > window
    }

    /// Record one request at `now_ms` and return whether it is allowed or rate-limited
    /// (`SVC_RateLimit`).
    pub fn check(&mut self, now_ms: i32) -> RateDecision {
        if self.burst_limit <= 0 || self.period_ms <= 0 {
            return RateDecision::Limited;
        }

        if !self.initialized {
            self.last_time_ms = now_ms;
            self.burst = 0;
            self.initialized = true;
        }

        match now_ms.checked_sub(self.last_time_ms) {
            Some(interval) if interval >= 0 => {
                let expired = interval / self.period_ms;
                let expired_remainder = interval % self.period_ms;
                if expired > self.burst {
                    self.burst = 0;
                    self.last_time_ms = now_ms;
                } else {
                    self.burst -= expired;
                    self.last_time_ms = now_ms - expired_remainder;
                }
            }
            _ => {
                self.burst = 0;
                self.last_time_ms = now_ms;
            }
        }

        if self.burst < self.burst_limit {
            self.burst += 1;
            RateDecision::Allowed
        } else {
            RateDecision::Limited
        }
    }

    /// Return `true` if the request at `now_ms` should be dropped (`SVC_RateLimit` boolean sense).
    pub fn is_limited(&mut self, now_ms: i32) -> bool {
        self.check(now_ms) == RateDecision::Limited
    }

    /// Return `true` if the request at `now_ms` is permitted.
    pub fn allow(&mut self, now_ms: i32) -> bool {
        self.check(now_ms) == RateDecision::Allowed
    }
}

/// Hash an IPv4 or IPv6 [`NetAdr`] into `0..MAX_RATE_HASHES` (`SVC_HashForAddress`).
#[must_use]
pub fn svc_hash_for_address(address: NetAdr) -> usize {
    let bytes: &[u8] = match address.kind {
        NetAdrType::Ip => &address.ip,
        NetAdrType::Ip6 => &address.ip6,
        _ => &[],
    };

    let mut hash = 0_u64;
    for (i, &octet) in bytes.iter().enumerate() {
        let weight = u64::try_from(i).unwrap_or(0).wrapping_add(119);
        hash = hash.wrapping_add(u64::from(octet).wrapping_mul(weight));
    }
    hash = hash ^ (hash >> 10) ^ (hash >> 20);
    let mask = u64::try_from(MAX_RATE_HASHES - 1).unwrap_or(0);
    usize::try_from(hash & mask).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BucketKey {
    Ip4([u8; 4]),
    Ip6([u8; 16]),
    Loopback,
}

impl BucketKey {
    fn from_net_adr(adr: NetAdr) -> Option<Self> {
        match adr.kind {
            NetAdrType::Ip => Some(Self::Ip4(adr.ip)),
            NetAdrType::Ip6 => Some(Self::Ip6(adr.ip6)),
            NetAdrType::Loopback => Some(Self::Loopback),
            _ => None,
        }
    }
}

/// Bounded per-IP leaky-bucket table matching `SVC_BucketForAddress` / `SVC_RateLimitAddress`.
#[derive(Clone, Debug)]
pub struct AddressRateLimiter {
    burst_limit: i32,
    period_ms: i32,
    max_buckets: usize,
    buckets: HashMap<BucketKey, RateBucket>,
}

impl AddressRateLimiter {
    /// Create a per-address rate limiter with [`MAX_RATE_BUCKETS`] capacity.
    #[must_use]
    pub fn new(burst_limit: i32, period_ms: i32) -> Self {
        Self::with_max_buckets(burst_limit, period_ms, MAX_RATE_BUCKETS)
    }

    /// Create a per-address rate limiter with an explicit bucket table limit.
    #[must_use]
    pub fn with_max_buckets(burst_limit: i32, period_ms: i32, max_buckets: usize) -> Self {
        Self {
            burst_limit,
            period_ms,
            max_buckets,
            buckets: HashMap::new(),
        }
    }

    /// Number of currently allocated per-address buckets.
    #[must_use]
    pub fn active_buckets(&self) -> usize {
        self.buckets.len()
    }

    /// Clear all tracked per-address buckets.
    pub fn clear(&mut self) {
        self.buckets.clear();
    }

    /// Reclaim all buckets whose burst window has fully expired at `now_ms`.
    pub fn reclaim_expired(&mut self, now_ms: i32) {
        self.buckets.retain(|_, bucket| !bucket.is_expired(now_ms));
    }

    /// Rate-limit a request from `from` (keyed by IP, ignoring port) at `now_ms`
    /// (`SVC_RateLimitAddress`).
    pub fn check_address(&mut self, from: NetAdr, now_ms: i32) -> RateDecision {
        let Some(key) = BucketKey::from_net_adr(from) else {
            return RateDecision::Limited;
        };

        if let Some(bucket) = self.buckets.get_mut(&key) {
            return bucket.check(now_ms);
        }

        if self.buckets.len() >= self.max_buckets {
            self.reclaim_expired(now_ms);
            if self.buckets.len() >= self.max_buckets {
                return RateDecision::Limited;
            }
        }

        let mut bucket = RateBucket::with_start_time(self.burst_limit, self.period_ms, now_ms);
        let decision = bucket.check(now_ms);
        self.buckets.insert(key, bucket);
        decision
    }

    /// Return `true` if `from` is rate-limited at `now_ms` (`SVC_RateLimitAddress`).
    pub fn is_address_limited(&mut self, from: NetAdr, now_ms: i32) -> bool {
        self.check_address(from, now_ms) == RateDecision::Limited
    }
}

// ============================================================================
// Server Frame Accumulator, Timeouts & Heartbeat Scheduler (SV_Frame)
// ============================================================================

/// Per-client timeout classification produced by [`ServerFrameTimer::check_client_timeout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeoutStatus {
    /// Client responded within the `sv_timeout` window.
    Active,
    /// Client is past `droppoint`, within the 5-frame debugger grace window.
    Warning(i32),
    /// Client exceeded `sv_timeout` for more than [`SV_TIMEOUT_GRACE_FRAMES`] consecutive frames.
    TimedOut,
}

/// Summary returned by [`ServerFrameTimer::advance`] for one host tick (`SV_Frame`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStep {
    /// Clamped millisecond delta applied to the residual accumulator.
    pub clamped_msec: i32,
    /// Active fixed server step duration in milliseconds (`frameMsec`).
    pub frame_msec: i32,
    /// Number of fixed server simulation ticks (`GAME_RUN_FRAME`) due on this frame.
    pub ticks: u32,
    /// Per-map simulation timestamp after executing `ticks` (`sv.time`).
    pub sv_time: i32,
    /// Persistent server timestamp after executing `ticks` (`svs.time`).
    pub svs_time: i32,
    /// Unconsumed millisecond remainder (`sv.timeResidual`).
    pub time_residual: i32,
    /// Whether `svs.time` exceeded [`SV_TIME_WRAP_THRESHOLD_MS`] and needs a restart.
    pub time_wrap_restart: bool,
    /// Whether a master-server heartbeat should be sent on this frame (`SV_MasterHeartbeat`).
    pub heartbeat_due: bool,
}

/// Fixed-step server frame residual accumulator, timeout calculator, and master heartbeat
/// scheduler ported from `SV_Frame`, `SV_FrameMsec`, `SV_CheckTimeouts`, and
/// `SV_MasterHeartbeat` in `code/server/sv_main.c`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServerFrameTimer {
    sv_fps: i32,
    timescale: f32,
    max_frame_msec: i32,
    sv_time: i32,
    svs_time: i32,
    time_residual: i32,
    sub_msec_residual: f64,
    timeout_secs: i32,
    zombie_time_secs: i32,
    next_heartbeat_time: i32,
    heartbeat_interval_ms: i32,
}

impl Default for ServerFrameTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerFrameTimer {
    /// Create a timer with Q3 defaults (`sv_fps = 20`, `sv_timeout = 200`,
    /// `sv_zombietime = 2`, `MASTER_HEARTBEAT_MSEC = 300_000`).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sv_fps: DEFAULT_SV_FPS,
            timescale: 1.0,
            max_frame_msec: DEFAULT_MAX_FRAME_MSEC,
            sv_time: 0,
            svs_time: 0,
            time_residual: 0,
            sub_msec_residual: 0.0,
            timeout_secs: DEFAULT_SV_TIMEOUT_SECS,
            zombie_time_secs: DEFAULT_SV_ZOMBIETIME_SECS,
            next_heartbeat_time: 0,
            heartbeat_interval_ms: MASTER_HEARTBEAT_MSEC,
        }
    }

    /// Create a timer configured for `sv_fps` (values `< 1` clamp to [`FALLBACK_SV_FPS`]).
    #[must_use]
    pub const fn with_fps(sv_fps: i32) -> Self {
        let mut timer = Self::new();
        timer.sv_fps = if sv_fps < 1 { FALLBACK_SV_FPS } else { sv_fps };
        timer
    }

    /// Create a timer starting at an explicit persistent `svs.time` (in milliseconds).
    #[must_use]
    pub const fn with_start_svs_time(svs_time: i32) -> Self {
        let mut timer = Self::new();
        timer.svs_time = svs_time;
        timer
    }

    /// Current configured server tick rate (`sv_fps`).
    #[must_use]
    pub const fn sv_fps(&self) -> i32 {
        self.sv_fps
    }

    /// Update `sv_fps` (clamping values `< 1` to [`FALLBACK_SV_FPS`] as in `SV_Frame`).
    pub fn set_fps(&mut self, sv_fps: i32) {
        self.sv_fps = if sv_fps < 1 { FALLBACK_SV_FPS } else { sv_fps };
    }

    /// Current `com_timescale` multiplier.
    #[must_use]
    pub const fn timescale(&self) -> f32 {
        self.timescale
    }

    /// Update `com_timescale` (non-finite or non-positive values clamp to `1.0`).
    pub fn set_timescale(&mut self, timescale: f32) {
        self.timescale = if timescale.is_finite() && timescale > 0.0 {
            timescale
        } else {
            1.0
        };
    }

    /// Maximum single-frame millisecond clamp (`Com_ModifyMsec`).
    #[must_use]
    pub const fn max_frame_msec(&self) -> i32 {
        self.max_frame_msec
    }

    /// Set the single-frame delta clamp (minimum `1` ms).
    pub fn set_max_frame_msec(&mut self, max_frame_msec: i32) {
        self.max_frame_msec = max_frame_msec.max(1);
    }

    /// Current per-map server time (`sv.time`).
    #[must_use]
    pub const fn sv_time(&self) -> i32 {
        self.sv_time
    }

    /// Current persistent server time (`svs.time`).
    #[must_use]
    pub const fn svs_time(&self) -> i32 {
        self.svs_time
    }

    /// Current unconsumed integer millisecond residual (`sv.timeResidual`).
    #[must_use]
    pub const fn time_residual(&self) -> i32 {
        self.time_residual
    }

    /// Current sub-millisecond fractional remainder in `[0.0, 1.0)`.
    #[must_use]
    pub const fn sub_msec_residual(&self) -> f64 {
        self.sub_msec_residual
    }

    /// Configured `sv_timeout` threshold in seconds.
    #[must_use]
    pub const fn timeout_secs(&self) -> i32 {
        self.timeout_secs
    }

    /// Set `sv_timeout` in seconds (clamped to `>= 0`).
    pub fn set_timeout_secs(&mut self, timeout_secs: i32) {
        self.timeout_secs = timeout_secs.max(0);
    }

    /// Configured `sv_zombietime` threshold in seconds.
    #[must_use]
    pub const fn zombie_time_secs(&self) -> i32 {
        self.zombie_time_secs
    }

    /// Set `sv_zombietime` in seconds (clamped to `>= 0`).
    pub fn set_zombie_time_secs(&mut self, zombie_time_secs: i32) {
        self.zombie_time_secs = zombie_time_secs.max(0);
    }

    /// Next `svs.time` at which a master heartbeat becomes due (`svs.nextHeartbeatTime`).
    #[must_use]
    pub const fn next_heartbeat_time(&self) -> i32 {
        self.next_heartbeat_time
    }

    /// Master heartbeat interval in milliseconds.
    #[must_use]
    pub const fn heartbeat_interval_ms(&self) -> i32 {
        self.heartbeat_interval_ms
    }

    /// Set the master heartbeat interval in milliseconds (minimum `1` ms).
    pub fn set_heartbeat_interval_ms(&mut self, interval_ms: i32) {
        self.heartbeat_interval_ms = interval_ms.max(1);
    }

    /// Fixed server frame step duration in milliseconds (`frameMsec` in `SV_Frame`).
    #[must_use]
    pub fn frame_msec(&self) -> i32 {
        let fps = if self.sv_fps < 1 {
            FALLBACK_SV_FPS
        } else {
            self.sv_fps
        };
        let base_msec = 1000 / fps;
        scaled_frame_msec(base_msec, self.timescale)
    }

    /// Milliseconds remaining until the next server frame fires (`SV_FrameMsec`).
    #[must_use]
    pub fn msec_until_next_frame(&self) -> i32 {
        let step = self.frame_msec();
        if step < self.time_residual {
            0
        } else {
            step - self.time_residual
        }
    }

    /// Reset per-map `sv.time` and residuals on map spawn while keeping `svs.time` monotonic.
    pub fn reset_map_time(&mut self) {
        self.sv_time = 0;
        self.time_residual = 0;
        self.sub_msec_residual = 0.0;
    }

    /// Force an immediate heartbeat on the next frame (`SV_Heartbeat_f` / `SV_MasterShutdown`).
    pub fn force_heartbeat(&mut self) {
        self.next_heartbeat_time = FORCED_HEARTBEAT_TIME;
    }

    /// Check whether a master heartbeat is currently due (`svs.time >= svs.nextHeartbeatTime`).
    #[must_use]
    pub const fn is_heartbeat_due(&self) -> bool {
        self.svs_time >= self.next_heartbeat_time
    }

    /// Advance the server frame accumulator by integer milliseconds (`SV_Frame`).
    ///
    /// Negative `msec` clamps to `0` and huge `msec` clamps to `max_frame_msec`.
    pub fn advance(&mut self, msec: i32) -> FrameStep {
        let clamped_msec = msec.clamp(0, self.max_frame_msec);
        let frame_msec = self.frame_msec();

        self.time_residual = self.time_residual.saturating_add(clamped_msec);

        if self.svs_time > SV_TIME_WRAP_THRESHOLD_MS {
            return FrameStep {
                clamped_msec,
                frame_msec,
                ticks: 0,
                sv_time: self.sv_time,
                svs_time: self.svs_time,
                time_residual: self.time_residual,
                time_wrap_restart: true,
                heartbeat_due: false,
            };
        }

        let mut ticks = 0_u32;
        while self.time_residual >= frame_msec {
            self.time_residual -= frame_msec;
            self.svs_time = self.svs_time.saturating_add(frame_msec);
            self.sv_time = self.sv_time.saturating_add(frame_msec);
            ticks = ticks.saturating_add(1);
        }

        let time_wrap_restart = self.svs_time > SV_TIME_WRAP_THRESHOLD_MS;
        let heartbeat_due = if self.svs_time >= self.next_heartbeat_time {
            self.next_heartbeat_time = self.svs_time.saturating_add(self.heartbeat_interval_ms);
            true
        } else {
            false
        };

        FrameStep {
            clamped_msec,
            frame_msec,
            ticks,
            sv_time: self.sv_time,
            svs_time: self.svs_time,
            time_residual: self.time_residual,
            time_wrap_restart,
            heartbeat_due,
        }
    }

    /// Advance the server frame accumulator by a fractional millisecond delta without
    /// sub-millisecond drift.
    ///
    /// Non-finite (`NaN`) or negative deltas clamp to `0.0`; huge/infinite deltas clamp
    /// to `max_frame_msec`.
    pub fn advance_fractional(&mut self, delta_ms: f64) -> FrameStep {
        let max_ms = f64::from(self.max_frame_msec);
        let clamped = if delta_ms.is_nan() || delta_ms <= 0.0 {
            0.0
        } else {
            delta_ms.min(max_ms)
        };

        let total = self.sub_msec_residual + clamped;
        let whole = total.floor();
        self.sub_msec_residual = (total - whole).clamp(0.0, 1.0);
        let whole_ms = floor_f64_to_nonneg_i32(whole);
        self.advance(whole_ms)
    }

    /// Client timeout cutoff timestamp (`droppoint = svs.time - 1000 * sv_timeout`).
    #[must_use]
    pub const fn drop_point(&self) -> i32 {
        self.svs_time
            .saturating_sub(self.timeout_secs.saturating_mul(1000))
    }

    /// Zombie expiration cutoff timestamp (`zombiepoint = svs.time - 1000 * sv_zombietime`).
    #[must_use]
    pub const fn zombie_point(&self) -> i32 {
        self.svs_time
            .saturating_sub(self.zombie_time_secs.saturating_mul(1000))
    }

    /// Check whether a connected client with `last_packet_time` is past `droppoint`.
    #[must_use]
    pub const fn is_client_timed_out(&self, last_packet_time: i32) -> bool {
        last_packet_time < self.drop_point()
    }

    /// Check whether a zombie client with `last_packet_time` can be freed (`CS_ZOMBIE -> CS_FREE`).
    #[must_use]
    pub const fn is_zombie_expired(&self, last_packet_time: i32) -> bool {
        last_packet_time < self.zombie_point()
    }

    /// Evaluate per-frame timeout state for one connected client (`SV_CheckTimeouts`).
    ///
    /// Clamps `last_packet_time` if it exceeds `svs.time` (e.g., across a level change)
    /// and applies the 5-frame grace counter before reporting [`TimeoutStatus::TimedOut`].
    pub fn check_client_timeout(
        &self,
        last_packet_time: &mut i32,
        timeout_count: &mut i32,
    ) -> TimeoutStatus {
        if *last_packet_time > self.svs_time {
            *last_packet_time = self.svs_time;
        }
        if *last_packet_time < self.drop_point() {
            *timeout_count = timeout_count.saturating_add(1);
            if *timeout_count > SV_TIMEOUT_GRACE_FRAMES {
                TimeoutStatus::TimedOut
            } else {
                TimeoutStatus::Warning(*timeout_count)
            }
        } else {
            *timeout_count = 0;
            TimeoutStatus::Active
        }
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "mirrors C SV_Frame: frameMsec = (int)((1000 / sv_fps) * com_timescale)"
)]
fn scaled_frame_msec(base_msec: i32, timescale: f32) -> i32 {
    if !timescale.is_finite() || timescale <= 0.0 {
        return 1;
    }
    let scaled = (base_msec as f32) * timescale;
    if scaled < 1.0 {
        1
    } else if scaled >= (i32::MAX as f32) {
        i32::MAX
    } else {
        (scaled as i32).max(1)
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "clamped whole-millisecond f64 in 0..=i32::MAX converts safely to i32"
)]
fn floor_f64_to_nonneg_i32(value: f64) -> i32 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else if value >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        value as i32
    }
}

// ============================================================================
// Pure Utility Helpers from sv_main.c
// ============================================================================

/// Escape literal newlines as `\n` for dedicated-server broadcast console echoing
/// (`SV_ExpandNewlines`, bounded to 1021 output bytes as in C).
#[must_use]
pub fn sv_expand_newlines(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(MAX_EXPAND_NEWLINES_LEN));
    for ch in input.chars() {
        let added = if ch == '\n' { 2 } else { ch.len_utf8() };
        if out.len() + added > MAX_EXPAND_NEWLINES_LEN {
            break;
        }
        if ch == '\n' {
            out.push_str("\\n");
        } else {
            out.push(ch);
        }
    }
    out
}

/// Compute average client ping in milliseconds over `(message_sent, message_acked)` frame
/// records (`SV_CalcPings`), returning [`MAX_PING_MS`] (999) if no frames are acknowledged.
#[must_use]
pub fn sv_calc_ping(frames: &[(i32, i32)]) -> i32 {
    let mut total = 0_i64;
    let mut count = 0_i64;
    for &(sent, acked) in frames {
        if acked <= 0 {
            continue;
        }
        total += i64::from(acked) - i64::from(sent);
        count += 1;
    }
    if count == 0 {
        return MAX_PING_MS;
    }
    let avg = total / count;
    i32::try_from(avg).unwrap_or(MAX_PING_MS).min(MAX_PING_MS)
}

/// Input parameters for [`sv_rate_msec`] (`SV_RateMsec`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateMsecParams {
    /// Payload size of the last transmitted message (`netchan.lastSentSize`).
    pub last_sent_size: i32,
    /// Timestamp of the last transmitted message (`netchan.lastSentTime`).
    pub last_sent_time: i32,
    /// Current millisecond clock (`Sys_Milliseconds()`).
    pub now_ms: i32,
    /// Client requested throughput in bytes/second (`client->rate`).
    pub client_rate: i32,
    /// Server minimum rate clamp (`sv_minRate`; `0` disables).
    pub min_rate: i32,
    /// Server maximum rate clamp (`sv_maxRate`; `0` disables).
    pub max_rate: i32,
    /// `com_timescale` factor (typically `1.0`).
    pub timescale: f32,
    /// Remote address family (selects IPv4 vs IPv6 UDP header overhead).
    pub adr_type: NetAdrType,
}

/// Compute milliseconds until another packet may be sent to a client under its rate
/// budget (`SV_RateMsec`).
#[must_use]
pub fn sv_rate_msec(params: &RateMsecParams) -> i32 {
    let mut rate = params.client_rate;
    if params.max_rate != 0 {
        let clamped_max = params.max_rate.max(1000);
        if clamped_max < rate {
            rate = clamped_max;
        }
    }
    if params.min_rate != 0 {
        let clamped_min = params.min_rate.max(1000);
        if clamped_min > rate {
            rate = clamped_min;
        }
    }

    let header = if params.adr_type == NetAdrType::Ip6 {
        UDPIP6_HEADER_SIZE
    } else {
        UDPIP_HEADER_SIZE
    };
    let message_size = params.last_sent_size.saturating_add(header);
    let scaled_rate = scaled_frame_msec(rate.max(1), params.timescale);
    let rate_msec = i32::try_from(
        i64::from(message_size)
            .saturating_mul(1000)
            .checked_div(i64::from(scaled_rate))
            .unwrap_or(0),
    )
    .unwrap_or(i32::MAX);

    let elapsed = params.now_ms.saturating_sub(params.last_sent_time);
    if elapsed > rate_msec {
        0
    } else {
        rate_msec - elapsed
    }
}
