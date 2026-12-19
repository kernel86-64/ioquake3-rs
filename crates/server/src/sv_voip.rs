//! Server-side ioquake3 Protocol 71 `VoIP` packet framing and routing
//! (`SV_UserVoip`, `SV_WriteVoipToClient`, `SV_Voip_f`, `Com_IsVoipTarget`).
//!
//! Implements the authentic ioquake3 Opus `VoIP` wire layout (`clc_voipOpus = 7`,
//! `svc_voipOpus = 10`, `VOIP_SPATIAL = 0x01`, `VOIP_DIRECT = 0x02`, `VOIP_FLAGCNT = 2`)
//! with per-recipient target bitmask filtering, mute/ignore tables, and bounded
//! per-client outbound queues (`VOIP_QUEUE_LENGTH = 64`).

use std::collections::VecDeque;
use std::fmt;

use ioq3_qcommon::msg::Msg;

use crate::sv_ccmds::MAX_CLIENTS;

/// Client-to-server opcode for legacy Speex `VoIP` packets (`clc_voipSpeex` in `qcommon.h`).
pub const CLC_VOIP_SPEEX: i32 = 6;

/// Client-to-server opcode for Opus `VoIP` packets (`clc_voipOpus` in `qcommon.h`).
pub const CLC_VOIP_OPUS: i32 = 7;

/// Server-to-client opcode for legacy Speex `VoIP` packets (`svc_voipSpeex` in `qcommon.h`).
pub const SVC_VOIP_SPEEX: i32 = 9;

/// Server-to-client opcode for Opus `VoIP` packets (`svc_voipOpus` in `qcommon.h`).
pub const SVC_VOIP_OPUS: i32 = 10;

/// Spatialized (3D positional) `VoIP` packet flag (`VOIP_SPATIAL` in `q_shared.h`).
pub const VOIP_SPATIAL: i32 = 0x01;

/// Direct (non-spatialized) `VoIP` packet flag (`VOIP_DIRECT` in `q_shared.h`).
pub const VOIP_DIRECT: i32 = 0x02;

/// Number of `VoIP` flag bits written in `SVC_VOIP_OPUS` (`VOIP_FLAGCNT` in `q_shared.h`).
pub const VOIP_FLAGCNT: i32 = 2;

/// Mask of valid `VoIP` flag bits (`VOIP_SPATIAL | VOIP_DIRECT`).
pub const VOIP_FLAGS_MASK: i32 = VOIP_SPATIAL | VOIP_DIRECT;

/// Authentic ioquake3 `sv_voipProtocol` / `cl_voipProtocol` identifier (`"opus"`).
pub const VOIP_PROTOCOL_OPUS: &str = "opus";

/// Number of bytes in the client target bitmask (`(MAX_CLIENTS + 7) / 8 = 8`).
pub const VOIP_TARGET_BYTES: usize = MAX_CLIENTS.div_ceil(8);

/// Maximum encoded `VoIP` payload bytes accepted per packet (`voipServerPacket_t::data[4000]`).
pub const VOIP_MAX_PACKET_BYTES: usize = 4000;

/// Maximum queued outbound `VoIP` packets per client (`VOIP_QUEUE_LENGTH = 64` in `server.h`).
pub const VOIP_QUEUE_LENGTH: usize = 64;

/// Enable/disable state for server-side `VoIP` routing (`sv_voip`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum VoipMode {
    /// `VoIP` routing disabled (`sv_voip 0`).
    Disabled,
    /// `VoIP` routing enabled (`sv_voip 1`, `sv_voipProtocol "opus"`).
    #[default]
    Enabled,
}

impl VoipMode {
    /// Convert to `"0"` or `"1"` for the `sv_voip` cvar.
    #[must_use]
    pub const fn as_cvar_str(self) -> &'static str {
        match self {
            Self::Disabled => "0",
            Self::Enabled => "1",
        }
    }

    /// Return `true` when `VoIP` is enabled.
    #[must_use]
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }

    /// Parse a Quake III integer cvar value (`0` = disabled, non-zero = enabled).
    #[must_use]
    pub const fn from_cvar_int(val: i32) -> Self {
        if val == 0 {
            Self::Disabled
        } else {
            Self::Enabled
        }
    }
}

/// Whether a connected client supports Protocol 71 Opus `VoIP` (`client_t::hasVoip`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum ClientVoipCapability {
    /// Client does not support Opus `VoIP` (legacy protocol 68 or `cl_voip 0`).
    #[default]
    Unsupported,
    /// Client supports Protocol 71 Opus `VoIP` (`cl_voipProtocol == "opus"`).
    Opus,
}

/// Errors produced while decoding `CLC_VOIP_OPUS` or `SVC_VOIP_OPUS` wire messages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VoipWireError {
    /// Bitstream ended before all header or payload fields were read.
    Truncated,
    /// Packet declared a negative or oversized payload length (`> VOIP_MAX_PACKET_BYTES`).
    InvalidPayloadLength(i32),
    /// Packet declared an out-of-range sender slot (`< 0`).
    InvalidSender(i32),
    /// Packet declared an invalid field value (negative generation/frames/flags).
    InvalidHeaderField(&'static str, i32),
}

impl fmt::Display for VoipWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated VoIP wire message"),
            Self::InvalidPayloadLength(len) => {
                write!(
                    f,
                    "invalid VoIP payload length {len} (expected 0..={VOIP_MAX_PACKET_BYTES})"
                )
            }
            Self::InvalidSender(sender) => write!(f, "invalid VoIP sender client slot {sender}"),
            Self::InvalidHeaderField(field, val) => {
                write!(f, "invalid VoIP header field {field}={val}")
            }
        }
    }
}

impl std::error::Error for VoipWireError {}

/// Decoded client-to-server `CLC_VOIP_OPUS` packet (`CL_WritePacket` / `SV_UserVoip`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientVoipPacket {
    /// Talk-spurt generation counter (`1..=255`; bumped on silence/restart).
    pub generation: u8,
    /// Frame sequence counter within the current generation.
    pub sequence: i32,
    /// Number of 20 ms frames carried by this packet (`1..=3`).
    pub frames: u8,
    /// 64-client recipient bitmask (`clc.voipTargets[8]`).
    pub targets: [u8; VOIP_TARGET_BYTES],
    /// Packet flags (`VOIP_SPATIAL` / `VOIP_DIRECT`).
    pub flags: u8,
    /// Encoded audio payload bytes (`<= VOIP_MAX_PACKET_BYTES`).
    pub data: Vec<u8>,
}

impl ClientVoipPacket {
    /// Write the complete `CLC_VOIP_OPUS` command (opcode + body) into `msg`.
    pub fn write_to_msg(&self, msg: &mut Msg) {
        msg.write_byte(CLC_VOIP_OPUS);
        self.write_body_to_msg(msg);
    }

    /// Write the `CLC_VOIP_OPUS` payload fields (after the opcode byte) into `msg`.
    pub fn write_body_to_msg(&self, msg: &mut Msg) {
        let len = self.data.len().min(VOIP_MAX_PACKET_BYTES);
        let len_i32 = i32::try_from(len).unwrap_or(0);
        msg.write_byte(i32::from(self.generation));
        msg.write_long(self.sequence);
        msg.write_byte(i32::from(self.frames));
        msg.write_data(&self.targets);
        msg.write_byte(i32::from(self.flags));
        msg.write_short(len_i32);
        msg.write_data(&self.data[..len]);
    }

    /// Read a `CLC_VOIP_OPUS` / `CLC_VOIP_SPEEX` body (after the opcode byte) from `msg`.
    ///
    /// Matches `SV_UserVoip` in `code/server/sv_client.c`. Oversized packets are drained
    /// cleanly from the bitstream before returning [`VoipWireError::InvalidPayloadLength`]
    /// so subsequent commands in the same packet remain aligned if inspected.
    ///
    /// # Errors
    ///
    /// Returns [`VoipWireError`] if the message ends early or declares an invalid header
    /// or payload size.
    pub fn read_body_from_msg(msg: &mut Msg) -> Result<Self, VoipWireError> {
        let generation_raw = msg.read_byte();
        let sequence = msg.read_long();
        let frames_raw = msg.read_byte();
        let mut targets = [0_u8; VOIP_TARGET_BYTES];
        msg.read_data(&mut targets);
        let flags_raw = msg.read_byte();
        let packet_size = msg.read_short();

        if msg.readcount() > msg.cursize() {
            return Err(VoipWireError::Truncated);
        }

        let Ok(generation) = u8::try_from(generation_raw) else {
            return Err(VoipWireError::InvalidHeaderField(
                "generation",
                generation_raw,
            ));
        };
        let Ok(frames) = u8::try_from(frames_raw) else {
            return Err(VoipWireError::InvalidHeaderField("frames", frames_raw));
        };
        let Ok(flags) = u8::try_from(flags_raw) else {
            return Err(VoipWireError::InvalidHeaderField("flags", flags_raw));
        };

        let Ok(len) = usize::try_from(packet_size) else {
            return Err(VoipWireError::InvalidPayloadLength(packet_size));
        };
        if len > VOIP_MAX_PACKET_BYTES {
            let mut remaining = len;
            let mut scratch = [0_u8; 256];
            while remaining > 0 {
                let step = remaining.min(scratch.len());
                msg.read_data(&mut scratch[..step]);
                if msg.readcount() > msg.cursize() {
                    return Err(VoipWireError::Truncated);
                }
                remaining -= step;
            }
            return Err(VoipWireError::InvalidPayloadLength(packet_size));
        }

        let mut data = vec![0_u8; len];
        msg.read_data(&mut data);
        if msg.readcount() > msg.cursize() {
            return Err(VoipWireError::Truncated);
        }

        Ok(Self {
            generation,
            sequence,
            frames,
            targets,
            flags,
            data,
        })
    }
}

/// Server-to-client `SVC_VOIP_OPUS` packet (`SV_WriteVoipToClient` / `CL_ParseVoip`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerVoipPacket {
    /// Client slot index (`0..MAX_CLIENTS`) of the speaker.
    pub sender: u16,
    /// Talk-spurt generation counter (`1..=255`).
    pub generation: u8,
    /// Frame sequence counter within the generation.
    pub sequence: i32,
    /// Number of 20 ms frames carried by this packet.
    pub frames: u8,
    /// Delivery flags (`VOIP_SPATIAL`, `VOIP_DIRECT`, or both; 2-bit wire field).
    pub flags: i32,
    /// Encoded audio payload bytes (`<= VOIP_MAX_PACKET_BYTES`).
    pub data: Vec<u8>,
}

impl ServerVoipPacket {
    /// Write the complete `SVC_VOIP_OPUS` command (opcode + header + payload) into `msg`.
    ///
    /// Exact field order from `SV_WriteVoipToClient` (`code/server/sv_snapshot.c`):
    /// `svc_voipOpus (byte)`, `sender (short)`, `generation (byte)`, `sequence (long)`,
    /// `frames (byte)`, `len (short)`, `flags (2 bits / VOIP_FLAGCNT)`, `data (len bytes)`.
    pub fn write_to_msg(&self, msg: &mut Msg) {
        let len = self.data.len().min(VOIP_MAX_PACKET_BYTES);
        let len_i32 = i32::try_from(len).unwrap_or(0);
        msg.write_byte(SVC_VOIP_OPUS);
        msg.write_short(i32::from(self.sender));
        msg.write_byte(i32::from(self.generation));
        msg.write_long(self.sequence);
        msg.write_byte(i32::from(self.frames));
        msg.write_short(len_i32);
        let _ = msg.write_bits(self.flags & VOIP_FLAGS_MASK, VOIP_FLAGCNT);
        msg.write_data(&self.data[..len]);
    }

    /// Read an `SVC_VOIP_OPUS` / `SVC_VOIP_SPEEX` body (after the opcode byte) from `msg`.
    ///
    /// Matches `CL_ParseVoip` in `code/client/cl_parse.c`.
    ///
    /// # Errors
    ///
    /// Returns [`VoipWireError`] if the message ends early or contains invalid fields.
    pub fn read_body_from_msg(msg: &mut Msg) -> Result<Self, VoipWireError> {
        let sender_raw = msg.read_short();
        let generation_raw = msg.read_byte();
        let sequence = msg.read_long();
        let frames_raw = msg.read_byte();
        let packet_size = msg.read_short();
        let Ok(flags) = msg.read_bits(VOIP_FLAGCNT) else {
            return Err(VoipWireError::Truncated);
        };

        if msg.readcount() > msg.cursize() {
            return Err(VoipWireError::Truncated);
        }

        let Ok(sender) = u16::try_from(sender_raw) else {
            return Err(VoipWireError::InvalidSender(sender_raw));
        };
        let Ok(generation) = u8::try_from(generation_raw) else {
            return Err(VoipWireError::InvalidHeaderField(
                "generation",
                generation_raw,
            ));
        };
        let Ok(frames) = u8::try_from(frames_raw) else {
            return Err(VoipWireError::InvalidHeaderField("frames", frames_raw));
        };

        let Ok(len) = usize::try_from(packet_size) else {
            return Err(VoipWireError::InvalidPayloadLength(packet_size));
        };
        if len > VOIP_MAX_PACKET_BYTES {
            let mut remaining = len;
            let mut scratch = [0_u8; 256];
            while remaining > 0 {
                let step = remaining.min(scratch.len());
                msg.read_data(&mut scratch[..step]);
                if msg.readcount() > msg.cursize() {
                    return Err(VoipWireError::Truncated);
                }
                remaining -= step;
            }
            return Err(VoipWireError::InvalidPayloadLength(packet_size));
        }

        let mut data = vec![0_u8; len];
        msg.read_data(&mut data);
        if msg.readcount() > msg.cursize() {
            return Err(VoipWireError::Truncated);
        }

        Ok(Self {
            sender,
            generation,
            sequence,
            frames,
            flags: flags & VOIP_FLAGS_MASK,
            data,
        })
    }
}

/// Check whether `client_num` is targeted in a `VoIP` recipient bitmask (`Com_IsVoipTarget`).
///
/// When `client_num < 0`, returns `true` if **any** target bit is set.
#[must_use]
pub fn is_voip_target(targets: &[u8], client_num: i32) -> bool {
    if client_num < 0 {
        return targets.iter().any(|&b| b != 0);
    }
    let Ok(slot) = usize::try_from(client_num) else {
        return false;
    };
    let byte_idx = slot >> 3;
    let bit_mask = 1_u8 << (slot & 7);
    targets
        .get(byte_idx)
        .is_some_and(|&byte| (byte & bit_mask) != 0)
}

/// Set the target bit for `client_num` (`0..MAX_CLIENTS`) in a `VoIP` target bitmask.
pub fn set_voip_target(targets: &mut [u8; VOIP_TARGET_BYTES], client_num: usize) {
    if client_num >= MAX_CLIENTS {
        return;
    }
    let byte_idx = client_num >> 3;
    let bit_mask = 1_u8 << (client_num & 7);
    if let Some(byte) = targets.get_mut(byte_idx) {
        *byte |= bit_mask;
    }
}

/// Per-client server-side `VoIP` state (`client_t` `VoIP` fields in `server.h`).
#[derive(Clone, Debug)]
struct ClientVoipSlot {
    capability: ClientVoipCapability,
    mute_all: bool,
    ignore_from: [bool; MAX_CLIENTS],
    queue: VecDeque<ServerVoipPacket>,
}

impl Default for ClientVoipSlot {
    fn default() -> Self {
        Self {
            capability: ClientVoipCapability::Unsupported,
            mute_all: false,
            ignore_from: [false; MAX_CLIENTS],
            queue: VecDeque::with_capacity(VOIP_QUEUE_LENGTH),
        }
    }
}

impl ClientVoipSlot {
    fn reset(&mut self) {
        self.capability = ClientVoipCapability::Unsupported;
        self.mute_all = false;
        self.ignore_from.fill(false);
        self.queue.clear();
    }
}

/// Server-side `VoIP` router and per-client outbound packet queue (`sv_voip`).
#[derive(Clone, Debug)]
pub struct ServerVoip {
    mode: VoipMode,
    clients: Vec<ClientVoipSlot>,
}

impl ServerVoip {
    /// Create a new `ServerVoip` router for `max_clients` slots (`1..=MAX_CLIENTS`).
    #[must_use]
    pub fn new(max_clients: usize, mode: VoipMode) -> Self {
        let count = max_clients.clamp(1, MAX_CLIENTS);
        Self {
            mode,
            clients: vec![ClientVoipSlot::default(); count],
        }
    }

    /// Return the current `VoIP` enable/disable mode (`sv_voip`).
    #[must_use]
    pub const fn mode(&self) -> VoipMode {
        self.mode
    }

    /// Return `true` when `sv_voip` is enabled.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.mode.is_enabled()
    }

    /// Update the server `VoIP` mode (`sv_voip`). Disabling flushes all queued packets.
    pub fn set_mode(&mut self, mode: VoipMode) {
        self.mode = mode;
        if !mode.is_enabled() {
            for slot in &mut self.clients {
                slot.queue.clear();
            }
        }
    }

    /// Advertised `sv_voipProtocol` string (`"opus"` when enabled, `""` when disabled).
    #[must_use]
    pub const fn protocol(&self) -> &'static str {
        if self.mode.is_enabled() {
            VOIP_PROTOCOL_OPUS
        } else {
            ""
        }
    }

    /// Optional `voip` key for `infoResponse` (`ServerInfo::voip`).
    #[must_use]
    pub fn info_protocol(&self) -> Option<String> {
        self.mode
            .is_enabled()
            .then(|| VOIP_PROTOCOL_OPUS.to_owned())
    }

    /// Record whether client `slot` negotiated Protocol 71 Opus `VoIP` (`hasVoip`).
    pub fn set_client_capability(&mut self, slot: usize, capability: ClientVoipCapability) {
        if let Some(entry) = self.clients.get_mut(slot) {
            entry.capability = capability;
            if capability == ClientVoipCapability::Unsupported {
                entry.queue.clear();
            }
        }
    }

    /// Return whether client `slot` supports Opus `VoIP`.
    #[must_use]
    pub fn client_has_voip(&self, slot: usize) -> bool {
        self.clients
            .get(slot)
            .is_some_and(|entry| entry.capability == ClientVoipCapability::Opus)
    }

    /// Reset a client slot's `VoIP` state on connect, disconnect, or zombie expiry.
    pub fn reset_client(&mut self, slot: usize) {
        if let Some(entry) = self.clients.get_mut(slot) {
            entry.reset();
        }
    }

    /// Process a client `"voip ..."` reliable command (`SV_Voip_f` in `sv_client.c`).
    ///
    /// Supports:
    /// - `voip ignore <playerID>`
    /// - `voip unignore <playerID>`
    /// - `voip muteall`
    /// - `voip unmuteall`
    pub fn handle_voip_command(&mut self, slot: usize, args: &[&str]) {
        let Some(entry) = self.clients.get_mut(slot) else {
            return;
        };
        let Some(&subcmd) = args.first() else {
            return;
        };
        match subcmd {
            "ignore" => {
                if let Some(target) = args.get(1).and_then(|s| parse_client_slot_arg(s)) {
                    entry.ignore_from[target] = true;
                }
            }
            "unignore" => {
                if let Some(target) = args.get(1).and_then(|s| parse_client_slot_arg(s)) {
                    entry.ignore_from[target] = false;
                }
            }
            "muteall" => {
                entry.mute_all = true;
                entry.queue.clear();
            }
            "unmuteall" => {
                entry.mute_all = false;
            }
            _ => {}
        }
    }

    /// Route an incoming `CLC_VOIP_OPUS` packet from `sender` to all eligible active
    /// recipients (`SV_UserVoip` in `code/server/sv_client.c`).
    ///
    /// `active_mask[i]` indicates whether client slot `i` is currently `CS_ACTIVE`.
    /// Returns the number of recipients that received a queued packet.
    pub fn route_client_packet(
        &mut self,
        sender: usize,
        packet: &ClientVoipPacket,
        active_mask: &[bool],
    ) -> usize {
        if !self.mode.is_enabled() || !self.client_has_voip(sender) {
            return 0;
        }
        if packet.data.len() > VOIP_MAX_PACKET_BYTES {
            return 0;
        }
        let Ok(sender_u16) = u16::try_from(sender) else {
            return 0;
        };

        let base_flags = i32::from(packet.flags) & VOIP_FLAGS_MASK;
        let mut routed = 0_usize;

        for (recipient, entry) in self.clients.iter_mut().enumerate() {
            if recipient == sender {
                continue;
            }
            if !active_mask.get(recipient).copied().unwrap_or(false) {
                continue;
            }
            if entry.capability != ClientVoipCapability::Opus {
                continue;
            }
            if entry.mute_all || entry.ignore_from.get(sender).copied().unwrap_or(false) {
                continue;
            }

            let recipient_i32 = i32::try_from(recipient).unwrap_or(-1);
            let mut flags = base_flags;
            if is_voip_target(&packet.targets, recipient_i32) {
                flags |= VOIP_DIRECT;
            } else {
                flags &= !VOIP_DIRECT;
            }

            if (flags & (VOIP_SPATIAL | VOIP_DIRECT)) == 0 {
                continue;
            }

            if entry.queue.len() >= VOIP_QUEUE_LENGTH {
                continue;
            }

            entry.queue.push_back(ServerVoipPacket {
                sender: sender_u16,
                generation: packet.generation,
                sequence: packet.sequence,
                frames: packet.frames,
                flags,
                data: packet.data.clone(),
            });
            routed += 1;
        }

        routed
    }

    /// Write queued `SVC_VOIP_OPUS` packets for `recipient` into `msg`
    /// (`SV_WriteVoipToClient` in `code/server/sv_snapshot.c`).
    ///
    /// Respects ioquake3's half-remaining-message budget (`totalbytes <= (maxsize - cursize) / 2`)
    /// so `VoIP` never overflows a snapshot packet. Returns the number of packets written.
    pub fn write_queued_to_msg(&mut self, recipient: usize, msg: &mut Msg) -> usize {
        let Some(entry) = self.clients.get_mut(recipient) else {
            return 0;
        };
        if entry.queue.is_empty() {
            return 0;
        }

        let mut total_bytes = 0_usize;
        let mut written = 0_usize;

        while let Some(front) = entry.queue.front() {
            let max_remaining = msg.maxsize().saturating_sub(msg.cursize()).max(0);
            let budget = usize::try_from(max_remaining / 2).unwrap_or(0);
            let next_total = total_bytes.saturating_add(front.data.len());
            if next_total > budget {
                break;
            }
            if let Some(pkt) = entry.queue.pop_front() {
                total_bytes = next_total;
                pkt.write_to_msg(msg);
                written += 1;
            }
        }

        written
    }

    /// Drain all currently queued outbound `SVC_VOIP_OPUS` packets for `recipient`.
    pub fn drain_queued_packets(&mut self, recipient: usize) -> Vec<ServerVoipPacket> {
        let Some(entry) = self.clients.get_mut(recipient) else {
            return Vec::new();
        };
        entry.queue.drain(..).collect()
    }

    /// Return the number of queued outbound `VoIP` packets awaiting delivery to `recipient`.
    #[must_use]
    pub fn queued_count(&self, recipient: usize) -> usize {
        self.clients.get(recipient).map_or(0, |e| e.queue.len())
    }
}

fn parse_client_slot_arg(raw: &str) -> Option<usize> {
    let first = raw.as_bytes().first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let parsed = raw.parse::<usize>().ok()?;
    (parsed < MAX_CLIENTS).then_some(parsed)
}

#[cfg(test)]
mod tests {
    use ioq3_qcommon::net::MAX_MSGLEN;

    use super::*;

    #[test]
    fn voip_client_and_server_packet_wire_roundtrip() {
        let mut targets = [0_u8; VOIP_TARGET_BYTES];
        set_voip_target(&mut targets, 1);
        set_voip_target(&mut targets, 9);

        let clc = ClientVoipPacket {
            generation: 3,
            sequence: 42,
            frames: 2,
            targets,
            flags: u8::try_from(VOIP_SPATIAL).expect("VOIP_SPATIAL fits in u8"),
            data: vec![0xF8, 0x11, 0x22, 0x33, 0x44],
        };

        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        clc.write_to_msg(&mut msg);

        let mut reader =
            Msg::from_bytes(&msg.data()[..usize::try_from(msg.cursize()).expect("size")]);
        reader.begin_reading();
        assert_eq!(
            reader.read_byte(),
            CLC_VOIP_OPUS,
            "CLC_VOIP_OPUS opcode must match protocol 71"
        );
        let decoded = ClientVoipPacket::read_body_from_msg(&mut reader)
            .expect("CLC_VOIP_OPUS body must decode cleanly");
        assert_eq!(decoded, clc, "CLC_VOIP_OPUS round-trip must be lossless");

        let svc = ServerVoipPacket {
            sender: 2,
            generation: 3,
            sequence: 42,
            frames: 2,
            flags: VOIP_SPATIAL | VOIP_DIRECT,
            data: vec![0xF8, 0xAA, 0xBB, 0xCC],
        };

        let mut smsg = Msg::new(MAX_MSGLEN);
        smsg.bitstream();
        svc.write_to_msg(&mut smsg);

        let mut sreader =
            Msg::from_bytes(&smsg.data()[..usize::try_from(smsg.cursize()).expect("size")]);
        sreader.begin_reading();
        assert_eq!(
            sreader.read_byte(),
            SVC_VOIP_OPUS,
            "SVC_VOIP_OPUS opcode must match protocol 71"
        );
        let decoded_svc = ServerVoipPacket::read_body_from_msg(&mut sreader)
            .expect("SVC_VOIP_OPUS body must decode cleanly");
        assert_eq!(
            decoded_svc, svc,
            "SVC_VOIP_OPUS round-trip must preserve 2-bit flags and payload"
        );
    }

    #[test]
    fn voip_server_routing_respects_targets_spatial_ignore_and_muteall() {
        let mut sv = ServerVoip::new(4, VoipMode::Enabled);
        for slot in 0..4 {
            sv.set_client_capability(slot, ClientVoipCapability::Opus);
        }
        // Slot 2 ignores slot 0; slot 3 mutes all.
        sv.handle_voip_command(2, &["ignore", "0"]);
        sv.handle_voip_command(3, &["muteall"]);

        let mut targets = [0_u8; VOIP_TARGET_BYTES];
        set_voip_target(&mut targets, 1);
        set_voip_target(&mut targets, 2);
        set_voip_target(&mut targets, 3);

        let pkt = ClientVoipPacket {
            generation: 1,
            sequence: 0,
            frames: 1,
            targets,
            flags: u8::try_from(VOIP_SPATIAL).expect("VOIP_SPATIAL fits in u8"),
            data: vec![1, 2, 3, 4],
        };
        let active = [true, true, true, true];
        let routed = sv.route_client_packet(0, &pkt, &active);
        assert_eq!(
            routed, 1,
            "only slot 1 should receive voice (slot 0 is sender, 2 ignores 0, 3 muted all)"
        );
        assert_eq!(
            sv.queued_count(0),
            0,
            "sender must never receive own VoIP packet back"
        );
        assert_eq!(sv.queued_count(1), 1, "slot 1 must have 1 queued packet");
        assert_eq!(sv.queued_count(2), 0, "ignored slot 2 must have 0 queued");
        assert_eq!(sv.queued_count(3), 0, "muteall slot 3 must have 0 queued");

        let delivered = sv.drain_queued_packets(1);
        assert_eq!(delivered.len(), 1, "slot 1 drains 1 packet");
        assert_eq!(
            delivered[0].flags,
            VOIP_SPATIAL | VOIP_DIRECT,
            "targeted spatial recipient receives both VOIP_SPATIAL and VOIP_DIRECT"
        );
        assert_eq!(delivered[0].sender, 0, "sender slot must be preserved");
    }

    #[test]
    fn voip_server_write_queued_to_msg_respects_budget_and_encodes_svc() {
        let mut sv = ServerVoip::new(2, VoipMode::Enabled);
        sv.set_client_capability(0, ClientVoipCapability::Opus);
        sv.set_client_capability(1, ClientVoipCapability::Opus);

        let pkt = ClientVoipPacket {
            generation: 5,
            sequence: 10,
            frames: 1,
            targets: [0xFF; VOIP_TARGET_BYTES],
            flags: 0,
            data: vec![0x5A; 32],
        };
        let routed = sv.route_client_packet(0, &pkt, &[true, true]);
        assert_eq!(routed, 1, "packet should route to slot 1");

        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        let written = sv.write_queued_to_msg(1, &mut msg);
        assert_eq!(written, 1, "queued packet must be written to snapshot msg");
        assert_eq!(sv.queued_count(1), 0, "queue must be drained after write");

        let mut reader =
            Msg::from_bytes(&msg.data()[..usize::try_from(msg.cursize()).expect("size")]);
        reader.begin_reading();
        assert_eq!(
            reader.read_byte(),
            SVC_VOIP_OPUS,
            "written command must be SVC_VOIP_OPUS"
        );
        let decoded = ServerVoipPacket::read_body_from_msg(&mut reader)
            .expect("queued SVC_VOIP_OPUS packet must parse cleanly");
        assert_eq!(decoded.sender, 0, "sender must be slot 0");
        assert_eq!(decoded.generation, 5, "generation must match");
        assert_eq!(decoded.sequence, 10, "sequence must match");
        assert_eq!(decoded.flags, VOIP_DIRECT, "direct flag must be set");
        assert_eq!(decoded.data, vec![0x5A; 32], "payload bytes must match");
    }
}
