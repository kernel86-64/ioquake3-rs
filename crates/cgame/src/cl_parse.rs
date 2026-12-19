//! Client server-message, gamestate, and snapshot parser (`code/client/cl_parse.c`).

use std::fmt;

use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS, MAX_GENTITIES};
use ioq3_qcommon::msg::Msg;
use ioq3_qcommon::paks_download::DownloadBlock;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::types::MAX_MAP_AREA_BYTES;

use crate::cg_public::{
    CgameGameState, CgameSnapshot, MAX_CONFIGSTRINGS, MAX_ENTITIES_IN_SNAPSHOT, MAX_GAMESTATE_CHARS,
};

/// `svc_bad` — invalid server-to-client command byte.
pub const SVC_BAD: i32 = 0;
/// `svc_nop` — no-op command.
pub const SVC_NOP: i32 = 1;
/// `svc_gamestate` — full gamestate (configstrings, baselines, clientNum, checksumFeed).
pub const SVC_GAMESTATE: i32 = 2;
/// `svc_configstring` — configstring entry inside `svc_gamestate`.
pub const SVC_CONFIGSTRING: i32 = 3;
/// `svc_baseline` — baseline entity state inside `svc_gamestate`.
pub const SVC_BASELINE: i32 = 4;
/// `svc_serverCommand` — reliable server command string.
pub const SVC_SERVERCOMMAND: i32 = 5;
/// `svc_download` — file download block from server.
pub const SVC_DOWNLOAD: i32 = 6;
/// `svc_snapshot` — world snapshot (full or delta-compressed).
pub const SVC_SNAPSHOT: i32 = 7;
/// `svc_EOF` — end-of-message / end-of-gamestate marker.
pub const SVC_EOF: i32 = 8;
/// `svc_voipSpeex` — legacy Speex `VoIP` server packet (protocol 71, ignored).
pub const SVC_VOIP_SPEEX: i32 = 9;
/// `svc_voipOpus` — Opus `VoIP` server packet (protocol 71).
pub const SVC_VOIP_OPUS: i32 = 10;

const VOIP_FLAGCNT: i32 = 2;
const VOIP_MAX_PACKET_BYTES: usize = 4000;

/// `PACKET_BACKUP` — number of snapshots retained in the delta ring buffer.
pub const PACKET_BACKUP: usize = 32;

/// `PACKET_MASK` — bitmask for indexing into the `PACKET_BACKUP` ring buffer.
pub const PACKET_MASK: usize = PACKET_BACKUP - 1;

/// `MAX_RELIABLE_COMMANDS` — reliable command window size.
pub const MAX_RELIABLE_COMMANDS: usize = 64;

const MAX_GENTITIES_USIZE: usize = 1024;
const PACKET_BACKUP_I32: i32 = 32;
const PACKET_MASK_I32: i32 = PACKET_BACKUP_I32 - 1;
const OLD_ENTITY_SENTINEL: i32 = 99_999;

/// Errors returned while parsing a Quake III server message (`cl_parse.c`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParseError {
    /// Input bitstream ended before the current server command or field finished.
    ReadPastEnd,
    /// Encountered an unknown or invalid top-level `svc_*` opcode.
    BadServerCommand(i32),
    /// Encountered an unexpected command byte inside `CL_ParseGamestate`.
    BadGamestateCommand(i32),
    /// Configstring index was negative or `>= MAX_CONFIGSTRINGS`.
    ConfigstringOutOfRange(i32),
    /// Packed configstring table exceeded `MAX_GAMESTATE_CHARS`.
    GamestateCharsExceeded,
    /// Baseline entity number was negative or `>= MAX_GENTITIES`.
    BaselineOutOfRange(i32),
    /// Snapshot `areamask` length was negative or exceeded `MAX_MAP_AREA_BYTES` (32).
    InvalidAreaMaskLength(i32),
    /// `svc_download` was encountered without an active download session.
    UnsupportedDownload,
    /// `svc_download` frame contained an invalid block or chunk length.
    InvalidDownloadBlock(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadPastEnd => f.write_str("CL_ParseServerMessage: read past end of message"),
            Self::BadServerCommand(cmd) => {
                write!(f, "CL_ParseServerMessage: illegible server command {cmd}")
            }
            Self::BadGamestateCommand(cmd) => {
                write!(f, "CL_ParseGamestate: bad command byte {cmd}")
            }
            Self::ConfigstringOutOfRange(idx) => {
                write!(
                    f,
                    "CL_ParseGamestate: configstring index {idx} out of range"
                )
            }
            Self::GamestateCharsExceeded => {
                f.write_str("CL_ParseGamestate: MAX_GAMESTATE_CHARS exceeded")
            }
            Self::BaselineOutOfRange(num) => {
                write!(f, "CL_ParseGamestate: baseline number {num} out of range")
            }
            Self::InvalidAreaMaskLength(len) => {
                write!(f, "CL_ParseSnapshot: invalid size {len} for areamask")
            }
            Self::UnsupportedDownload => {
                f.write_str("CL_ParseDownload: svc_download is not supported")
            }
            Self::InvalidDownloadBlock(detail) => {
                write!(f, "CL_ParseDownload: {detail}")
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// Parsed client snapshot (`clSnapshot_t` in `code/client/client.h`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedSnapshot {
    /// Whether delta reconstruction succeeded and this slot may be used as a delta base.
    pub valid: bool,
    /// Snapshot flags (`SNAPFLAG_*`).
    pub snap_flags: i32,
    /// Server timestamp in milliseconds.
    pub server_time: i32,
    /// Incoming server message sequence number (`clc.serverMessageSequence`).
    pub message_num: i32,
    /// Base message sequence number delta'd from, or `-1` for an uncompressed snapshot.
    pub delta_num: i32,
    /// Portal area visibility bitmask (`MAX_MAP_AREA_BYTES`).
    pub areamask: [u8; MAX_MAP_AREA_BYTES],
    /// Reconstructed local player state.
    pub ps: PlayerState,
    /// Reconstructed visible entities in ascending entity-number order.
    pub entities: Vec<EntityState>,
}

impl Default for ParsedSnapshot {
    fn default() -> Self {
        Self {
            valid: false,
            snap_flags: 0,
            server_time: 0,
            message_num: 0,
            delta_num: 0,
            areamask: [0; MAX_MAP_AREA_BYTES],
            ps: PlayerState::default(),
            entities: Vec::new(),
        }
    }
}

impl ParsedSnapshot {
    /// Convert this parsed snapshot into a [`CgameSnapshot`] for [`crate::cg_vm::CgameVmRuntime`]
    /// (`CL_GetSnapshot` in `code/client/cl_cgame.c`).
    #[must_use]
    pub fn to_cgame_snapshot(&self, server_command_sequence: i32) -> CgameSnapshot {
        let count = self.entities.len().min(MAX_ENTITIES_IN_SNAPSHOT);
        CgameSnapshot {
            snap_flags: self.snap_flags,
            ping: 0,
            server_time: self.server_time,
            areamask: self.areamask,
            ps: self.ps,
            entities: self.entities[..count].to_vec(),
            num_server_commands: 0,
            server_command_sequence,
        }
    }
}

/// Decoded `SVC_VOIP_OPUS` packet parsed from a Protocol 71 server message (`CL_ParseVoip`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedVoipPacket {
    /// Client slot of the speaker (`0..64`).
    pub sender: u16,
    /// Talk-spurt generation counter (`1..=255`).
    pub generation: u8,
    /// Frame sequence counter within the current generation.
    pub sequence: i32,
    /// Number of 20 ms frames carried by this packet.
    pub frames: u8,
    /// Delivery flags (`VOIP_SPATIAL = 0x01`, `VOIP_DIRECT = 0x02`).
    pub flags: i32,
    /// Encoded audio payload bytes.
    pub data: Vec<u8>,
}

/// Summary of items decoded from a single call to [`ClientMessageParser::parse_server_message`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParseOutcome {
    /// Reliable client-command sequence acknowledged at the start of the message.
    pub reliable_acknowledge: i32,
    /// Whether an `SVC_GAMESTATE` command was parsed in this message.
    pub received_gamestate: bool,
    /// Number of `SVC_NOP` commands encountered in this message.
    pub nop_count: usize,
    /// Newly accepted `(sequence, command)` server commands from this message.
    pub server_commands: Vec<(i32, String)>,
    /// Valid snapshot parsed from this message, if one was present and valid.
    pub snapshot: Option<ParsedSnapshot>,
    /// Whether a snapshot was present in the message but discarded due to a missing/stale delta base.
    pub dropped_invalid_snapshot: bool,
    /// `SVC_DOWNLOAD` blocks decoded from this message while a UDP download session is active.
    pub download_blocks: Vec<DownloadBlock>,
    /// Protocol 71 `SVC_VOIP_OPUS` packets received in this server message.
    pub voip_packets: Vec<ParsedVoipPacket>,
}

/// Stateful Quake III server-message parser (`code/client/cl_parse.c`).
#[derive(Clone, Debug)]
pub struct ClientMessageParser {
    /// Local client slot number received in `SVC_GAMESTATE` (`clc.clientNum`).
    pub client_num: i32,
    /// Checksum feed received in `SVC_GAMESTATE` (`clc.checksumFeed`).
    pub checksum_feed: i32,
    /// Last reliable client-command sequence acknowledged by the server.
    pub reliable_acknowledge: i32,
    /// Highest server command sequence received (`clc.serverCommandSequence`).
    pub server_command_sequence: i32,
    /// Sequence number of the last parsed server message (`clc.serverMessageSequence`).
    pub server_message_sequence: i32,
    /// Active configstring table (`cl.gameState`).
    pub game_state: CgameGameState,
    /// Entity baselines (`cl.entityBaselines[MAX_GENTITIES]`).
    pub entity_baselines: Vec<EntityState>,
    /// Ring buffer of recent snapshots (`cl.snapshots[PACKET_BACKUP]`).
    pub snapshots: Vec<ParsedSnapshot>,
    /// Accepted reliable server commands as `(sequence, text)`.
    pub server_commands: Vec<(i32, String)>,
    latest_snapshot_message_num: i32,
    has_snapshot: bool,
    download_expected_block: Option<i32>,
}

impl Default for ClientMessageParser {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientMessageParser {
    /// Create a freshly initialized parser with empty gamestate, 1024 zeroed baselines,
    /// and a 32-slot snapshot ring buffer.
    #[must_use]
    pub fn new() -> Self {
        Self {
            client_num: 0,
            checksum_feed: 0,
            reliable_acknowledge: 0,
            server_command_sequence: 0,
            server_message_sequence: 0,
            game_state: CgameGameState::new(),
            entity_baselines: vec![EntityState::default(); MAX_GENTITIES_USIZE],
            snapshots: vec![ParsedSnapshot::default(); PACKET_BACKUP],
            server_commands: Vec::new(),
            latest_snapshot_message_num: 0,
            has_snapshot: false,
            download_expected_block: None,
        }
    }

    /// Enable or disable `SVC_DOWNLOAD` wire parsing by supplying the next
    /// expected block index (`clc.downloadBlock`). When `None`, encountering
    /// `SVC_DOWNLOAD` returns [`ParseError::UnsupportedDownload`].
    pub fn set_download_expected_block(&mut self, expected_block: Option<i32>) {
        self.download_expected_block = expected_block;
    }

    /// Next expected `SVC_DOWNLOAD` block index, if a UDP download is active.
    #[must_use]
    pub const fn download_expected_block(&self) -> Option<i32> {
        self.download_expected_block
    }

    /// Clear level-scoped client state (`CL_ClearState`).
    pub fn clear_state(&mut self) {
        self.game_state = CgameGameState::new();
        self.entity_baselines.clear();
        self.entity_baselines
            .resize(MAX_GENTITIES_USIZE, EntityState::default());
        self.snapshots.clear();
        self.snapshots
            .resize(PACKET_BACKUP, ParsedSnapshot::default());
        self.latest_snapshot_message_num = 0;
        self.has_snapshot = false;
    }

    /// Look up a valid buffered snapshot by `message_num`.
    #[must_use]
    pub fn snapshot(&self, message_num: i32) -> Option<&ParsedSnapshot> {
        let slot = snapshot_slot(message_num);
        let snap = self.snapshots.get(slot)?;
        (snap.valid && snap.message_num == message_num).then_some(snap)
    }

    /// Return the most recently accepted valid snapshot, if any.
    #[must_use]
    pub fn latest_snapshot(&self) -> Option<&ParsedSnapshot> {
        if !self.has_snapshot {
            return None;
        }
        self.snapshot(self.latest_snapshot_message_num)
    }

    /// Look up a stored server command by sequence number.
    #[must_use]
    pub fn server_command(&self, sequence: i32) -> Option<&str> {
        self.server_commands
            .iter()
            .rev()
            .find_map(|(seq, text)| (*seq == sequence).then_some(text.as_str()))
    }

    /// Parse one Huffman-bitstream server message (`CL_ParseServerMessage`).
    ///
    /// `payload` is the message body after the netchan/demo sequence and length header.
    /// `server_message_sequence` is the packet's incoming sequence number (`clc.serverMessageSequence`).
    ///
    /// # Errors
    ///
    /// Returns [`ParseError`] if the message is truncated, contains an invalid `svc_*` opcode,
    /// violates gamestate/configstring/baseline bounds, or specifies an invalid `areamask` length.
    pub fn parse_server_message(
        &mut self,
        payload: &[u8],
        server_message_sequence: i32,
    ) -> Result<ParseOutcome, ParseError> {
        self.server_message_sequence = server_message_sequence;

        let mut msg = Msg::from_bytes(payload);
        msg.begin_reading();

        let reliable_acknowledge = msg.read_long();
        check_msg_overrun(&msg)?;
        self.reliable_acknowledge = reliable_acknowledge;

        let mut outcome = ParseOutcome {
            reliable_acknowledge,
            ..ParseOutcome::default()
        };

        let mut active_dl_expected = self.download_expected_block;

        loop {
            if msg.readcount() > msg.cursize() {
                return Err(ParseError::ReadPastEnd);
            }

            let cmd = msg.read_byte();
            check_msg_overrun(&msg)?;

            if cmd == SVC_EOF {
                break;
            }

            match cmd {
                SVC_NOP => {
                    outcome.nop_count += 1;
                }
                SVC_GAMESTATE => {
                    self.parse_gamestate(&mut msg)?;
                    outcome.received_gamestate = true;
                }
                SVC_SERVERCOMMAND => {
                    if let Some(command) = self.parse_command_string(&mut msg)? {
                        outcome.server_commands.push(command);
                    }
                }
                SVC_SNAPSHOT => match self.parse_snapshot(&mut msg, server_message_sequence)? {
                    Some(snap) => {
                        outcome.snapshot = Some(snap);
                    }
                    None => {
                        outcome.dropped_invalid_snapshot = true;
                    }
                },
                SVC_DOWNLOAD => {
                    let Some(expected_block) = active_dl_expected else {
                        return Err(ParseError::UnsupportedDownload);
                    };
                    let block = DownloadBlock::read_from_msg_for_block(&mut msg, expected_block)
                        .map_err(|err| ParseError::InvalidDownloadBlock(err.to_string()))?;
                    if !block.is_error() && block.block == (expected_block & 0xFFFF) {
                        active_dl_expected = Some(expected_block.wrapping_add(1));
                    }
                    outcome.download_blocks.push(block);
                }
                SVC_VOIP_SPEEX => {
                    let _ = parse_svc_voip_packet(&mut msg)?;
                }
                SVC_VOIP_OPUS => {
                    if let Some(voip_pkt) = parse_svc_voip_packet(&mut msg)? {
                        outcome.voip_packets.push(voip_pkt);
                    }
                }
                other => {
                    return Err(ParseError::BadServerCommand(other));
                }
            }
        }

        Ok(outcome)
    }

    /// Port of `CL_ParseGamestate`.
    fn parse_gamestate(&mut self, msg: &mut Msg) -> Result<(), ParseError> {
        let server_command_sequence = msg.read_long();
        check_msg_overrun(msg)?;

        let mut new_game_state = CgameGameState::new();
        let mut new_baselines = vec![EntityState::default(); MAX_GENTITIES_USIZE];
        let null_state = EntityState::default();

        loop {
            let cmd = msg.read_byte();
            check_msg_overrun(msg)?;

            if cmd == SVC_EOF {
                break;
            }

            if cmd == SVC_CONFIGSTRING {
                let index_raw = msg.read_short();
                check_msg_overrun(msg)?;
                let Ok(index) = usize::try_from(index_raw) else {
                    return Err(ParseError::ConfigstringOutOfRange(index_raw));
                };
                if index >= MAX_CONFIGSTRINGS {
                    return Err(ParseError::ConfigstringOutOfRange(index_raw));
                }

                let value = msg.read_big_string();
                check_msg_overrun(msg)?;
                append_configstring(&mut new_game_state, index, &value)?;
            } else if cmd == SVC_BASELINE {
                let newnum = read_entity_num(msg)?;
                let Ok(index) = usize::try_from(newnum) else {
                    return Err(ParseError::BaselineOutOfRange(newnum));
                };
                if !(0..MAX_GENTITIES).contains(&newnum) || index >= new_baselines.len() {
                    return Err(ParseError::BaselineOutOfRange(newnum));
                }

                let baseline = msg.read_delta_entity(&null_state, newnum);
                check_msg_overrun(msg)?;
                new_baselines[index] = baseline;
            } else {
                return Err(ParseError::BadGamestateCommand(cmd));
            }
        }

        let client_num = msg.read_long();
        check_msg_overrun(msg)?;
        let checksum_feed = msg.read_long();
        check_msg_overrun(msg)?;

        self.clear_state();
        self.server_command_sequence = server_command_sequence;
        self.game_state = new_game_state;
        self.entity_baselines = new_baselines;
        self.client_num = client_num;
        self.checksum_feed = checksum_feed;
        Ok(())
    }

    /// Port of `CL_ParseCommandString`.
    fn parse_command_string(&mut self, msg: &mut Msg) -> Result<Option<(i32, String)>, ParseError> {
        let seq = msg.read_long();
        check_msg_overrun(msg)?;
        let text = msg.read_string();
        check_msg_overrun(msg)?;

        if self.server_command_sequence >= seq {
            return Ok(None);
        }
        self.server_command_sequence = seq;
        self.server_commands.push((seq, text.clone()));
        Ok(Some((seq, text)))
    }

    /// Port of `CL_ParseSnapshot`.
    fn parse_snapshot(
        &mut self,
        msg: &mut Msg,
        server_message_sequence: i32,
    ) -> Result<Option<ParsedSnapshot>, ParseError> {
        let server_time = msg.read_long();
        check_msg_overrun(msg)?;

        let delta_byte = msg.read_byte();
        check_msg_overrun(msg)?;
        let delta_num = if delta_byte == 0 {
            -1
        } else {
            server_message_sequence.wrapping_sub(delta_byte)
        };

        let snap_flags = msg.read_byte();
        check_msg_overrun(msg)?;

        let (valid, old_slot) = if delta_num <= 0 {
            (true, None)
        } else {
            let slot = snapshot_slot(delta_num);
            let is_valid = self
                .snapshots
                .get(slot)
                .is_some_and(|old| old.valid && old.message_num == delta_num);
            (is_valid, Some(slot))
        };

        let areamask_len_raw = msg.read_byte();
        check_msg_overrun(msg)?;
        let Ok(areamask_len) = usize::try_from(areamask_len_raw) else {
            return Err(ParseError::InvalidAreaMaskLength(areamask_len_raw));
        };
        if areamask_len > MAX_MAP_AREA_BYTES {
            return Err(ParseError::InvalidAreaMaskLength(areamask_len_raw));
        }

        let mut areamask = [0_u8; MAX_MAP_AREA_BYTES];
        msg.read_data(&mut areamask[..areamask_len]);
        check_msg_overrun(msg)?;

        let old_snap = old_slot.and_then(|slot| self.snapshots.get(slot));
        let ps = msg.read_delta_playerstate(old_snap.map(|old| &old.ps));
        check_msg_overrun(msg)?;

        let old_entities = old_snap.map_or(&[][..], |old| old.entities.as_slice());
        let entities = parse_packet_entities(msg, old_entities, &self.entity_baselines)?;

        if !valid {
            let slot = snapshot_slot(server_message_sequence);
            if let Some(entry) = self.snapshots.get_mut(slot) {
                entry.valid = false;
            }
            return Ok(None);
        }

        let new_snap = ParsedSnapshot {
            valid: true,
            snap_flags,
            server_time,
            message_num: server_message_sequence,
            delta_num,
            areamask,
            ps,
            entities,
        };

        if self.snapshots.len() != PACKET_BACKUP {
            self.snapshots
                .resize(PACKET_BACKUP, ParsedSnapshot::default());
        }

        let mut old_message_num = self.latest_snapshot_message_num.wrapping_add(1);
        if new_snap.message_num.wrapping_sub(old_message_num) >= PACKET_BACKUP_I32 {
            old_message_num = new_snap.message_num.wrapping_sub(PACKET_BACKUP_I32 - 1);
        }
        while old_message_num.wrapping_sub(new_snap.message_num) < 0 {
            let slot = snapshot_slot(old_message_num);
            if let Some(entry) = self.snapshots.get_mut(slot) {
                entry.valid = false;
            }
            old_message_num = old_message_num.wrapping_add(1);
        }

        let slot = snapshot_slot(new_snap.message_num);
        if let Some(entry) = self.snapshots.get_mut(slot) {
            *entry = new_snap.clone();
        }
        self.latest_snapshot_message_num = new_snap.message_num;
        self.has_snapshot = true;

        Ok(Some(new_snap))
    }
}

/// Port of `CL_ParsePacketEntities` + `CL_DeltaEntity`.
fn parse_packet_entities(
    msg: &mut Msg,
    old_entities: &[EntityState],
    entity_baselines: &[EntityState],
) -> Result<Vec<EntityState>, ParseError> {
    let mut new_entities = Vec::new();
    let mut old_index = 0_usize;

    let (mut old_state, mut old_num) = next_old_entity(old_entities, old_index);

    loop {
        let newnum = read_entity_num(msg)?;
        if newnum == ENTITYNUM_NONE {
            break;
        }

        while old_num < newnum {
            if let Some(unchanged) = old_state
                && unchanged.number != ENTITYNUM_NONE
            {
                new_entities.push(*unchanged);
            }
            old_index += 1;
            (old_state, old_num) = next_old_entity(old_entities, old_index);
        }

        if old_num == newnum {
            if let Some(prev) = old_state {
                let updated = msg.read_delta_entity(prev, newnum);
                check_msg_overrun(msg)?;
                if updated.number != ENTITYNUM_NONE {
                    new_entities.push(updated);
                }
            }
            old_index += 1;
            (old_state, old_num) = next_old_entity(old_entities, old_index);
        } else {
            let baseline = usize::try_from(newnum)
                .ok()
                .and_then(|idx| entity_baselines.get(idx))
                .copied()
                .unwrap_or_default();
            let updated = msg.read_delta_entity(&baseline, newnum);
            check_msg_overrun(msg)?;
            if updated.number != ENTITYNUM_NONE {
                new_entities.push(updated);
            }
        }
    }

    while old_num != OLD_ENTITY_SENTINEL {
        if let Some(unchanged) = old_state
            && unchanged.number != ENTITYNUM_NONE
        {
            new_entities.push(*unchanged);
        }
        old_index += 1;
        (old_state, old_num) = next_old_entity(old_entities, old_index);
    }

    Ok(new_entities)
}

fn next_old_entity(old_entities: &[EntityState], index: usize) -> (Option<&EntityState>, i32) {
    match old_entities.get(index) {
        Some(entity) => (Some(entity), entity.number),
        None => (None, OLD_ENTITY_SENTINEL),
    }
}

fn append_configstring(
    game_state: &mut CgameGameState,
    index: usize,
    value: &str,
) -> Result<(), ParseError> {
    let bytes = value.as_bytes();
    let new_len = game_state
        .string_data
        .len()
        .saturating_add(bytes.len())
        .saturating_add(1);
    if new_len > MAX_GAMESTATE_CHARS {
        return Err(ParseError::GamestateCharsExceeded);
    }
    let Ok(offset) = i32::try_from(game_state.string_data.len()) else {
        return Err(ParseError::GamestateCharsExceeded);
    };
    let Ok(data_count) = i32::try_from(new_len) else {
        return Err(ParseError::GamestateCharsExceeded);
    };
    let Some(slot) = game_state.string_offsets.get_mut(index) else {
        let index_i32 = i32::try_from(index).unwrap_or(i32::MAX);
        return Err(ParseError::ConfigstringOutOfRange(index_i32));
    };
    *slot = offset;
    game_state.string_data.extend_from_slice(bytes);
    game_state.string_data.push(0);
    game_state.data_count = data_count;
    Ok(())
}

fn read_entity_num(msg: &mut Msg) -> Result<i32, ParseError> {
    let Ok(num) = msg.read_bits(GENTITYNUM_BITS) else {
        return Err(ParseError::ReadPastEnd);
    };
    check_msg_overrun(msg)?;
    Ok(num)
}

fn check_msg_overrun(msg: &Msg) -> Result<(), ParseError> {
    if msg.readcount() > msg.cursize() {
        return Err(ParseError::ReadPastEnd);
    }
    Ok(())
}

fn parse_svc_voip_packet(msg: &mut Msg) -> Result<Option<ParsedVoipPacket>, ParseError> {
    let sender_raw = msg.read_short();
    let generation_raw = msg.read_byte();
    let sequence = msg.read_long();
    let frames_raw = msg.read_byte();
    let packet_size = msg.read_short();
    let Ok(flags) = msg.read_bits(VOIP_FLAGCNT) else {
        return Err(ParseError::ReadPastEnd);
    };
    check_msg_overrun(msg)?;

    let Ok(len) = usize::try_from(packet_size) else {
        return Ok(None);
    };
    if len > VOIP_MAX_PACKET_BYTES {
        let mut remaining = len;
        let mut scratch = [0_u8; 256];
        while remaining > 0 {
            let step = remaining.min(scratch.len());
            msg.read_data(&mut scratch[..step]);
            check_msg_overrun(msg)?;
            remaining -= step;
        }
        return Ok(None);
    }

    let mut data = vec![0_u8; len];
    msg.read_data(&mut data);
    check_msg_overrun(msg)?;

    let (Ok(sender), Ok(generation), Ok(frames)) = (
        u16::try_from(sender_raw),
        u8::try_from(generation_raw),
        u8::try_from(frames_raw),
    ) else {
        return Ok(None);
    };
    if sequence < 0 {
        return Ok(None);
    }

    Ok(Some(ParsedVoipPacket {
        sender,
        generation,
        sequence,
        frames,
        flags: flags & 0x03,
        data,
    }))
}

fn snapshot_slot(message_num: i32) -> usize {
    usize::try_from(message_num & PACKET_MASK_I32).unwrap_or(0)
}
