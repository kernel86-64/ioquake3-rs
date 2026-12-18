//! Quake III `.dm_68` demo recorder, playback driver, and timedemo benchmark statistics
//! (`code/client/cl_main.c`: `CL_Record_f`, `CL_WriteDemoMessage`, `CL_StopRecord_f`,
//! `CL_PlayDemo_f`, `CL_ReadDemoMessage`, and `CL_DemoCompleted`; timedemo pacing from
//! `code/client/cl_cgame.c`: `CL_SetCGameTime`).
//!
//! This module interoperates directly with [`crate::demo::DemoReader`], [`crate::demo::DemoWriter`],
//! and [`crate::cl_parse::ClientMessageParser`]:
//! - [`DemoRecorder`] constructs initial synthetic non-delta `SVC_GAMESTATE` packets, enforces
//!   the `clc.demowaiting` gate until the first non-delta snapshot arrives, writes framed
//!   `[sequence: i32 LE][len: i32 LE][payload]` messages, and appends the `(-1, -1)` EOF trailer.
//! - [`DemoPlaybackDriver`] drives [`DemoReader`] and [`ClientMessageParser`] in either
//!   [`PlaybackMode::Realtime`] (paced by snapshot `server_time`) or [`PlaybackMode::Timedemo`]
//!   (one frame per demo packet), collecting [`TimedemoStats`] and cleanly handling EOF.

use std::collections::HashSet;
use std::fmt;
use std::time::Instant;

use ioq3_qcommon::entity_state::{EntityState, MAX_GENTITIES};
use ioq3_qcommon::msg::{BIG_INFO_STRING, Msg};

use crate::cg_public::{CgameGameState, CgameSnapshot, MAX_CONFIGSTRINGS, MAX_GAMESTATE_CHARS};
use crate::cl_parse::{
    ClientMessageParser, ParseError, ParseOutcome, SVC_BASELINE, SVC_CONFIGSTRING, SVC_EOF,
    SVC_GAMESTATE, SVC_NOP, SVC_SERVERCOMMAND, SVC_SNAPSHOT,
};
use crate::demo::{DemoError, DemoReader, DemoWriter, MAX_DEMO_MSGLEN};

/// Standard Quake III demo file extension prefix (`DEMOEXT` in `q_shared.h`).
pub const DEMO_EXTENSION: &str = "dm_";

/// Default legacy Quake III Arena 1.32b/c demo protocol version (`.dm_68`).
pub const DEFAULT_DEMO_PROTOCOL: i32 = 68;

/// Maximum automatic demo sequence index (`demo0000`..`demo9999` in `CL_DemoFilename`).
pub const MAX_AUTO_DEMO_INDEX: u16 = 9999;

/// Maximum accepted demo name length (`MAX_QPATH` in `q_shared.h`).
pub const MAX_DEMO_NAME_LEN: usize = 64;

/// Virtual server time step per timedemo frame in milliseconds (`CL_SetCGameTime`).
pub const TIMEDEMO_STEP_MS: i32 = 50;

/// Maximum per-frame timedemo durations buffered in ioquake3 (`MAX_TIMEDEMO_DURATIONS`).
pub const MAX_TIMEDEMO_DURATIONS: usize = 4096;

/// Snapshot flag marking a connection/zombie snapshot ignored by `CL_FirstSnapshot`.
pub const SNAPFLAG_NOT_ACTIVE: i32 = 2;

/// Fallback protocol numbers walked by `CL_WalkDemoExt` when no explicit extension is given.
pub const DEMO_FALLBACK_PROTOCOLS: &[i32] = &[68, 71, 67, 66];

/// Errors produced by [`DemoRecorder`] and demo path validation helpers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemoRecordError {
    /// Attempted to write or stop when no demo recording session is active.
    NotRecording,
    /// Attempted to start recording while a recording session is already active.
    AlreadyRecording,
    /// Demo name is empty, exceeds [`MAX_DEMO_NAME_LEN`], or contains disallowed path characters.
    InvalidDemoName(String),
    /// Encoded or raw server message payload exceeds [`MAX_DEMO_MSGLEN`].
    MessageTooLarge {
        /// Actual message payload length in bytes.
        length: usize,
        /// Maximum permitted payload length in bytes.
        max: usize,
    },
    /// Failed to encode a gamestate configstring, baseline, or message header.
    EncodeError(String),
}

impl fmt::Display for DemoRecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRecording => f.write_str("not recording a demo"),
            Self::AlreadyRecording => f.write_str("already recording a demo"),
            Self::InvalidDemoName(name) => write!(f, "invalid demo name: {name:?}"),
            Self::MessageTooLarge { length, max } => {
                write!(f, "demo message length {length} exceeds maximum {max}")
            }
            Self::EncodeError(msg) => write!(f, "demo encode error: {msg}"),
        }
    }
}

impl std::error::Error for DemoRecordError {}

impl From<DemoError> for DemoRecordError {
    fn from(err: DemoError) -> Self {
        match err {
            DemoError::MessageTooLarge { length, max } => Self::MessageTooLarge { length, max },
            other => Self::EncodeError(other.to_string()),
        }
    }
}

/// Gate controlling whether incoming server messages are written to the demo stream
/// (`clc.demowaiting` in `code/client/client.h`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DemoWriteGate {
    /// Waiting for the first non-delta snapshot (`delta_num <= 0`) before writing messages.
    #[default]
    WaitingForNonDelta,
    /// Actively writing every incoming server message to the demo stream.
    Active,
}

#[derive(Clone, Debug)]
enum RecorderState {
    Idle,
    Recording {
        name: String,
        gate: DemoWriteGate,
        server_command_sequence: i32,
        writer: DemoWriter,
        messages_written: usize,
    },
}

/// Safe Rust port of Quake III Arena's `.dm_68` demo recorder (`CL_Record_f`,
/// `CL_WriteDemoMessage`, `CL_StopRecord_f` in `code/client/cl_main.c`).
#[derive(Clone, Debug)]
pub struct DemoRecorder {
    state: RecorderState,
}

impl Default for DemoRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoRecorder {
    /// Create an idle [`DemoRecorder`] that is not yet recording.
    ///
    /// Call [`Self::begin_recording`] to start a session, or use [`Self::start`] directly.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: RecorderState::Idle,
        }
    }

    /// Start a new `.dm_68` recording session under `name` (`CL_Record_f`).
    ///
    /// Recording starts in [`DemoWriteGate::WaitingForNonDelta`] (`clc.demowaiting = qtrue`)
    /// so delta-compressed packets are gated until a non-delta snapshot is observed.
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::InvalidDemoName`] if `name` is empty, exceeds
    /// [`MAX_DEMO_NAME_LEN`], or contains path separators, `..`, NUL, or control characters.
    pub fn start(name: &str) -> Result<Self, DemoRecordError> {
        validate_demo_name(name)?;
        Ok(Self {
            state: RecorderState::Recording {
                name: name.to_string(),
                gate: DemoWriteGate::WaitingForNonDelta,
                server_command_sequence: 0,
                writer: DemoWriter::new(),
                messages_written: 0,
            },
        })
    }

    /// Begin recording on an idle [`DemoRecorder`] (`CL_Record_f`).
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::AlreadyRecording`] if a recording session is already active,
    /// or [`DemoRecordError::InvalidDemoName`] if `name` fails validation.
    pub fn begin_recording(&mut self, name: &str) -> Result<(), DemoRecordError> {
        if matches!(self.state, RecorderState::Recording { .. }) {
            return Err(DemoRecordError::AlreadyRecording);
        }
        validate_demo_name(name)?;
        self.state = RecorderState::Recording {
            name: name.to_string(),
            gate: DemoWriteGate::WaitingForNonDelta,
            server_command_sequence: 0,
            writer: DemoWriter::new(),
            messages_written: 0,
        };
        Ok(())
    }

    /// Generate the first unused sequential demo filename `demo0000.dm_<protocol>` through
    /// `demo9999.dm_<protocol>` not present in `existing` (`CL_DemoFilename` + `CL_Record_f`).
    ///
    /// Comparisons against `existing` strip an optional leading `"demos/"` or `"demos\\"` prefix
    /// and match ASCII case-insensitively. If all indices `0..=9999` are already occupied,
    /// returns `demo9999.dm_<protocol>`, matching `CL_DemoFilename`'s saturation behavior.
    #[must_use]
    pub fn start_auto_name(existing: &[&str], protocol: i32) -> String {
        let normalized: HashSet<String> = existing
            .iter()
            .map(|entry| normalize_existing_demo_entry(entry))
            .collect();

        for index in 0..=MAX_AUTO_DEMO_INDEX {
            let candidate = format!("{}.{DEMO_EXTENSION}{protocol}", demo_filename(index));
            if !normalized.contains(&candidate.to_ascii_lowercase()) {
                return candidate;
            }
        }

        format!(
            "{}.{DEMO_EXTENSION}{protocol}",
            demo_filename(MAX_AUTO_DEMO_INDEX)
        )
    }

    /// Whether a recording session is currently active.
    #[must_use]
    pub const fn is_recording(&self) -> bool {
        matches!(self.state, RecorderState::Recording { .. })
    }

    /// Active demo name, or `None` when idle.
    #[must_use]
    pub fn demo_name(&self) -> Option<&str> {
        match &self.state {
            RecorderState::Idle => None,
            RecorderState::Recording { name, .. } => Some(name.as_str()),
        }
    }

    /// Current write gate (`clc.demowaiting`), or `None` when idle.
    #[must_use]
    pub const fn write_gate(&self) -> Option<DemoWriteGate> {
        match &self.state {
            RecorderState::Idle => None,
            RecorderState::Recording { gate, .. } => Some(*gate),
        }
    }

    /// Explicitly set the recording write gate (`DemoWriteGate::WaitingForNonDelta` or
    /// `DemoWriteGate::Active`).
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] if no recording session is active.
    pub fn set_write_gate(&mut self, new_gate: DemoWriteGate) -> Result<(), DemoRecordError> {
        let RecorderState::Recording { gate, .. } = &mut self.state else {
            return Err(DemoRecordError::NotRecording);
        };
        *gate = new_gate;
        Ok(())
    }

    /// Notify the recorder that a non-delta snapshot was parsed (`clc.demowaiting = qfalse`).
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] if no recording session is active.
    pub fn notify_non_delta_snapshot(&mut self) -> Result<(), DemoRecordError> {
        self.set_write_gate(DemoWriteGate::Active)
    }

    /// Configure the `serverCommandSequence` written into the `SVC_GAMESTATE` header by
    /// [`Self::write_gamestate`] (defaults to `0`).
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] if no recording session is active.
    pub fn set_server_command_sequence(&mut self, sequence: i32) -> Result<(), DemoRecordError> {
        let RecorderState::Recording {
            server_command_sequence,
            ..
        } = &mut self.state
        else {
            return Err(DemoRecordError::NotRecording);
        };
        *server_command_sequence = sequence;
        Ok(())
    }

    /// Current `serverCommandSequence` configured for gamestate encoding (`0` when idle).
    #[must_use]
    pub const fn server_command_sequence(&self) -> i32 {
        match &self.state {
            RecorderState::Idle => 0,
            RecorderState::Recording {
                server_command_sequence,
                ..
            } => *server_command_sequence,
        }
    }

    /// Number of framed demo messages written so far (excluding the EOF trailer).
    #[must_use]
    pub const fn messages_written(&self) -> usize {
        match &self.state {
            RecorderState::Idle => 0,
            RecorderState::Recording {
                messages_written, ..
            } => *messages_written,
        }
    }

    /// Number of serialized bytes currently buffered (excluding any unwritten EOF trailer).
    #[must_use]
    pub fn bytes_written(&self) -> usize {
        match &self.state {
            RecorderState::Idle => 0,
            RecorderState::Recording { writer, .. } => writer.as_bytes().len(),
        }
    }

    /// Encode and write the initial synthetic `SVC_GAMESTATE` packet matching `CL_Record_f`.
    ///
    /// The packet bitstream layout matches `code/client/cl_main.c`:
    /// `reliable_sequence` (`i32`), `SVC_GAMESTATE`, `server_command_sequence` (`i32`),
    /// each non-empty `(index, value)` as `SVC_CONFIGSTRING` + `short` + `big_string`,
    /// each baseline with `ent.number != 0` as `SVC_BASELINE` + `write_delta_entity(null, ent, force)`,
    /// `SVC_EOF`, `client_num` (`i32`), `checksum_feed` (`i32`), and trailing `SVC_EOF`.
    ///
    /// Following `CL_Record_f`, the frame header is written with sequence
    /// `server_message_sequence.wrapping_sub(1)`, and the write gate stays in
    /// [`DemoWriteGate::WaitingForNonDelta`] until the first non-delta snapshot arrives.
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] when idle, [`DemoRecordError::EncodeError`] if
    /// any configstring index/length or baseline entity number is out of bounds or exceeds
    /// [`MAX_GAMESTATE_CHARS`], or [`DemoRecordError::MessageTooLarge`] if the encoded bitstream
    /// exceeds [`MAX_DEMO_MSGLEN`].
    pub fn write_gamestate(
        &mut self,
        server_message_sequence: i32,
        reliable_sequence: i32,
        configstrings: &[(usize, &str)],
        baselines: &[EntityState],
        client_num: i32,
        checksum_feed: i32,
    ) -> Result<(), DemoRecordError> {
        let RecorderState::Recording {
            gate,
            server_command_sequence,
            writer,
            messages_written,
            ..
        } = &mut self.state
        else {
            return Err(DemoRecordError::NotRecording);
        };

        let payload = encode_gamestate_packet(
            reliable_sequence,
            *server_command_sequence,
            configstrings,
            baselines,
            client_num,
            checksum_feed,
        )?;

        let frame_sequence = server_message_sequence.wrapping_sub(1);
        writer.write_frame(frame_sequence, &payload)?;
        *messages_written += 1;
        *gate = DemoWriteGate::WaitingForNonDelta;
        Ok(())
    }

    /// Encode and write an initial `SVC_GAMESTATE` packet directly from a [`CgameGameState`]
    /// table and baseline slice (`CL_Record_f`).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::write_gamestate`].
    pub fn write_gamestate_from_cgame(
        &mut self,
        server_message_sequence: i32,
        reliable_sequence: i32,
        game_state: &CgameGameState,
        baselines: &[EntityState],
        client_num: i32,
        checksum_feed: i32,
    ) -> Result<(), DemoRecordError> {
        let mut configstrings = Vec::new();
        for index in 0..MAX_CONFIGSTRINGS {
            if let Some(value) = game_state.configstring(index)
                && !value.is_empty()
            {
                configstrings.push((index, value));
            }
        }
        self.write_gamestate(
            server_message_sequence,
            reliable_sequence,
            &configstrings,
            baselines,
            client_num,
            checksum_feed,
        )
    }

    /// Write a raw server message payload (`CL_WriteDemoMessage`), enforcing the
    /// `clc.demowaiting` gate until the first non-delta snapshot is observed.
    ///
    /// While the gate is [`DemoWriteGate::WaitingForNonDelta`], the payload is inspected for an
    /// `SVC_SNAPSHOT` whose `delta_num <= 0` (`delta_byte == 0` or
    /// `server_message_sequence - delta_byte <= 0`). Delta-only packets are ignored without
    /// modifying the stream; the first packet carrying a non-delta snapshot unlocks the gate to
    /// [`DemoWriteGate::Active`] and is immediately written.
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] when idle, or
    /// [`DemoRecordError::MessageTooLarge`] if `payload.len()` exceeds [`MAX_DEMO_MSGLEN`].
    pub fn write_raw_message(
        &mut self,
        server_message_sequence: i32,
        payload: &[u8],
    ) -> Result<(), DemoRecordError> {
        let RecorderState::Recording {
            gate,
            writer,
            messages_written,
            ..
        } = &mut self.state
        else {
            return Err(DemoRecordError::NotRecording);
        };

        if payload.len() > MAX_DEMO_MSGLEN {
            return Err(DemoRecordError::MessageTooLarge {
                length: payload.len(),
                max: MAX_DEMO_MSGLEN,
            });
        }

        if *gate == DemoWriteGate::WaitingForNonDelta {
            if payload_has_non_delta_snapshot(payload, server_message_sequence) {
                *gate = DemoWriteGate::Active;
            } else {
                return Ok(());
            }
        }

        writer.write_frame(server_message_sequence, payload)?;
        *messages_written += 1;
        Ok(())
    }

    /// Write a server [`Msg`] after stripping `header_bytes` of netchan sequencing bytes
    /// (`CL_WriteDemoMessage(msg, headerBytes)` in `code/client/cl_main.c`).
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] when idle, [`DemoRecordError::EncodeError`] if
    /// `header_bytes` exceeds `msg.cursize()`, or [`DemoRecordError::MessageTooLarge`] if the
    /// remaining payload exceeds [`MAX_DEMO_MSGLEN`].
    pub fn write_net_message(
        &mut self,
        server_message_sequence: i32,
        msg: &Msg,
        header_bytes: usize,
    ) -> Result<(), DemoRecordError> {
        let Ok(cursize) = usize::try_from(msg.cursize()) else {
            return Err(DemoRecordError::EncodeError(format!(
                "invalid message cursize {}",
                msg.cursize()
            )));
        };
        if header_bytes > cursize {
            return Err(DemoRecordError::EncodeError(format!(
                "header_bytes {header_bytes} exceeds message cursize {cursize}"
            )));
        }
        let Some(payload) = msg.data().get(header_bytes..cursize) else {
            return Err(DemoRecordError::EncodeError(format!(
                "message slice {header_bytes}..{cursize} out of bounds"
            )));
        };
        self.write_raw_message(server_message_sequence, payload)
    }

    /// Stop an active recording session (`CL_StopRecord_f`), append the exact Q3A EOF trailer
    /// `[-1_i32 LE, -1_i32 LE]`, reset to idle, and return the finalized `.dm_68` stream bytes.
    ///
    /// # Errors
    ///
    /// Returns [`DemoRecordError::NotRecording`] if no recording session is active.
    pub fn stop_recording(&mut self) -> Result<Vec<u8>, DemoRecordError> {
        if !matches!(self.state, RecorderState::Recording { .. }) {
            return Err(DemoRecordError::NotRecording);
        }
        let previous = std::mem::replace(&mut self.state, RecorderState::Idle);
        match previous {
            RecorderState::Recording { writer, .. } => Ok(writer.finish()),
            RecorderState::Idle => Err(DemoRecordError::NotRecording),
        }
    }

    /// Consume the recorder, append the exact Q3A EOF trailer `[-1_i32 LE, -1_i32 LE]`
    /// (`0xff_ff_ff_ff, 0xff_ff_ff_ff`) matching `CL_StopRecord_f`, and return the `.dm_68` bytes.
    ///
    /// If the recorder is idle, returns an empty `Vec`.
    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        match self.state {
            RecorderState::Idle => Vec::new(),
            RecorderState::Recording { writer, .. } => writer.finish(),
        }
    }
}

/// Format a sequential auto-demo stem (`demo0000`..`demo9999`), clamping values above `9999`
/// (`CL_DemoFilename` in `code/client/cl_main.c`).
#[must_use]
pub fn demo_filename(number: u16) -> String {
    let clamped = number.min(MAX_AUTO_DEMO_INDEX);
    format!("demo{clamped:04}")
}

/// Resolve ordered VFS candidate paths under `demos/` for a `demo <arg>` command
/// (`CL_PlayDemo_f` + `CL_WalkDemoExt` in `code/client/cl_main.c`).
///
/// If `arg` already specifies a supported `.dm_<protocol>` suffix, returns `vec!["demos/<arg>"]`.
/// Otherwise walks `preferred_protocol` followed by [`DEMO_FALLBACK_PROTOCOLS`] without duplicates.
///
/// # Errors
///
/// Returns [`DemoRecordError::InvalidDemoName`] if `arg` fails demo name validation.
pub fn resolve_demo_candidates(
    arg: &str,
    preferred_protocol: i32,
) -> Result<Vec<String>, DemoRecordError> {
    validate_demo_name(arg)?;

    let mut supported = Vec::with_capacity(DEMO_FALLBACK_PROTOCOLS.len() + 1);
    if preferred_protocol > 0 {
        supported.push(preferred_protocol);
    }
    for &proto in DEMO_FALLBACK_PROTOCOLS {
        if !supported.contains(&proto) {
            supported.push(proto);
        }
    }

    if let Some((stem, ext)) = arg.rsplit_once('.')
        && ext.len() > DEMO_EXTENSION.len()
        && ext[..DEMO_EXTENSION.len()].eq_ignore_ascii_case(DEMO_EXTENSION)
    {
        let proto_part = &ext[DEMO_EXTENSION.len()..];
        if let Ok(explicit_proto) = proto_part.parse::<i32>()
            && supported.contains(&explicit_proto)
        {
            return Ok(vec![format!("demos/{arg}")]);
        }
        if !stem.is_empty() {
            return Ok(supported
                .into_iter()
                .map(|proto| format!("demos/{stem}.{DEMO_EXTENSION}{proto}"))
                .collect());
        }
    }

    Ok(supported
        .into_iter()
        .map(|proto| format!("demos/{arg}.{DEMO_EXTENSION}{proto}"))
        .collect())
}

/// Demo playback pacing mode (`cl_timedemo` in `code/client/cl_cgame.c`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PlaybackMode {
    /// Pace demo packet consumption by `server_time` against elapsed playback time.
    #[default]
    Realtime,
    /// Step deterministically at one frame per demo packet (`timedemo 1`) and track frame timings.
    Timedemo,
}

/// Lifecycle state of [`DemoPlaybackDriver`] (`CA_CONNECTED` -> `CA_PRIMED` -> `CA_ACTIVE` -> EOF).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum PlaybackState {
    /// Waiting for the initial `SVC_GAMESTATE` message (`CA_CONNECTED`).
    #[default]
    WaitingForGamestate,
    /// Gamestate parsed; waiting for the first active snapshot (`CA_PRIMED`).
    Primed,
    /// Actively stepping through snapshots (`CA_ACTIVE`).
    Active,
    /// Demo stream reached EOF (`CL_DemoCompleted`).
    Finished,
}

/// Aggregated timedemo benchmark statistics (`CL_DemoCompleted` in `code/client/cl_main.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TimedemoStats {
    /// Total frames executed during the timedemo run.
    pub frames: u32,
    /// Total elapsed duration in milliseconds.
    pub elapsed_ms: f64,
    /// Mean frame rate in frames per second (`frames * 1000.0 / elapsed_ms`).
    pub average_fps: f64,
    /// Shortest recorded frame duration in milliseconds (`0.0` when `frames == 0`).
    pub min_frame_ms: f64,
    /// Longest recorded frame duration in milliseconds (`0.0` when `frames == 0`).
    pub max_frame_ms: f64,
    /// 99th-percentile frame duration in milliseconds (`0.0` when `frames == 0`).
    pub p99_frame_ms: f64,
}

impl TimedemoStats {
    /// Compute [`TimedemoStats`] from per-frame durations in milliseconds, using the sum of
    /// frame durations as `elapsed_ms`.
    #[must_use]
    pub fn from_frame_durations(durations_ms: &[f64]) -> Self {
        let elapsed_ms: f64 = durations_ms.iter().copied().map(sanitize_duration).sum();
        Self::from_frame_durations_with_elapsed(durations_ms, elapsed_ms)
    }

    /// Compute [`TimedemoStats`] from per-frame durations and an explicit total `elapsed_ms`.
    #[must_use]
    pub fn from_frame_durations_with_elapsed(durations_ms: &[f64], elapsed_ms: f64) -> Self {
        if durations_ms.is_empty() {
            return Self::default();
        }

        let mut sorted: Vec<f64> = durations_ms
            .iter()
            .copied()
            .map(sanitize_duration)
            .collect();
        sorted.sort_by(f64::total_cmp);

        let frames = u32::try_from(sorted.len()).unwrap_or(u32::MAX);
        let safe_elapsed = sanitize_duration(elapsed_ms);
        let average_fps = if safe_elapsed > 0.0 {
            f64::from(frames) * 1000.0 / safe_elapsed
        } else {
            0.0
        };
        let min_frame_ms = sorted.first().copied().unwrap_or(0.0);
        let max_frame_ms = sorted.last().copied().unwrap_or(0.0);
        let p99_frame_ms = percentile_sorted(&sorted, 99);

        Self {
            frames,
            elapsed_ms: safe_elapsed,
            average_fps,
            min_frame_ms,
            max_frame_ms,
            p99_frame_ms,
        }
    }

    /// Format the classic Quake III timedemo completion summary line:
    /// `"1262 frames, 12.3 seconds: 102.6 fps\n"`.
    #[must_use]
    pub fn format_q3_report(&self) -> String {
        let seconds = self.elapsed_ms / 1000.0;
        format!(
            "{} frames, {seconds:.1} seconds: {:.1} fps\n",
            self.frames, self.average_fps
        )
    }
}

/// Compute the nearest-rank `percentile` (`1..=100`) of frame durations in milliseconds.
///
/// Returns `0.0` for an empty slice.
#[must_use]
pub fn percentile_ms(durations_ms: &[f64], percentile: u32) -> f64 {
    if durations_ms.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = durations_ms
        .iter()
        .copied()
        .map(sanitize_duration)
        .collect();
    sorted.sort_by(f64::total_cmp);
    percentile_sorted(&sorted, percentile)
}

/// Compute the population standard deviation of frame durations in milliseconds
/// (`CL_DemoFrameDurationSDev` in `code/client/cl_main.c`).
///
/// Returns `0.0` for an empty slice.
#[must_use]
pub fn frame_duration_stddev_ms(durations_ms: &[f64]) -> f64 {
    let Ok(count_u32) = u32::try_from(durations_ms.len()) else {
        return 0.0;
    };
    if count_u32 == 0 {
        return 0.0;
    }
    let count = f64::from(count_u32);
    let mean = durations_ms
        .iter()
        .copied()
        .map(sanitize_duration)
        .sum::<f64>()
        / count;
    let variance = durations_ms
        .iter()
        .copied()
        .map(sanitize_duration)
        .map(|d| {
            let diff = d - mean;
            diff * diff
        })
        .sum::<f64>()
        / count;
    variance.sqrt()
}

/// Errors produced while decoding or parsing packets in [`DemoPlaybackDriver`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemoPlaybackError {
    /// Failed to decode a `.dm_68` packet frame from [`DemoReader`].
    Demo(DemoError),
    /// Failed to parse the server message bitstream in [`ClientMessageParser`].
    Parse(ParseError),
}

impl fmt::Display for DemoPlaybackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Demo(err) => write!(f, "demo framing error: {err}"),
            Self::Parse(err) => write!(f, "demo message parse error: {err}"),
        }
    }
}

impl std::error::Error for DemoPlaybackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Demo(err) => Some(err),
            Self::Parse(err) => Some(err),
        }
    }
}

impl From<DemoError> for DemoPlaybackError {
    fn from(err: DemoError) -> Self {
        Self::Demo(err)
    }
}

impl From<ParseError> for DemoPlaybackError {
    fn from(err: ParseError) -> Self {
        Self::Parse(err)
    }
}

/// Outcome of a single playback step from [`DemoPlaybackDriver::step`].
#[derive(Clone, Debug, PartialEq)]
pub enum PlaybackStep {
    /// A `.dm_68` packet was read and parsed cleanly.
    Packet {
        /// Server message sequence number from the `.dm_68` frame header.
        sequence: i32,
        /// Decoded server message outcome from [`ClientMessageParser`].
        outcome: Box<ParseOutcome>,
        /// Current virtual playback server time in milliseconds.
        server_time: i32,
    },
    /// In [`PlaybackMode::Realtime`], the playback clock has not yet reached the latest
    /// snapshot's `server_time`, so no new demo packet was consumed.
    Waiting {
        /// Current virtual playback server time in milliseconds.
        server_time: i32,
        /// `server_time` of the latest parsed snapshot being interpolated toward.
        next_snapshot_time: i32,
    },
    /// The demo reached EOF (`(-1, -1)` terminator or end of byte slice).
    EndOfDemo(TimedemoStats),
}

/// Quake III `.dm_68` demo playback and timedemo benchmark driver (`CL_PlayDemo_f`,
/// `CL_ReadDemoMessage`, `CL_SetCGameTime`, and `CL_DemoCompleted`).
#[derive(Clone, Debug)]
pub struct DemoPlaybackDriver<'a> {
    reader: DemoReader<'a>,
    parser: ClientMessageParser,
    mode: PlaybackMode,
    state: PlaybackState,
    packets_read: u32,
    gamestates_received: u32,
    snapshots_parsed: u32,
    dropped_invalid_snapshots: u32,
    server_time: i32,
    sub_ms_remainder: f64,
    first_snapshot_time: Option<i32>,
    latest_snapshot_time: Option<i32>,
    frame_durations_ms: Vec<f64>,
    explicit_elapsed_ms: Option<f64>,
}

impl<'a> DemoPlaybackDriver<'a> {
    /// Create a new playback driver over raw `.dm_68` bytes in the specified [`PlaybackMode`].
    #[must_use]
    pub fn new(data: &'a [u8], mode: PlaybackMode) -> Self {
        Self {
            reader: DemoReader::new(data),
            parser: ClientMessageParser::new(),
            mode,
            state: PlaybackState::WaitingForGamestate,
            packets_read: 0,
            gamestates_received: 0,
            snapshots_parsed: 0,
            dropped_invalid_snapshots: 0,
            server_time: 0,
            sub_ms_remainder: 0.0,
            first_snapshot_time: None,
            latest_snapshot_time: None,
            frame_durations_ms: Vec::new(),
            explicit_elapsed_ms: None,
        }
    }

    /// Active [`PlaybackMode`].
    #[must_use]
    pub const fn mode(&self) -> PlaybackMode {
        self.mode
    }

    /// Switch the playback mode between [`PlaybackMode::Realtime`] and [`PlaybackMode::Timedemo`].
    pub fn set_mode(&mut self, mode: PlaybackMode) {
        self.mode = mode;
    }

    /// Current playback lifecycle [`PlaybackState`].
    #[must_use]
    pub const fn state(&self) -> PlaybackState {
        self.state
    }

    /// Whether playback has reached EOF.
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        matches!(self.state, PlaybackState::Finished)
    }

    /// Borrow the underlying [`DemoReader`].
    #[must_use]
    pub const fn reader(&self) -> &DemoReader<'a> {
        &self.reader
    }

    /// Borrow the underlying [`ClientMessageParser`].
    #[must_use]
    pub const fn parser(&self) -> &ClientMessageParser {
        &self.parser
    }

    /// Mutably borrow the underlying [`ClientMessageParser`].
    pub fn parser_mut(&mut self) -> &mut ClientMessageParser {
        &mut self.parser
    }

    /// Total `.dm_68` packets read and parsed so far.
    #[must_use]
    pub const fn packets_read(&self) -> u32 {
        self.packets_read
    }

    /// Total `SVC_GAMESTATE` messages parsed so far.
    #[must_use]
    pub const fn gamestates_received(&self) -> u32 {
        self.gamestates_received
    }

    /// Total valid snapshots parsed so far.
    #[must_use]
    pub const fn snapshots_parsed(&self) -> u32 {
        self.snapshots_parsed
    }

    /// Total invalid/stale-delta snapshots dropped during parsing.
    #[must_use]
    pub const fn dropped_invalid_snapshots(&self) -> u32 {
        self.dropped_invalid_snapshots
    }

    /// Current virtual playback `server_time` in milliseconds.
    #[must_use]
    pub const fn server_time(&self) -> i32 {
        self.server_time
    }

    /// `server_time` of the most recently parsed valid snapshot, if any.
    #[must_use]
    pub const fn latest_snapshot_time(&self) -> Option<i32> {
        self.latest_snapshot_time
    }

    /// Recorded per-frame durations in milliseconds.
    #[must_use]
    pub fn frame_durations_ms(&self) -> &[f64] {
        &self.frame_durations_ms
    }

    /// Compute current [`TimedemoStats`] from the frames recorded so far.
    #[must_use]
    pub fn timedemo_stats(&self) -> TimedemoStats {
        match self.explicit_elapsed_ms {
            Some(elapsed) => {
                TimedemoStats::from_frame_durations_with_elapsed(&self.frame_durations_ms, elapsed)
            }
            None => TimedemoStats::from_frame_durations(&self.frame_durations_ms),
        }
    }

    /// Convert the parser's latest valid snapshot into a [`CgameSnapshot`] for `cgame`.
    #[must_use]
    pub fn current_cgame_snapshot(&self) -> Option<CgameSnapshot> {
        self.parser
            .latest_snapshot()
            .map(|snap| snap.to_cgame_snapshot(self.parser.server_command_sequence))
    }

    /// Execute one playback step with caller-supplied frame time `delta_ms`.
    ///
    /// - In [`PlaybackMode::Timedemo`]: reads and parses exactly one `.dm_68` packet per call,
    ///   recording `delta_ms` as that frame's duration in [`TimedemoStats`].
    /// - In [`PlaybackMode::Realtime`]: during initial gamestate/priming, reads the next packet
    ///   immediately; once active, advances the virtual clock by `delta_ms` and reads the next
    ///   packet only when `server_time >= latest_snapshot_time` (matching `CL_SetCGameTime`),
    ///   otherwise returning [`PlaybackStep::Waiting`].
    /// - Once EOF is reached, returns [`PlaybackStep::EndOfDemo`] on that call and every
    ///   subsequent call.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlaybackError`] if the underlying `.dm_68` stream is malformed/truncated or
    /// if a server message fails to parse.
    pub fn step(&mut self, delta_ms: f64) -> Result<PlaybackStep, DemoPlaybackError> {
        if self.state == PlaybackState::Finished {
            return Ok(PlaybackStep::EndOfDemo(self.timedemo_stats()));
        }

        let safe_delta = sanitize_duration(delta_ms);

        match self.mode {
            PlaybackMode::Timedemo => self.step_timedemo_packet(safe_delta),
            PlaybackMode::Realtime => self.step_realtime_once(safe_delta),
        }
    }

    /// Advance playback by `delta_ms` and return all steps produced for this frame.
    ///
    /// - In [`PlaybackMode::Realtime`], mirrors `CL_SetCGameTime`'s
    ///   `while (cl.serverTime >= cl.snap.serverTime) { CL_ReadDemoMessage(); }` loop, consuming
    ///   every packet needed to catch up to the advanced clock (or emitting a single
    ///   [`PlaybackStep::Waiting`] if no packet is due yet).
    /// - In [`PlaybackMode::Timedemo`], performs a single one-frame-per-packet step.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlaybackError`] if any packet read or server-message parse fails.
    pub fn advance_realtime(
        &mut self,
        delta_ms: f64,
    ) -> Result<Vec<PlaybackStep>, DemoPlaybackError> {
        if self.state == PlaybackState::Finished {
            return Ok(vec![PlaybackStep::EndOfDemo(self.timedemo_stats())]);
        }

        if self.mode == PlaybackMode::Timedemo {
            return Ok(vec![self.step(delta_ms)?]);
        }

        let safe_delta = sanitize_duration(delta_ms);
        if self.state == PlaybackState::Active {
            self.advance_clock(safe_delta);
            self.frame_durations_ms.push(safe_delta);
        }

        let mut steps = Vec::new();
        loop {
            if self.state == PlaybackState::Active
                && let Some(next_snap_time) = self.latest_snapshot_time
                && self.server_time < next_snap_time
            {
                if steps.is_empty() {
                    steps.push(PlaybackStep::Waiting {
                        server_time: self.server_time,
                        next_snapshot_time: next_snap_time,
                    });
                }
                break;
            }

            let step = self.read_and_parse_packet()?;
            let is_eof = matches!(step, PlaybackStep::EndOfDemo(_));
            steps.push(step);
            if is_eof {
                break;
            }

            if self.state != PlaybackState::Active {
                break;
            }
        }

        Ok(steps)
    }

    /// Run the entire remaining demo to EOF in timedemo benchmark mode, timing each packet with
    /// [`Instant`] and returning the final [`TimedemoStats`].
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlaybackError`] if any packet read or server-message parse fails.
    pub fn run_timedemo(&mut self) -> Result<TimedemoStats, DemoPlaybackError> {
        self.mode = PlaybackMode::Timedemo;
        if self.state == PlaybackState::Finished {
            return Ok(self.timedemo_stats());
        }

        let total_start = Instant::now();
        loop {
            let frame_start = Instant::now();
            let Some(packet) = self.reader.next_packet()? else {
                self.state = PlaybackState::Finished;
                self.explicit_elapsed_ms = Some(total_start.elapsed().as_secs_f64() * 1000.0);
                return Ok(self.timedemo_stats());
            };
            let _outcome = self.apply_packet(packet.sequence, &packet.data)?;
            let frame_ms = frame_start.elapsed().as_secs_f64() * 1000.0;
            self.frame_durations_ms.push(frame_ms);
        }
    }

    fn step_timedemo_packet(&mut self, frame_ms: f64) -> Result<PlaybackStep, DemoPlaybackError> {
        let Some(packet) = self.reader.next_packet()? else {
            self.state = PlaybackState::Finished;
            return Ok(PlaybackStep::EndOfDemo(self.timedemo_stats()));
        };

        let outcome = self.apply_packet(packet.sequence, &packet.data)?;
        self.frame_durations_ms.push(frame_ms);

        Ok(PlaybackStep::Packet {
            sequence: packet.sequence,
            outcome: Box::new(outcome),
            server_time: self.server_time,
        })
    }

    fn step_realtime_once(&mut self, delta_ms: f64) -> Result<PlaybackStep, DemoPlaybackError> {
        if self.state == PlaybackState::Active {
            self.advance_clock(delta_ms);
            self.frame_durations_ms.push(delta_ms);

            if let Some(next_snap_time) = self.latest_snapshot_time
                && self.server_time < next_snap_time
            {
                return Ok(PlaybackStep::Waiting {
                    server_time: self.server_time,
                    next_snapshot_time: next_snap_time,
                });
            }
        }

        self.read_and_parse_packet()
    }

    fn read_and_parse_packet(&mut self) -> Result<PlaybackStep, DemoPlaybackError> {
        let Some(packet) = self.reader.next_packet()? else {
            self.state = PlaybackState::Finished;
            return Ok(PlaybackStep::EndOfDemo(self.timedemo_stats()));
        };

        let outcome = self.apply_packet(packet.sequence, &packet.data)?;
        Ok(PlaybackStep::Packet {
            sequence: packet.sequence,
            outcome: Box::new(outcome),
            server_time: self.server_time,
        })
    }

    fn apply_packet(
        &mut self,
        sequence: i32,
        payload: &[u8],
    ) -> Result<ParseOutcome, DemoPlaybackError> {
        let outcome = self.parser.parse_server_message(payload, sequence)?;
        self.packets_read = self.packets_read.saturating_add(1);

        if outcome.received_gamestate {
            self.gamestates_received = self.gamestates_received.saturating_add(1);
            self.state = PlaybackState::Primed;
            self.first_snapshot_time = None;
            self.latest_snapshot_time = None;
            self.sub_ms_remainder = 0.0;
        }

        if outcome.dropped_invalid_snapshot {
            self.dropped_invalid_snapshots = self.dropped_invalid_snapshots.saturating_add(1);
        }

        if let Some(ref snap) = outcome.snapshot {
            self.snapshots_parsed = self.snapshots_parsed.saturating_add(1);
            self.latest_snapshot_time = Some(snap.server_time);

            let is_active_snap = (snap.snap_flags & SNAPFLAG_NOT_ACTIVE) == 0;
            if self.first_snapshot_time.is_none() && is_active_snap {
                self.first_snapshot_time = Some(snap.server_time);
                self.server_time = snap.server_time;
                self.sub_ms_remainder = 0.0;
                self.state = PlaybackState::Active;
            } else if self.mode == PlaybackMode::Timedemo {
                self.server_time = snap.server_time;
            }
        }

        Ok(outcome)
    }

    fn advance_clock(&mut self, delta_ms: f64) {
        let total = self.sub_ms_remainder + delta_ms;
        let whole_ms = clamped_floor_ms(total);
        self.sub_ms_remainder = (total - f64::from(whole_ms)).clamp(0.0, 1.0);
        self.server_time = self.server_time.saturating_add(whole_ms);
    }
}

fn encode_gamestate_packet(
    reliable_sequence: i32,
    server_command_sequence: i32,
    configstrings: &[(usize, &str)],
    baselines: &[EntityState],
    client_num: i32,
    checksum_feed: i32,
) -> Result<Vec<u8>, DemoRecordError> {
    let mut msg = Msg::new(MAX_DEMO_MSGLEN);
    msg.bitstream();

    msg.write_long(reliable_sequence);
    msg.write_byte(SVC_GAMESTATE);
    msg.write_long(server_command_sequence);

    write_gamestate_configstrings(&mut msg, configstrings)?;
    write_gamestate_baselines(&mut msg, baselines)?;

    msg.write_byte(SVC_EOF);
    msg.write_long(client_num);
    msg.write_long(checksum_feed);
    msg.write_byte(SVC_EOF);

    if msg.overflowed() {
        return Err(DemoRecordError::MessageTooLarge {
            length: MAX_DEMO_MSGLEN + 1,
            max: MAX_DEMO_MSGLEN,
        });
    }

    let Ok(cursize) = usize::try_from(msg.cursize()) else {
        return Err(DemoRecordError::EncodeError(format!(
            "invalid encoded gamestate length {}",
            msg.cursize()
        )));
    };
    let Some(payload) = msg.data().get(..cursize) else {
        return Err(DemoRecordError::MessageTooLarge {
            length: cursize,
            max: MAX_DEMO_MSGLEN,
        });
    };
    Ok(payload.to_vec())
}

fn write_gamestate_configstrings(
    msg: &mut Msg,
    configstrings: &[(usize, &str)],
) -> Result<(), DemoRecordError> {
    let mut total_gamestate_chars = 1_usize;
    for &(index, value) in configstrings {
        if index >= MAX_CONFIGSTRINGS {
            return Err(DemoRecordError::EncodeError(format!(
                "configstring index {index} out of range (max {})",
                MAX_CONFIGSTRINGS - 1
            )));
        }
        if value.is_empty() {
            continue;
        }
        if value.len() >= BIG_INFO_STRING {
            return Err(DemoRecordError::EncodeError(format!(
                "configstring {index} length {} reaches BIG_INFO_STRING ({BIG_INFO_STRING})",
                value.len()
            )));
        }
        total_gamestate_chars = total_gamestate_chars
            .saturating_add(value.len())
            .saturating_add(1);
        if total_gamestate_chars > MAX_GAMESTATE_CHARS {
            return Err(DemoRecordError::EncodeError(format!(
                "configstrings exceed MAX_GAMESTATE_CHARS ({MAX_GAMESTATE_CHARS})"
            )));
        }
        let Ok(index_i32) = i32::try_from(index) else {
            return Err(DemoRecordError::EncodeError(format!(
                "configstring index {index} overflows i32"
            )));
        };
        msg.write_byte(SVC_CONFIGSTRING);
        msg.write_short(index_i32);
        msg.write_big_string(value);
        if msg.overflowed() {
            return Err(DemoRecordError::MessageTooLarge {
                length: MAX_DEMO_MSGLEN + 1,
                max: MAX_DEMO_MSGLEN,
            });
        }
    }
    Ok(())
}

fn write_gamestate_baselines(
    msg: &mut Msg,
    baselines: &[EntityState],
) -> Result<(), DemoRecordError> {
    let null_state = EntityState::default();
    for ent in baselines {
        if ent.number == 0 {
            continue;
        }
        if !(0..MAX_GENTITIES).contains(&ent.number) {
            return Err(DemoRecordError::EncodeError(format!(
                "baseline entity number {} out of range (0..{MAX_GENTITIES})",
                ent.number
            )));
        }
        msg.write_byte(SVC_BASELINE);
        msg.write_delta_entity(&null_state, Some(ent), true);
        if msg.overflowed() {
            return Err(DemoRecordError::MessageTooLarge {
                length: MAX_DEMO_MSGLEN + 1,
                max: MAX_DEMO_MSGLEN,
            });
        }
    }
    Ok(())
}

fn validate_demo_name(name: &str) -> Result<(), DemoRecordError> {
    if name.is_empty()
        || name.len() > MAX_DEMO_NAME_LEN
        || name.trim() != name
        || name == "."
        || name == ".."
        || name.contains("..")
        || name.chars().any(is_disallowed_demo_char)
    {
        return Err(DemoRecordError::InvalidDemoName(name.to_string()));
    }
    Ok(())
}

const fn is_disallowed_demo_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        )
}

fn normalize_existing_demo_entry(entry: &str) -> String {
    let lower = entry.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("demos/")
        .or_else(|| lower.strip_prefix("demos\\"))
        .unwrap_or(&lower);
    stripped.to_string()
}

/// Inspect a Q3A Huffman-bitstream server message to determine whether it contains a
/// non-delta `SVC_SNAPSHOT` (`delta_num <= 0`), matching `CL_ParseSnapshot`'s
/// `clc.demowaiting = qfalse` transition.
fn payload_has_non_delta_snapshot(payload: &[u8], server_message_sequence: i32) -> bool {
    if payload.is_empty() {
        return false;
    }

    let mut msg = Msg::from_bytes(payload);
    msg.begin_reading();

    let _reliable_ack = msg.read_long();
    if msg.readcount() > msg.cursize() {
        return false;
    }

    loop {
        if msg.readcount() > msg.cursize() {
            return false;
        }
        let cmd = msg.read_byte();
        if msg.readcount() > msg.cursize() || cmd == SVC_EOF {
            return false;
        }
        match cmd {
            SVC_NOP => {}
            SVC_SERVERCOMMAND => {
                let _seq = msg.read_long();
                if msg.readcount() > msg.cursize() {
                    return false;
                }
                let _text = msg.read_string();
                if msg.readcount() > msg.cursize() {
                    return false;
                }
            }
            SVC_SNAPSHOT => {
                let _server_time = msg.read_long();
                if msg.readcount() > msg.cursize() {
                    return false;
                }
                let delta_byte = msg.read_byte();
                if msg.readcount() > msg.cursize() {
                    return false;
                }
                let delta_num = if delta_byte == 0 {
                    -1
                } else {
                    server_message_sequence.wrapping_sub(delta_byte)
                };
                return delta_num <= 0;
            }
            _ => return false,
        }
    }
}

fn sanitize_duration(ms: f64) -> f64 {
    if ms.is_finite() && ms >= 0.0 { ms } else { 0.0 }
}

fn percentile_sorted(sorted: &[f64], percentile: u32) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let clamped_pct = usize::try_from(percentile.clamp(1, 100)).unwrap_or(100);
    let rank = sorted.len().saturating_mul(clamped_pct).div_ceil(100);
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted.get(index).copied().unwrap_or(0.0)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "value is explicitly clamped to [0.0, i32::MAX] before truncating fractional milliseconds"
)]
fn clamped_floor_ms(ms: f64) -> i32 {
    if !ms.is_finite() || ms <= 0.0 {
        return 0;
    }
    ms.floor().min(f64::from(i32::MAX)) as i32
}
