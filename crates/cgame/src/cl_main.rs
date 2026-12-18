//! Client connection state machine, OOB packet protocol, and legacy protocol-68
//! netchan XOR payload scrambling (`code/client/cl_main.c` and `code/client/cl_net_chan.c`).

use std::fmt;

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::huffman::huff_compress;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, Msg};
use ioq3_qcommon::net::{MAX_PACKETLEN, NetAdr, NetChan, NetSrc};
use ioq3_qcommon::q_shared::{MAX_INFO_STRING, info_set_value_for_key, info_value_for_key};

/// Alias for [`ioq3_qcommon::net::NetAdr`] matching client connection naming.
pub type NetAddr = NetAdr;

/// Alias for [`ioq3_qcommon::net::NetChan`] matching client connection naming.
pub type Netchan = NetChan;

/// Starting byte offset for client-to-server XOR scrambling (`CL_ENCODE_START` in `qcommon.h`).
///
/// The first 12 bytes of a client message payload are `serverId`, `messageAcknowledge`,
/// and `reliableAcknowledge` and remain unscrambled.
pub const CL_ENCODE_START: usize = 12;

/// Starting byte offset for server-to-client XOR unscrambling (`CL_DECODE_START` in `qcommon.h`).
///
/// The first 4 bytes of a server message payload are `reliableAcknowledge` and remain unscrambled.
pub const CL_DECODE_START: usize = 4;

/// Milliseconds between connection-handshake packet retransmissions (`RETRANSMIT_TIMEOUT`).
pub const RETRANSMIT_TIMEOUT: i32 = 3000;

/// Number of slots in the client reliable command ring buffer (`MAX_RELIABLE_COMMANDS`).
pub const MAX_RELIABLE_COMMANDS: usize = crate::cl_parse::MAX_RELIABLE_COMMANDS;

/// Standard ioquake3 network protocol version (`PROTOCOL_VERSION`).
pub const PROTOCOL_VERSION: i32 = 71;

/// Classic Quake III Arena 1.32b/c legacy network protocol version (`PROTOCOL_LEGACY_VERSION`).
pub const PROTOCOL_LEGACY_VERSION: i32 = 68;

/// Four-byte out-of-band connectionless packet prefix (`-1_i32` little-endian).
pub const OOB_HEADER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Byte offset where `Huff_Compress` / `Huff_Decompress` begins in a `connect` OOB datagram
/// (4-byte `OOB_HEADER` + 8-byte `"connect "` prefix).
pub const CONNECT_HUFF_OFFSET: usize = 12;

/// Master/challenge game name sent in `getchallenge` packets (`GAMENAME_FOR_MASTER`).
pub const GAMENAME_FOR_MASTER: &str = "Quake3Arena";

const MAX_RELIABLE_COMMANDS_I32: i32 = 64;
const MAX_RELIABLE_MASK_I32: i32 = MAX_RELIABLE_COMMANDS_I32 - 1;
const CONNECT_HUFF_SLACK: usize = 512;

/// Client connection lifecycle state (`connstate_t` in `code/qcommon/q_shared.h`).
#[repr(i32)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ConnState {
    /// Client subsystem has not finished initializing (`CA_UNINITIALIZED`).
    #[default]
    Uninitialized = 0,
    /// Not talking to any server (`CA_DISCONNECTED`).
    Disconnected = 1,
    /// Legacy CD-key authorization state (`CA_AUTHORIZING`).
    Authorizing = 2,
    /// Sending `connect` packets to the server (`CA_CONNECTING`).
    Connecting = 3,
    /// Requesting/exchanging a server challenge (`CA_CHALLENGING`).
    Challenging = 4,
    /// `NetChan` established; awaiting gamestate (`CA_CONNECTED`).
    Connected = 5,
    /// Loading level media and cgame VM (`CA_LOADING`).
    Loading = 6,
    /// Gamestate received; awaiting first snapshot frame (`CA_PRIMED`).
    Primed = 7,
    /// Actively rendering and playing in-game (`CA_ACTIVE`).
    Active = 8,
    /// Playing a cinematic or static picture without a server connection (`CA_CINEMATIC`).
    Cinematic = 9,
}

impl TryFrom<i32> for ConnState {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Uninitialized),
            1 => Ok(Self::Disconnected),
            2 => Ok(Self::Authorizing),
            3 => Ok(Self::Connecting),
            4 => Ok(Self::Challenging),
            5 => Ok(Self::Connected),
            6 => Ok(Self::Loading),
            7 => Ok(Self::Primed),
            8 => Ok(Self::Active),
            9 => Ok(Self::Cinematic),
            other => Err(other),
        }
    }
}

/// Wire protocol mode negotiated during the challenge handshake.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProtocolMode {
    /// ioquake3 protocol 71 (`NetChan` packet checksums enabled, no legacy XOR scrambling).
    #[default]
    Ioq3,
    /// Legacy Quake III Arena protocol 68 (`NetChan` `compat = true`, XOR scrambling enabled).
    Legacy68,
}

/// Errors produced by [`ClientConnection`] operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientError {
    /// Reliable command ring buffer is full (`MAX_RELIABLE_COMMANDS` unacknowledged entries).
    ReliableCommandOverflow,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReliableCommandOverflow => f.write_str("Client command overflow"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Server browser metadata parsed from `infoResponse` or `statusResponse` packets
/// (`serverInfo_t` in `code/client/client.h`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerInfoEntry {
    /// Remote server network address.
    pub addr: NetAddr,
    /// Server display hostname (`hostname` / `sv_hostname`).
    pub hostname: String,
    /// Active map name (`mapname`).
    pub map_name: String,
    /// Current connected client count (`clients`).
    pub clients: i32,
    /// Maximum public client slots (`sv_maxclients`).
    pub max_clients: i32,
    /// Gametype numeric identifier (`gametype` / `g_gametype`).
    pub game_type: i32,
    /// Round-trip ping in milliseconds, or `-1` when not yet measured.
    pub ping: i32,
    /// Whether the server enforces `sv_pure` (`pure` / `sv_pure` != 0).
    pub pure: bool,
    /// Whether `PunkBuster` is enabled (`punkbuster` / `sv_punkbuster` != 0).
    pub punkbuster: bool,
}

impl Default for ServerInfoEntry {
    fn default() -> Self {
        Self {
            addr: NetAddr::default(),
            hostname: String::new(),
            map_name: String::new(),
            clients: 0,
            max_clients: 0,
            game_type: 0,
            ping: -1,
            pure: false,
            punkbuster: false,
        }
    }
}

impl ServerInfoEntry {
    /// Parse a Quake III backslash-delimited info string (from `infoResponse` or `statusResponse`)
    /// into a [`ServerInfoEntry`].
    #[must_use]
    pub fn from_info_string(addr: NetAddr, info: &str, default_ping: i32) -> Self {
        let info_bytes = info.as_bytes();
        let hostname = info_str_fallback(info_bytes, b"hostname", b"sv_hostname");
        let map_name = info_str(info_bytes, b"mapname");
        let clients = parse_c_int(&info_str(info_bytes, b"clients"));
        let max_clients = parse_c_int(&info_str(info_bytes, b"sv_maxclients"));
        let game_type = parse_c_int(&info_str_fallback(info_bytes, b"gametype", b"g_gametype"));
        let ping_raw = info_str(info_bytes, b"ping");
        let ping = if ping_raw.is_empty() {
            default_ping
        } else {
            parse_c_int(&ping_raw)
        };
        let pure = parse_c_int(&info_str_fallback(info_bytes, b"pure", b"sv_pure")) != 0;
        let punkbuster = parse_c_int(&info_str_fallback(
            info_bytes,
            b"punkbuster",
            b"sv_punkbuster",
        )) != 0;

        Self {
            addr,
            hostname,
            map_name,
            clients,
            max_clients,
            game_type,
            ping,
            pure,
            punkbuster,
        }
    }

    /// Build a [`ServerInfoEntry`] from a parsed `statusResponse` info string and player list.
    ///
    /// If the info string does not include an explicit `clients` key (typical for `statusResponse`),
    /// `clients` is populated from `players.len()`.
    #[must_use]
    pub fn from_status_response(
        addr: NetAddr,
        info: &str,
        players: &[(i32, i32, String)],
        default_ping: i32,
    ) -> Self {
        let mut entry = Self::from_info_string(addr, info, default_ping);
        if info_str(info.as_bytes(), b"clients").is_empty() {
            entry.clients = i32::try_from(players.len()).unwrap_or(i32::MAX);
        }
        entry
    }
}

/// Decoded out-of-band (connectionless) packet event from [`ClientConnection::handle_oob_packet`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientOobEvent {
    /// Server `challengeResponse` containing the server-assigned challenge number.
    ChallengeResponse(i32),
    /// Server `connectResponse` confirming `NetChan` establishment.
    ConnectResponse,
    /// Server `disconnect` OOB notification with an optional reason string.
    Disconnect(String),
    /// Server `print` OOB message text.
    Print(String),
    /// Server `infoResponse` parsed into a [`ServerInfoEntry`].
    InfoResponse(ServerInfoEntry),
    /// Server `statusResponse` carrying the raw serverinfo string and `(score, ping, name)` players.
    StatusResponse {
        /// Serverinfo backslash-delimited cvar line.
        info: String,
        /// Connected player tuples `(score, ping, name)`.
        players: Vec<(i32, i32, String)>,
    },
    /// Any other unrecognized connectionless packet header line.
    Unknown(String),
}

/// Legacy protocol-68 client-to-server XOR payload encoder (`CL_Netchan_Encode` in
/// `code/client/cl_net_chan.c`).
///
/// Leaves `payload[..CL_ENCODE_START]` (the 12-byte `serverId`, `messageAcknowledge`,
/// `reliableAcknowledge` header) untouched and XOR-scrambles `payload[CL_ENCODE_START..]`
/// using the exact Quake III protocol-68 key schedule seeded with
/// `(challenge ^ server_id ^ server_message_sequence) & 0xff` and `server_cmd`.
pub fn cl_netchan_encode(
    payload: &mut [u8],
    challenge: i32,
    server_id: i32,
    server_message_sequence: i32,
    server_cmd: &str,
) {
    let initial_key = (challenge ^ server_id ^ server_message_sequence).to_le_bytes()[0];
    xor_scramble_from(payload, CL_ENCODE_START, initial_key, server_cmd);
}

/// Legacy protocol-68 server-to-client XOR payload decoder (`CL_Netchan_Decode` in
/// `code/client/cl_net_chan.c`, inverse of `SV_Netchan_Encode` in `code/server/sv_net_chan.c`).
///
/// Leaves `payload[..CL_DECODE_START]` (the 4-byte `reliableAcknowledge` header) untouched and
/// XOR-unscrambles `payload[CL_DECODE_START..]` using the exact Quake III protocol-68 key
/// schedule seeded with `(challenge ^ server_message_sequence) & 0xff` and `reliable_cmd`.
///
/// `_server_id` is accepted for signature symmetry with [`cl_netchan_encode`]; protocol-68
/// `SV_Netchan_Encode` / `CL_Netchan_Decode` seeds the key solely from `challenge` and
/// `server_message_sequence`.
pub fn cl_netchan_decode(
    payload: &mut [u8],
    challenge: i32,
    _server_id: i32,
    server_message_sequence: i32,
    reliable_cmd: &str,
) {
    let initial_key = (challenge ^ server_message_sequence).to_le_bytes()[0];
    xor_scramble_from(payload, CL_DECODE_START, initial_key, reliable_cmd);
}

/// Client connection state machine (`clientConnection_t` in `code/client/client.h`).
#[derive(Debug)]
pub struct ClientConnection {
    /// Current connection lifecycle state (`clc.state`).
    pub state: ConnState,
    /// Target or connected server address (`clc.serverAddress`).
    pub server_addr: Option<NetAddr>,
    /// Active sequenced/fragmented network channel (`clc.netchan`).
    pub netchan: Option<Netchan>,
    /// Active server challenge (or client challenge prior to `challengeResponse`).
    pub challenge: i32,
    /// Timestamp (ms) of the last connection handshake transmission (`clc.connectTime`).
    pub connect_time_ms: i32,
    /// Number of handshake packets transmitted in the current phase (`clc.connectPacketCount`).
    pub connect_packet_count: i32,
    /// 64-slot reliable client-to-server command ring buffer (`clc.reliableCommands`).
    pub reliable_commands: Vec<String>,
    /// Sequence number of the newest queued reliable command (`clc.reliableSequence`).
    pub reliable_sequence: i32,
    /// Highest reliable command sequence acknowledged by the server (`clc.reliableAcknowledge`).
    pub reliable_acknowledge: i32,
    /// Timestamp (ms) of the last packet sent to the server (`clc.lastPacketSentTime`).
    pub last_packet_sent_time: i32,
    /// Timestamp (ms) of the last packet received from the server (`clc.lastPacketTime`).
    pub last_packet_time: i32,
    /// Whether client demo recording is active (`clc.demorecording`).
    pub demo_recording: bool,
    /// Whether client demo playback is active (`clc.demoplaying`).
    pub demo_playing: bool,
    client_challenge: i32,
    qport: u16,
    protocol_mode: ProtocolMode,
    server_message: String,
}

impl Default for ClientConnection {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientConnection {
    /// Create a freshly initialized, disconnected [`ClientConnection`] with a 64-slot
    /// reliable command ring buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: ConnState::Disconnected,
            server_addr: None,
            netchan: None,
            challenge: 0,
            connect_time_ms: 0,
            connect_packet_count: 0,
            reliable_commands: vec![String::new(); MAX_RELIABLE_COMMANDS],
            reliable_sequence: 0,
            reliable_acknowledge: 0,
            last_packet_sent_time: 0,
            last_packet_time: 0,
            demo_recording: false,
            demo_playing: false,
            client_challenge: 0,
            qport: 0,
            protocol_mode: ProtocolMode::Ioq3,
            server_message: String::new(),
        }
    }

    /// Return the most recent `print` message received from the current server (`clc.serverMessage`).
    #[must_use]
    pub fn server_message(&self) -> &str {
        &self.server_message
    }

    /// Return the wire protocol mode negotiated during the challenge handshake.
    #[must_use]
    pub const fn protocol_mode(&self) -> ProtocolMode {
        self.protocol_mode
    }

    /// Return whether the connection is established to a live game server
    /// (`Connected`, `Loading`, `Primed`, or `Active`).
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        matches!(
            self.state,
            ConnState::Connected | ConnState::Loading | ConnState::Primed | ConnState::Active
        )
    }

    /// Begin connecting to `addr` at `now_ms`.
    ///
    /// Resets any prior session state, transitions [`Self::state`] to [`ConnState::Challenging`],
    /// and returns the initial out-of-band `getchallenge` packet bytes ready to transmit.
    #[must_use]
    pub fn begin_connect(&mut self, addr: NetAddr, now_ms: i32) -> Vec<u8> {
        self.reset_to_disconnected();
        let client_challenge = derive_client_challenge(addr, now_ms);
        self.state = ConnState::Challenging;
        self.server_addr = Some(addr);
        self.client_challenge = client_challenge;
        self.challenge = client_challenge;
        self.connect_time_ms = now_ms;
        self.connect_packet_count = 1;
        self.last_packet_sent_time = now_ms;
        build_getchallenge_packet(client_challenge)
    }

    /// Check whether a connection handshake packet should be sent or retransmitted
    /// (`CL_CheckForResend` in `code/client/cl_main.c`).
    ///
    /// - In [`ConnState::Challenging`]: retransmits `getchallenge` every [`RETRANSMIT_TIMEOUT`] ms.
    /// - In [`ConnState::Connecting`]: transmits (immediately after `challengeResponse`, then every
    ///   [`RETRANSMIT_TIMEOUT`] ms) a Huffman-compressed `connect "<userinfo>"` OOB packet with
    ///   `protocol`, `qport`, and `challenge` injected into `userinfo`.
    /// - Returns `None` during demo playback, outside `Challenging`/`Connecting`, or before
    ///   [`RETRANSMIT_TIMEOUT`] ms have elapsed since the previous attempt.
    #[must_use]
    pub fn check_for_resend(&mut self, now_ms: i32, userinfo: &str, qport: u16) -> Option<Vec<u8>> {
        if self.demo_playing {
            return None;
        }
        if !matches!(self.state, ConnState::Challenging | ConnState::Connecting) {
            return None;
        }
        if self.connect_packet_count > 0
            && now_ms.wrapping_sub(self.connect_time_ms) < RETRANSMIT_TIMEOUT
        {
            return None;
        }

        self.connect_time_ms = now_ms;
        self.connect_packet_count = self.connect_packet_count.saturating_add(1);
        self.last_packet_sent_time = now_ms;

        match self.state {
            ConnState::Challenging => Some(build_getchallenge_packet(self.client_challenge)),
            ConnState::Connecting => {
                self.qport = qport;
                let protocol = match self.protocol_mode {
                    ProtocolMode::Ioq3 => PROTOCOL_VERSION,
                    ProtocolMode::Legacy68 => PROTOCOL_LEGACY_VERSION,
                };
                Some(build_connect_packet(
                    userinfo,
                    protocol,
                    qport,
                    self.challenge,
                ))
            }
            _ => None,
        }
    }

    /// Process an incoming out-of-band (`0xffffffff`-prefixed) connectionless datagram
    /// (`CL_ConnectionlessPacket` in `code/client/cl_main.c`).
    ///
    /// Returns `None` if `payload` does not carry the 4-byte [`OOB_HEADER`] prefix, is empty,
    /// or fails handshake state / source-address / challenge validation.
    pub fn handle_oob_packet(
        &mut self,
        payload: &[u8],
        from: NetAddr,
        now_ms: i32,
    ) -> Option<ClientOobEvent> {
        if payload.len() < OOB_HEADER.len() || payload[..OOB_HEADER.len()] != OOB_HEADER {
            return None;
        }

        self.last_packet_time = now_ms;

        let mut msg = Msg::from_bytes(payload);
        msg.begin_reading_oob();
        let _ = msg.read_long();

        let header_line = msg.read_string_line();
        let header_trimmed = header_line.trim_end_matches('\r');

        let mut cmd = CmdSystem::new();
        cmd.tokenize_string(Some(header_trimmed.as_bytes()));
        if cmd.argc() == 0 {
            return None;
        }

        let command = String::from_utf8_lossy(cmd.argv(0)).into_owned();

        if command.eq_ignore_ascii_case("challengeResponse") {
            return self.handle_challenge_response(&cmd, from, now_ms);
        }
        if command.eq_ignore_ascii_case("connectResponse") {
            return self.handle_connect_response(&cmd, from, now_ms);
        }
        if command.eq_ignore_ascii_case("disconnect") {
            return self.handle_disconnect_oob(&cmd, &mut msg, from);
        }
        if command.eq_ignore_ascii_case("print") {
            return Some(self.handle_print_oob(&cmd, &mut msg, from));
        }
        if command.eq_ignore_ascii_case("infoResponse") {
            return Some(Self::handle_info_response(&cmd, &mut msg, from));
        }
        if command.eq_ignore_ascii_case("statusResponse") {
            return Some(Self::handle_status_response(&mut msg));
        }

        Some(ClientOobEvent::Unknown(header_trimmed.to_string()))
    }

    /// Queue a reliable client-to-server command in the 64-slot ring buffer
    /// (`CL_AddReliableCommand` in `code/client/cl_main.c`).
    ///
    /// Returns the assigned reliable command sequence number on success.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::ReliableCommandOverflow`] if [`MAX_RELIABLE_COMMANDS`] commands
    /// are already unacknowledged, preserving all queued unacknowledged entries untouched.
    pub fn add_reliable_command(&mut self, cmd: &str) -> Result<i32, ClientError> {
        let unacknowledged = self
            .reliable_sequence
            .wrapping_sub(self.reliable_acknowledge);
        if unacknowledged >= MAX_RELIABLE_COMMANDS_I32 {
            return Err(ClientError::ReliableCommandOverflow);
        }

        if self.reliable_commands.len() != MAX_RELIABLE_COMMANDS {
            self.reliable_commands
                .resize(MAX_RELIABLE_COMMANDS, String::new());
        }

        let next_seq = self.reliable_sequence.wrapping_add(1);
        let slot = reliable_slot(next_seq);
        if let Some(entry) = self.reliable_commands.get_mut(slot) {
            entry.clear();
            entry.push_str(truncate_reliable_cmd(cmd));
        }
        self.reliable_sequence = next_seq;
        Ok(next_seq)
    }

    /// Return all unacknowledged reliable commands in ascending sequence order `(seq, text)`.
    #[must_use]
    pub fn unacknowledged_reliable_commands(&self) -> Vec<(i32, &str)> {
        let diff = self
            .reliable_sequence
            .wrapping_sub(self.reliable_acknowledge);
        if diff <= 0 {
            return Vec::new();
        }
        let count = diff.min(MAX_RELIABLE_COMMANDS_I32);
        let start = self.reliable_sequence.wrapping_sub(count).wrapping_add(1);
        let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for offset in 0..count {
            let seq = start.wrapping_add(offset);
            let slot = reliable_slot(seq);
            if let Some(cmd) = self.reliable_commands.get(slot) {
                out.push((seq, cmd.as_str()));
            }
        }
        out
    }

    /// Advance [`Self::reliable_acknowledge`] to `ack` when the server acknowledges commands.
    ///
    /// Ignores stale acknowledgements (`ack <= reliable_acknowledge`) and clamps acknowledgements
    /// past [`Self::reliable_sequence`] to [`Self::reliable_sequence`].
    pub fn acknowledge_reliable(&mut self, ack: i32) {
        if ack.wrapping_sub(self.reliable_acknowledge) > 0 {
            if self.reliable_sequence.wrapping_sub(ack) >= 0 {
                self.reliable_acknowledge = ack;
            } else {
                self.reliable_acknowledge = self.reliable_sequence;
            }
        }
    }

    /// Disconnect from the current server or demo (`CL_Disconnect` in `code/client/cl_main.c`).
    ///
    /// If actively connected to a server (and not playing a demo), emits a `"disconnect"`
    /// reliable command (returned as `Some("disconnect")`) before resetting the connection state
    /// back to [`ConnState::Disconnected`].
    pub fn disconnect(&mut self) -> Option<String> {
        let emitted = if self.is_connected() && !self.demo_playing {
            // Mirror `CL_AddReliableCommand("disconnect", qtrue)` prior to wiping `clc`.
            self.push_disconnect_reliable();
            Some(String::from("disconnect"))
        } else {
            None
        };

        self.reset_to_disconnected();
        emitted
    }

    fn push_disconnect_reliable(&mut self) {
        let unacknowledged = self
            .reliable_sequence
            .wrapping_sub(self.reliable_acknowledge);
        if unacknowledged > MAX_RELIABLE_COMMANDS_I32 {
            return;
        }
        if self.reliable_commands.len() != MAX_RELIABLE_COMMANDS {
            self.reliable_commands
                .resize(MAX_RELIABLE_COMMANDS, String::new());
        }
        let next_seq = self.reliable_sequence.wrapping_add(1);
        let slot = reliable_slot(next_seq);
        if let Some(entry) = self.reliable_commands.get_mut(slot) {
            entry.clear();
            entry.push_str("disconnect");
        }
        self.reliable_sequence = next_seq;
    }

    fn reset_to_disconnected(&mut self) {
        self.state = ConnState::Disconnected;
        self.server_addr = None;
        self.netchan = None;
        self.challenge = 0;
        self.connect_time_ms = 0;
        self.connect_packet_count = 0;
        self.reliable_commands.clear();
        self.reliable_commands
            .resize(MAX_RELIABLE_COMMANDS, String::new());
        self.reliable_sequence = 0;
        self.reliable_acknowledge = 0;
        self.last_packet_sent_time = 0;
        self.last_packet_time = 0;
        self.demo_recording = false;
        self.demo_playing = false;
        self.client_challenge = 0;
        self.qport = 0;
        self.protocol_mode = ProtocolMode::Ioq3;
        self.server_message.clear();
    }

    fn handle_challenge_response(
        &mut self,
        cmd: &CmdSystem,
        from: NetAddr,
        now_ms: i32,
    ) -> Option<ClientOobEvent> {
        if self.state != ConnState::Challenging {
            return None;
        }

        let server_challenge = parse_strict_i32(cmd.argv(1))?;
        let client_echo_raw = cmd.argv(2);
        let client_echo = if client_echo_raw.is_empty() {
            None
        } else {
            parse_strict_i32(client_echo_raw)
        };

        let ver_raw = cmd.argv(3);
        let protocol_mode = if ver_raw.is_empty() {
            ProtocolMode::Legacy68
        } else if parse_strict_i32(ver_raw) == Some(PROTOCOL_VERSION) {
            ProtocolMode::Ioq3
        } else {
            ProtocolMode::Legacy68
        };

        match protocol_mode {
            ProtocolMode::Legacy68 => {
                let from_expected = self
                    .server_addr
                    .is_some_and(|expected| NetAdr::compare_adr(from, expected));
                if !from_expected && client_echo != Some(self.client_challenge) {
                    return None;
                }
            }
            ProtocolMode::Ioq3 => {
                if client_echo != Some(self.client_challenge) {
                    return None;
                }
            }
        }

        self.protocol_mode = protocol_mode;
        self.challenge = server_challenge;
        self.state = ConnState::Connecting;
        self.connect_packet_count = 0;
        self.connect_time_ms = now_ms.saturating_sub(RETRANSMIT_TIMEOUT);
        self.server_addr = Some(from);

        Some(ClientOobEvent::ChallengeResponse(server_challenge))
    }

    fn handle_connect_response(
        &mut self,
        cmd: &CmdSystem,
        from: NetAddr,
        now_ms: i32,
    ) -> Option<ClientOobEvent> {
        if self.state >= ConnState::Connected || self.state != ConnState::Connecting {
            return None;
        }

        let expected = self.server_addr?;
        if !NetAdr::compare_adr(from, expected) {
            return None;
        }

        if self.protocol_mode == ProtocolMode::Ioq3 {
            let echoed = parse_strict_i32(cmd.argv(1))?;
            if echoed != self.challenge {
                return None;
            }
        }

        let compat = self.protocol_mode == ProtocolMode::Legacy68;
        let mut chan = NetChan::new();
        chan.setup(
            NetSrc::Client,
            from,
            i32::from(self.qport),
            self.challenge,
            compat,
        );
        self.netchan = Some(chan);
        self.state = ConnState::Connected;
        self.last_packet_sent_time = now_ms.saturating_sub(9999);

        Some(ClientOobEvent::ConnectResponse)
    }

    fn handle_disconnect_oob(
        &mut self,
        cmd: &CmdSystem,
        msg: &mut Msg,
        from: NetAddr,
    ) -> Option<ClientOobEvent> {
        if let Some(expected) = self.server_addr
            && !NetAdr::compare_adr(from, expected)
        {
            return None;
        }

        let reason = if cmd.argc() > 1 {
            String::from_utf8_lossy(&cmd.args()).into_owned()
        } else {
            msg.read_string().trim_end_matches(['\r', '\n']).to_string()
        };

        if self.server_addr.is_some() {
            self.reset_to_disconnected();
        }

        Some(ClientOobEvent::Disconnect(reason))
    }

    fn handle_print_oob(
        &mut self,
        cmd: &CmdSystem,
        msg: &mut Msg,
        from: NetAddr,
    ) -> ClientOobEvent {
        let body = msg.read_string();
        let text = if !body.is_empty() {
            body
        } else if cmd.argc() > 1 {
            String::from_utf8_lossy(&cmd.args()).into_owned()
        } else {
            String::new()
        };

        if self
            .server_addr
            .is_some_and(|expected| NetAdr::compare_adr(from, expected))
        {
            self.server_message.clone_from(&text);
        }

        ClientOobEvent::Print(text)
    }

    fn handle_info_response(cmd: &CmdSystem, msg: &mut Msg, from: NetAddr) -> ClientOobEvent {
        let body = msg.read_string();
        let info = if !body.is_empty() {
            body
        } else if cmd.argc() > 1 {
            String::from_utf8_lossy(&cmd.args()).into_owned()
        } else {
            String::new()
        };
        let entry =
            ServerInfoEntry::from_info_string(from, info.trim_end_matches(['\r', '\n']), -1);
        ClientOobEvent::InfoResponse(entry)
    }

    fn handle_status_response(msg: &mut Msg) -> ClientOobEvent {
        let info = msg.read_string_line().trim_end_matches('\r').to_string();
        let mut players = Vec::new();
        loop {
            let line = msg.read_string_line();
            let trimmed = line.trim_end_matches('\r');
            if trimmed.is_empty() {
                break;
            }
            if let Some(player) = parse_status_player_line(trimmed) {
                players.push(player);
            }
        }
        ClientOobEvent::StatusResponse { info, players }
    }
}

/// Build an uncompressed `0xffffffff`-prefixed out-of-band text datagram (`NET_OutOfBandPrint`).
#[must_use]
pub fn build_oob_print(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut packet = Vec::with_capacity(OOB_HEADER.len() + bytes.len());
    packet.extend_from_slice(&OOB_HEADER);
    packet.extend_from_slice(bytes);
    packet
}

/// Build a `getchallenge` OOB packet (`getchallenge <client_challenge> Quake3Arena`).
#[must_use]
pub fn build_getchallenge_packet(client_challenge: i32) -> Vec<u8> {
    build_oob_print(&format!(
        "getchallenge {client_challenge} {GAMENAME_FOR_MASTER}"
    ))
}

/// Build a Huffman-compressed `connect "<userinfo>"` OOB packet (`NET_OutOfBandData` with
/// `Huff_Compress(&mbuf, 12)`).
#[must_use]
pub fn build_connect_packet(userinfo: &str, protocol: i32, qport: u16, challenge: i32) -> Vec<u8> {
    let mut info = userinfo.as_bytes().to_vec();
    if info.len() >= MAX_INFO_STRING {
        info.truncate(MAX_INFO_STRING - 1);
    }

    let protocol_str = protocol.to_string();
    let qport_str = qport.to_string();
    let challenge_str = challenge.to_string();

    let _ = info_set_value_for_key(&mut info, b"protocol", protocol_str.as_bytes());
    let _ = info_set_value_for_key(&mut info, b"qport", qport_str.as_bytes());
    let _ = info_set_value_for_key(&mut info, b"challenge", challenge_str.as_bytes());

    let raw_len = OOB_HEADER.len() + b"connect \"".len() + info.len() + 1;
    let buf_len = raw_len
        .saturating_add(CONNECT_HUFF_SLACK)
        .max(MAX_PACKETLEN);
    let mut buf = vec![0_u8; buf_len];

    let mut cursor = 0_usize;
    buf[cursor..cursor + OOB_HEADER.len()].copy_from_slice(&OOB_HEADER);
    cursor += OOB_HEADER.len();
    let prefix = b"connect \"";
    buf[cursor..cursor + prefix.len()].copy_from_slice(prefix);
    cursor += prefix.len();
    buf[cursor..cursor + info.len()].copy_from_slice(&info);
    cursor += info.len();
    buf[cursor] = b'"';
    cursor += 1;

    let compressed_len = huff_compress(&mut buf, CONNECT_HUFF_OFFSET, cursor);
    buf.truncate(compressed_len.min(buf.len()));
    buf
}

fn c_str_bytes(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

fn xor_scramble_from(payload: &mut [u8], start: usize, initial_key: u8, key_cmd: &str) {
    if payload.len() <= start {
        return;
    }
    let cmd_bytes = c_str_bytes(key_cmd.as_bytes());
    let mut index = 0_usize;
    let mut key = initial_key;

    for (i, byte) in payload.iter_mut().enumerate().skip(start) {
        if !cmd_bytes.is_empty() {
            if index >= cmd_bytes.len() {
                index = 0;
            }
            if let Some(&ch) = cmd_bytes.get(index) {
                let sanitized = if ch > 127 || ch == b'%' { b'.' } else { ch };
                key ^= sanitized << (i & 1);
                index += 1;
            }
        }
        *byte ^= key;
    }
}

fn derive_client_challenge(addr: NetAddr, now_ms: i32) -> i32 {
    let mut hash = u32::from_ne_bytes(now_ms.to_ne_bytes()) ^ 0x51a3_c0de;
    for byte in addr.ip {
        hash = hash.wrapping_mul(16_777_619) ^ u32::from(byte);
    }
    hash = hash.wrapping_mul(16_777_619) ^ u32::from(addr.port);
    let challenge = hash.cast_signed();
    if challenge == 0 { 1 } else { challenge }
}

fn reliable_slot(sequence: i32) -> usize {
    usize::try_from(sequence & MAX_RELIABLE_MASK_I32).unwrap_or(0)
}

fn truncate_reliable_cmd(cmd: &str) -> &str {
    let max_len = MAX_STRING_CHARS - 1;
    if cmd.len() <= max_len {
        return cmd;
    }
    let mut end = max_len;
    while end > 0 && !cmd.is_char_boundary(end) {
        end -= 1;
    }
    &cmd[..end]
}

fn info_str(info: &[u8], key: &[u8]) -> String {
    info_value_for_key(info, key)
        .map_or_default(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn info_str_fallback(info: &[u8], primary: &[u8], fallback: &[u8]) -> String {
    let value = info_str(info, primary);
    if value.is_empty() {
        info_str(info, fallback)
    } else {
        value
    }
}

fn parse_strict_i32(bytes: &[u8]) -> Option<i32> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    text.parse::<i32>().ok()
}

fn parse_c_int(s: &str) -> i32 {
    let bytes = s.as_bytes();
    let mut i = 0_usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut sign = 1_i32;
    if i < bytes.len() {
        if bytes[i] == b'-' {
            sign = -1;
            i += 1;
        } else if bytes[i] == b'+' {
            i += 1;
        }
    }
    let mut value = 0_i32;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        value = value
            .wrapping_mul(10)
            .wrapping_add(i32::from(bytes[i] - b'0'));
        i += 1;
    }
    value.wrapping_mul(sign)
}

fn parse_status_player_line(line: &str) -> Option<(i32, i32, String)> {
    let s = line.trim();
    if s.is_empty() {
        return None;
    }
    let score_end = s.find(|c: char| c.is_ascii_whitespace())?;
    let score = s[..score_end].parse::<i32>().ok()?;
    let rest = s[score_end..].trim_start();
    let (ping_str, name_part) = match rest.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&rest[..idx], rest[idx..].trim_start()),
        None => (rest, ""),
    };
    let ping = ping_str.parse::<i32>().ok()?;
    let name = name_part
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(name_part)
        .to_string();
    Some((score, ping, name))
}
