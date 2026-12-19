//! Live Quake III Arena `.dm_68`/`.dm_71` demo playback, timedemo benchmark, and
//! demo recording controller for the `ioquake3` client.
//!
//! Bridges [`ioq3_cgame::cl_demo_rec`], [`ioq3_cgame::cg_runtime::CgRuntime`], and
//! [`ioq3_qcommon::pak::PakSet`] so console commands (`/demo <name>`, `/timedemo 1`,
//! `/record [name]`, `/stoprecord`, `/nextdemo`) can drive full native demo playback
//! and `.dm_68` recording directly inside the client loop.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired into platform.rs after parallel client modules complete"
    )
)]

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ioq3_cgame::cg_runtime::{CgFrameReport, CgRuntime, CgRuntimeConfig};
use ioq3_cgame::cg_snapshot::CS_MUSIC;
use ioq3_cgame::cg_view::PmovePredictor;
use ioq3_cgame::cl_demo_rec::{
    DEFAULT_DEMO_PROTOCOL, DEMO_EXTENSION, DemoPlaybackError, DemoRecordError, DemoRecorder,
    DemoWriteGate, MAX_AUTO_DEMO_INDEX, PlaybackMode, PlaybackState, SNAPFLAG_NOT_ACTIVE,
    TimedemoStats, demo_filename, resolve_demo_candidates,
};
use ioq3_cgame::cl_parse::{ClientMessageParser, ParseError, ParseOutcome};
use ioq3_cgame::demo::{DemoError, DemoPacket, DemoReader};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_renderer::types::RefExport;

/// Secondary ioquake3 demo protocol version (`.dm_71`).
const IOQ3_DEMO_PROTOCOL: i32 = 71;

/// Playback pacing mode for [`ClientDemoPlayer`] (`cl_timedemo`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum DemoMode {
    /// Pace demo packet consumption in real time against snapshot `server_time`.
    #[default]
    RealTime,
    /// Benchmark mode (`timedemo 1`): advance one demo packet per frame and measure FPS.
    TimeDemo,
}

impl From<DemoMode> for PlaybackMode {
    fn from(mode: DemoMode) -> Self {
        match mode {
            DemoMode::RealTime => Self::Realtime,
            DemoMode::TimeDemo => Self::Timedemo,
        }
    }
}

impl From<PlaybackMode> for DemoMode {
    fn from(mode: PlaybackMode) -> Self {
        match mode {
            PlaybackMode::Realtime => Self::RealTime,
            PlaybackMode::Timedemo => Self::TimeDemo,
        }
    }
}

/// Errors produced while opening, parsing, loading maps for, or recording a demo.
#[derive(Debug)]
pub(crate) enum DemoPlayError {
    /// Requested demo could not be located on disk or inside the loaded `.pk3` archives.
    NotFound(String),
    /// Filesystem or archive I/O failure while reading or writing a demo file.
    Io(std::io::Error),
    /// Demo framing, server-message parsing, or demo-name validation failed.
    Parse(String),
    /// Loading the map `.bsp` or constructing its [`ClipMap`] failed.
    BspLoad(String),
}

impl fmt::Display for DemoPlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(name) => write!(f, "demo not found: {name}"),
            Self::Io(err) => write!(f, "demo I/O error: {err}"),
            Self::Parse(msg) => write!(f, "demo parse error: {msg}"),
            Self::BspLoad(msg) => write!(f, "demo BSP load error: {msg}"),
        }
    }
}

impl std::error::Error for DemoPlayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::NotFound(_) | Self::Parse(_) | Self::BspLoad(_) => None,
        }
    }
}

impl From<std::io::Error> for DemoPlayError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<DemoError> for DemoPlayError {
    fn from(err: DemoError) -> Self {
        Self::Parse(err.to_string())
    }
}

impl From<ParseError> for DemoPlayError {
    fn from(err: ParseError) -> Self {
        Self::Parse(err.to_string())
    }
}

impl From<DemoPlaybackError> for DemoPlayError {
    fn from(err: DemoPlaybackError) -> Self {
        Self::Parse(err.to_string())
    }
}

impl From<DemoRecordError> for DemoPlayError {
    fn from(err: DemoRecordError) -> Self {
        Self::Parse(err.to_string())
    }
}

/// Result of advancing and rendering one frame in [`ClientDemoPlayer::step_and_render`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DemoStepOutcome {
    /// Demo playback is active and produced a rendered [`CgFrameReport`].
    Playing {
        /// Telemetry returned by [`CgRuntime::draw_active_frame`].
        frame_report: CgFrameReport,
        /// Number of `.dm_68`/`.dm_71` packets consumed during this step.
        packets_consumed: usize,
        /// Active map name from the current gamestate (`mapname`).
        map_name: String,
    },
    /// Demo reached EOF (`(-1, -1)` terminator or end of stream).
    Finished {
        /// Classic Quake III timedemo completion summary (`"<N> frames, <S> seconds: <F> fps"`).
        summary: String,
        /// Total frames rendered across the demo session.
        total_frames: u32,
        /// Mean frame rate in frames per second across the run.
        avg_fps: f32,
    },
}

/// Zero-sized no-op [`PmovePredictor`] used during authoritative demo playback.
#[derive(Clone, Copy, Debug, Default)]
struct DemoNoOpPredictor;

impl PmovePredictor for DemoNoOpPredictor {
    fn step(&mut self, _ps: &mut PlayerState, _cmd: &UserCmd, _clip_map: Option<&ClipMap>) {}
}

/// Live Quake III `.dm_68`/`.dm_71` demo playback and timedemo controller.
#[derive(Debug)]
pub(crate) struct ClientDemoPlayer {
    demo_bytes: Vec<u8>,
    byte_offset: usize,
    stream_eof: bool,
    resolved_path: String,
    parser: ClientMessageParser,
    runtime: CgRuntime,
    clip_map: Option<ClipMap>,
    mode: DemoMode,
    state: PlaybackState,
    map_name: String,
    last_music: Option<String>,
    pending_music: Option<String>,
    packets_read: usize,
    frames_rendered: u32,
    server_time: i32,
    first_snapshot_time: Option<i32>,
    latest_snapshot_time: Option<i32>,
    frame_durations_ms: Vec<f64>,
}

impl ClientDemoPlayer {
    /// Open a `.dm_68`/`.dm_71` demo from the local filesystem or [`PakSet`], parse its initial
    /// `SVC_GAMESTATE`, load the referenced map BSP and [`ClipMap`], and initialize [`CgRuntime`].
    ///
    /// Lookup resolves `<name>`, `<name>.dm_68`, `<name>.dm_71`, `demos/<name>`,
    /// `demos/<name>.dm_68`, `demos/<name>.dm_71`, and legacy fallback protocols on disk first
    /// and then inside `paks`.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`DemoPlayError::NotFound`] if no candidate exists on disk or in `paks`;
    /// - [`DemoPlayError::Io`] if reading the demo bytes fails;
    /// - [`DemoPlayError::Parse`] if packet framing or the initial gamestate fails to parse,
    ///   or EOF occurs before receiving a gamestate;
    /// - [`DemoPlayError::BspLoad`] if a present map `.bsp` fails to read or parse into a
    ///   [`ClipMap`].
    pub(crate) fn open_from_paks_or_disk<R: RefExport>(
        name: &str,
        mode: DemoMode,
        paks: &PakSet,
        config: CgRuntimeConfig,
        renderer: &mut R,
    ) -> Result<Self, DemoPlayError> {
        let (resolved_path, demo_bytes) = load_demo_bytes(name, paks)?;
        let runtime = CgRuntime::init(config, renderer);

        let mut player = Self {
            demo_bytes,
            byte_offset: 0,
            stream_eof: false,
            resolved_path,
            parser: ClientMessageParser::new(),
            runtime,
            clip_map: None,
            mode,
            state: PlaybackState::WaitingForGamestate,
            map_name: String::new(),
            last_music: None,
            pending_music: None,
            packets_read: 0,
            frames_rendered: 0,
            server_time: 0,
            first_snapshot_time: None,
            latest_snapshot_time: None,
            frame_durations_ms: Vec::new(),
        };

        // Read leading demo packets until the initial `SVC_GAMESTATE` is received.
        loop {
            let Some(packet) = player.read_next_packet()? else {
                return Err(DemoPlayError::Parse(format!(
                    "demo '{}' reached EOF before initial gamestate",
                    player.resolved_path
                )));
            };
            let outcome = player
                .parser
                .parse_server_message(&packet.data, packet.sequence)?;
            player.packets_read = player.packets_read.saturating_add(1);
            let received_gamestate = outcome.received_gamestate;
            player.apply_parsed_outcome(&outcome);
            if received_gamestate {
                break;
            }
        }

        let map_path = player.runtime.server_info.map_path.clone();
        if !map_path.is_empty() {
            player.clip_map = load_optional_clip_map(&map_path, paks)?;
            renderer.load_world(&map_path);
        }

        Ok(player)
    }

    /// Advance demo playback by `dt_ms` milliseconds and render one frame via
    /// [`CgRuntime::draw_active_frame`].
    ///
    /// Callers should bracket each frame with [`RefExport::begin_frame`] and
    /// [`RefExport::end_frame`] (matching [`CgRuntime::draw_active_frame`]).
    ///
    /// - In [`DemoMode::TimeDemo`]: reads and applies at most one demo packet per call. Passing
    ///   `dt_ms > 0` records `dt_ms` as the frame duration; passing `dt_ms <= 0` measures wall
    ///   render time with [`Instant`].
    /// - In [`DemoMode::RealTime`]: primes to the first active snapshot, then advances the
    ///   playback clock by `dt_ms`, consuming packets only when `server_time >= latest_snapshot_time`.
    /// - On EOF (or after finishing): returns [`DemoStepOutcome::Finished`] with Q3A-formatted
    ///   timedemo summary statistics.
    pub(crate) fn step_and_render<R: RefExport>(
        &mut self,
        dt_ms: i32,
        renderer: &mut R,
    ) -> DemoStepOutcome {
        if self.state == PlaybackState::Finished {
            return self.finished_outcome();
        }

        let frame_start = Instant::now();
        let step_dt_ms = dt_ms.max(0);

        let packets_consumed = match self.mode {
            DemoMode::TimeDemo => match self.advance_timedemo_packet() {
                PacketAdvance::Continue(count) => count,
                PacketAdvance::EndOfStream => return self.finished_outcome(),
            },
            DemoMode::RealTime => match self.advance_realtime_packets(step_dt_ms) {
                PacketAdvance::Continue(count) => count,
                PacketAdvance::EndOfStream => return self.finished_outcome(),
            },
        };

        let mut predictor = DemoNoOpPredictor;
        let frame_report = self.runtime.draw_active_frame(
            self.server_time,
            &[],
            self.clip_map.as_ref(),
            &mut predictor,
            renderer,
        );
        self.refresh_music_from_configstrings();

        let frame_duration_ms = if step_dt_ms > 0 {
            f64::from(step_dt_ms)
        } else {
            frame_start.elapsed().as_secs_f64() * 1000.0
        };
        self.frame_durations_ms.push(frame_duration_ms);
        self.frames_rendered = self.frames_rendered.saturating_add(1);

        DemoStepOutcome::Playing {
            frame_report,
            packets_consumed,
            map_name: self.map_name.clone(),
        }
    }

    /// Active map name from the demo's `CS_SERVERINFO` (`mapname`).
    #[must_use]
    pub(crate) fn map_name(&self) -> &str {
        &self.map_name
    }

    /// Take the latest pending `CS_MUSIC` configstring change emitted by the demo, if any.
    pub(crate) fn take_music_change(&mut self) -> Option<String> {
        self.pending_music.take()
    }

    /// Total `.dm_68`/`.dm_71` packets read and parsed so far (including gamestate packets).
    #[must_use]
    pub(crate) const fn packets_read(&self) -> usize {
        self.packets_read
    }

    /// Total frames rendered via [`Self::step_and_render`].
    #[must_use]
    pub(crate) const fn frames_rendered(&self) -> u32 {
        self.frames_rendered
    }

    /// Active playback pacing [`DemoMode`].
    #[must_use]
    pub(crate) const fn mode(&self) -> DemoMode {
        self.mode
    }

    /// Switch playback pacing between [`DemoMode::RealTime`] and [`DemoMode::TimeDemo`].
    pub(crate) const fn set_mode(&mut self, mode: DemoMode) {
        self.mode = mode;
    }

    /// Whether playback has reached end-of-demo.
    #[must_use]
    pub(crate) const fn is_finished(&self) -> bool {
        matches!(self.state, PlaybackState::Finished)
    }

    /// Resolved path or archive entry name from which this demo was opened.
    #[must_use]
    pub(crate) fn resolved_path(&self) -> &str {
        &self.resolved_path
    }

    /// Loaded collision [`ClipMap`] for the current demo map, if available.
    #[must_use]
    pub(crate) const fn clip_map(&self) -> Option<&ClipMap> {
        self.clip_map.as_ref()
    }

    /// Borrow the underlying [`CgRuntime`].
    #[must_use]
    pub(crate) const fn runtime(&self) -> &CgRuntime {
        &self.runtime
    }

    /// Mutably borrow the underlying [`CgRuntime`].
    pub(crate) const fn runtime_mut(&mut self) -> &mut CgRuntime {
        &mut self.runtime
    }

    /// Current aggregated [`TimedemoStats`] across all rendered frames so far.
    #[must_use]
    pub(crate) fn timedemo_stats(&self) -> TimedemoStats {
        TimedemoStats::from_frame_durations(&self.frame_durations_ms)
    }

    fn read_next_packet(&mut self) -> Result<Option<DemoPacket>, DemoError> {
        if self.stream_eof {
            return Ok(None);
        }
        let slice = self.demo_bytes.get(self.byte_offset..).unwrap_or(&[]);
        let mut reader = DemoReader::new(slice);
        let packet = reader.next_packet()?;
        self.byte_offset = self.byte_offset.saturating_add(reader.position());
        if reader.is_eof() {
            self.stream_eof = true;
        }
        Ok(packet)
    }

    fn consume_one_packet(&mut self) -> PacketReadResult {
        let Ok(Some(packet)) = self.read_next_packet() else {
            self.state = PlaybackState::Finished;
            return PacketReadResult::EndOfStream;
        };

        let Ok(outcome) = self
            .parser
            .parse_server_message(&packet.data, packet.sequence)
        else {
            self.state = PlaybackState::Finished;
            return PacketReadResult::EndOfStream;
        };

        self.packets_read = self.packets_read.saturating_add(1);
        self.apply_parsed_outcome(&outcome);
        PacketReadResult::Consumed
    }

    fn apply_parsed_outcome(&mut self, outcome: &ParseOutcome) {
        self.runtime.ingest_parse_outcome(&self.parser, outcome);

        if outcome.received_gamestate {
            self.map_name.clone_from(&self.runtime.server_info.map_name);
            self.state = PlaybackState::Primed;
            self.first_snapshot_time = None;
            self.latest_snapshot_time = None;
            self.refresh_music_from_configstrings();
        }

        if let Some(ref snap) = outcome.snapshot {
            self.latest_snapshot_time = Some(snap.server_time);
            let is_active_snap = (snap.snap_flags & SNAPFLAG_NOT_ACTIVE) == 0;
            if self.first_snapshot_time.is_none() && is_active_snap {
                self.first_snapshot_time = Some(snap.server_time);
                self.server_time = snap.server_time;
                self.state = PlaybackState::Active;
            } else if self.mode == DemoMode::TimeDemo {
                self.server_time = snap.server_time;
            }
        }
    }

    fn refresh_music_from_configstrings(&mut self) {
        let current = self
            .runtime
            .configstrings
            .get(CS_MUSIC)
            .unwrap_or_default()
            .trim();
        if self.last_music.as_deref() == Some(current) {
            return;
        }
        if self.last_music.is_none() && current.is_empty() {
            return;
        }
        self.last_music = Some(current.to_owned());
        self.pending_music = Some(current.to_owned());
    }

    fn advance_timedemo_packet(&mut self) -> PacketAdvance {
        match self.consume_one_packet() {
            PacketReadResult::Consumed => PacketAdvance::Continue(1),
            PacketReadResult::EndOfStream => PacketAdvance::EndOfStream,
        }
    }

    fn advance_realtime_packets(&mut self, dt_ms: i32) -> PacketAdvance {
        let mut consumed = 0_usize;

        if self.state == PlaybackState::Active {
            self.server_time = self.server_time.saturating_add(dt_ms);
        } else {
            // Prime until we observe the first active snapshot or reach EOF.
            while self.state != PlaybackState::Active {
                match self.consume_one_packet() {
                    PacketReadResult::Consumed => {
                        consumed = consumed.saturating_add(1);
                    }
                    PacketReadResult::EndOfStream => return PacketAdvance::EndOfStream,
                }
            }
            return PacketAdvance::Continue(consumed);
        }

        while let Some(next_snap_time) = self.latest_snapshot_time {
            if self.server_time < next_snap_time {
                break;
            }
            match self.consume_one_packet() {
                PacketReadResult::Consumed => {
                    consumed = consumed.saturating_add(1);
                    if self.state != PlaybackState::Active {
                        break;
                    }
                }
                PacketReadResult::EndOfStream => return PacketAdvance::EndOfStream,
            }
        }

        PacketAdvance::Continue(consumed)
    }

    fn finished_outcome(&self) -> DemoStepOutcome {
        let stats = self.timedemo_stats();
        let summary = stats.format_q3_report().trim_end().to_owned();
        DemoStepOutcome::Finished {
            summary,
            total_frames: self.frames_rendered,
            avg_fps: f64_to_f32_non_negative(stats.average_fps),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PacketReadResult {
    Consumed,
    EndOfStream,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PacketAdvance {
    Continue(usize),
    EndOfStream,
}

/// Live Quake III `.dm_68` demo file recorder backed by [`DemoRecorder`].
#[derive(Debug)]
pub(crate) struct ClientDemoRecorder {
    output_path: PathBuf,
    writer: BufWriter<File>,
    recorder: DemoRecorder,
}

impl ClientDemoRecorder {
    /// Start recording a new `.dm_68` demo file.
    ///
    /// - When `auto_dir` is `Some(dir)`, creates `dir` if needed, scans existing files, and
    ///   selects the first unused sequential filename (`demo0000.dm_68`, `demo0001.dm_68`, ..., or
    ///   `<prefix>0000.dm_68` when a custom `prefix` is supplied) via [`ioq3_cgame::cl_demo_rec`].
    /// - When `auto_dir` is `None`, writes to `output_path` (appending `.dm_68` automatically if
    ///   `output_path` has no file extension) and creates any missing parent directories.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if the target path/prefix is empty or invalid, or
    /// [`DemoPlayError::Io`] if directory creation, directory scanning, or file creation fails.
    pub(crate) fn start(
        output_path: &Path,
        auto_dir: Option<&Path>,
        prefix: Option<&str>,
    ) -> Result<Self, DemoPlayError> {
        Self::start_with_protocol(output_path, auto_dir, prefix, DEFAULT_DEMO_PROTOCOL)
    }

    /// Start recording a new `.dm_<protocol>` demo file (`.dm_68` for protocol 68, `.dm_71`
    /// for ioquake3 protocol 71).
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if the target path/prefix is empty or invalid, or
    /// [`DemoPlayError::Io`] if directory creation, directory scanning, or file creation fails.
    pub(crate) fn start_with_protocol(
        output_path: &Path,
        auto_dir: Option<&Path>,
        prefix: Option<&str>,
        protocol: i32,
    ) -> Result<Self, DemoPlayError> {
        let effective_protocol = if protocol == IOQ3_DEMO_PROTOCOL {
            IOQ3_DEMO_PROTOCOL
        } else {
            DEFAULT_DEMO_PROTOCOL
        };
        let resolved_path = match auto_dir {
            Some(dir) => resolve_auto_demo_path(dir, prefix, effective_protocol)?,
            None => resolve_explicit_demo_path(output_path, effective_protocol)?,
        };

        if let Some(parent) = resolved_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let file_name = resolved_path
            .file_name()
            .and_then(|os| os.to_str())
            .ok_or_else(|| {
                DemoPlayError::Parse(format!(
                    "invalid demo output filename: {}",
                    resolved_path.display()
                ))
            })?;

        let recorder = DemoRecorder::start(file_name)?;
        let file = File::create(&resolved_path)?;

        Ok(Self {
            output_path: resolved_path,
            writer: BufWriter::new(file),
            recorder,
        })
    }

    /// Encode and write an initial synthetic `SVC_GAMESTATE` packet from live client state
    /// (`CL_Record_f`), leaving the write gate in [`DemoWriteGate::WaitingForNonDelta`].
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if encoding fails or the message exceeds `MAX_DEMO_MSGLEN`.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors CL_Record_f synthetic gamestate fields"
    )]
    pub(crate) fn record_synthetic_gamestate(
        &mut self,
        server_message_sequence: i32,
        reliable_sequence: i32,
        server_command_sequence: i32,
        configstrings: &[(usize, &str)],
        baselines: &[EntityState],
        client_num: i32,
        checksum_feed: i32,
    ) -> Result<(), DemoPlayError> {
        self.recorder
            .set_server_command_sequence(server_command_sequence)?;
        self.recorder.write_gamestate(
            server_message_sequence,
            reliable_sequence,
            configstrings,
            baselines,
            client_num,
            checksum_feed,
        )?;
        Ok(())
    }

    /// Unlock [`DemoWriteGate::WaitingForNonDelta`] once a non-delta snapshot has been parsed
    /// (`clc.demowaiting = qfalse`).
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if recording is not active.
    pub(crate) fn notify_non_delta_snapshot(&mut self) -> Result<(), DemoPlayError> {
        self.recorder.notify_non_delta_snapshot()?;
        Ok(())
    }

    /// Record a framed `SVC_GAMESTATE` packet (`seq`, `payload`) and arm the
    /// [`DemoWriteGate::WaitingForNonDelta`] gate (`clc.demowaiting`) until the first non-delta
    /// snapshot is recorded.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if `payload` exceeds `MAX_DEMO_MSGLEN` or recording is
    /// not active.
    pub(crate) fn record_gamestate(
        &mut self,
        seq: i32,
        payload: &[u8],
    ) -> Result<(), DemoPlayError> {
        self.recorder.set_write_gate(DemoWriteGate::Active)?;
        let write_result = self.recorder.write_raw_message(seq, payload);
        let _ = self
            .recorder
            .set_write_gate(DemoWriteGate::WaitingForNonDelta);
        write_result?;
        Ok(())
    }

    /// Record a framed server snapshot/message packet (`seq`, `payload`), honoring
    /// [`DemoWriteGate::WaitingForNonDelta`] until a non-delta snapshot unlocks the stream.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if `payload` exceeds `MAX_DEMO_MSGLEN` or recording is
    /// not active.
    pub(crate) fn record_snapshot(
        &mut self,
        seq: i32,
        payload: &[u8],
    ) -> Result<(), DemoPlayError> {
        self.recorder.write_raw_message(seq, payload)?;
        Ok(())
    }

    /// Append the authentic Quake III `(-1, -1)` EOF trailer, flush the file to disk, and return
    /// `(output_path, packets_written)`.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Io`] if writing or flushing the `.dm_68` file fails.
    pub(crate) fn stop(mut self) -> Result<(PathBuf, usize), DemoPlayError> {
        let packets_written = self.recorder.messages_written();
        let bytes = self.recorder.finish();
        self.writer.write_all(&bytes)?;
        self.writer.flush()?;
        Ok((self.output_path, packets_written))
    }

    /// Destination path of the active `.dm_68` recording file.
    #[must_use]
    pub(crate) fn output_path(&self) -> &Path {
        &self.output_path
    }

    /// Number of framed packets currently accepted into the demo stream (excluding EOF).
    #[must_use]
    pub(crate) const fn packets_written(&self) -> usize {
        self.recorder.messages_written()
    }

    /// Current recording write gate (`clc.demowaiting`).
    #[must_use]
    pub(crate) const fn write_gate(&self) -> Option<DemoWriteGate> {
        self.recorder.write_gate()
    }

    /// Active demo filename (`demo0000.dm_68`), or `""` when idle.
    #[must_use]
    pub(crate) fn demo_name(&self) -> &str {
        self.recorder.demo_name().unwrap_or("")
    }

    /// Serialized demo bytes currently buffered (excluding EOF trailer), for HUD display.
    #[must_use]
    pub(crate) fn bytes_written(&self) -> usize {
        self.recorder.bytes_written()
    }
}

/// Build the ordered list of filesystem / VFS candidate paths for a demo name.
///
/// Checks direct paths (`<name>`, `<name>.dm_68`, `<name>.dm_71`) followed by `demos/`-prefixed
/// candidates (`demos/<name>`, `demos/<name>.dm_68`, `demos/<name>.dm_71`, plus legacy fallback
/// protocols from [`resolve_demo_candidates`]).
#[must_use]
pub(crate) fn normalize_demo_candidates(name: &str) -> Vec<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let normalized = trimmed.replace('\\', "/");
    let mut candidates = Vec::new();
    let mut push_unique = |candidate: String| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };

    push_unique(normalized.clone());
    if !has_demo_extension(&normalized) {
        push_unique(format!(
            "{normalized}.{DEMO_EXTENSION}{DEFAULT_DEMO_PROTOCOL}"
        ));
        push_unique(format!("{normalized}.{DEMO_EXTENSION}{IOQ3_DEMO_PROTOCOL}"));
    }

    if !Path::new(trimmed).is_absolute() {
        let stripped = strip_demos_prefix(&normalized);
        if !stripped.is_empty() {
            push_unique(format!("demos/{stripped}"));
            if let Ok(resolved) = resolve_demo_candidates(stripped, DEFAULT_DEMO_PROTOCOL) {
                for candidate in resolved {
                    push_unique(candidate);
                }
            } else if !has_demo_extension(stripped) {
                push_unique(format!(
                    "demos/{stripped}.{DEMO_EXTENSION}{DEFAULT_DEMO_PROTOCOL}"
                ));
                push_unique(format!(
                    "demos/{stripped}.{DEMO_EXTENSION}{IOQ3_DEMO_PROTOCOL}"
                ));
            }
        }
    }

    candidates
}

fn load_demo_bytes(name: &str, paks: &PakSet) -> Result<(String, Vec<u8>), DemoPlayError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(DemoPlayError::NotFound(name.to_owned()));
    }

    let raw_path = Path::new(trimmed);
    if raw_path.is_file() {
        let bytes = fs::read(raw_path)?;
        return Ok((trimmed.to_owned(), bytes));
    }

    let candidates = normalize_demo_candidates(trimmed);
    for candidate in &candidates {
        let disk_path = Path::new(candidate);
        if disk_path.is_file() {
            let bytes = fs::read(disk_path)?;
            return Ok((candidate.clone(), bytes));
        }
        if let Some(basedir) = paks.basedir() {
            let base_path = basedir.join(candidate);
            if base_path.is_file() {
                let bytes = fs::read(&base_path)?;
                return Ok((candidate.clone(), bytes));
            }
        }
    }

    for candidate in &candidates {
        match paks.read_file(candidate) {
            Ok(Some(bytes)) => return Ok((candidate.clone(), bytes)),
            Ok(None) => {}
            Err(err) => {
                return Err(DemoPlayError::Io(std::io::Error::other(err.to_string())));
            }
        }
    }

    Err(DemoPlayError::NotFound(name.to_owned()))
}

fn load_optional_clip_map(map_path: &str, paks: &PakSet) -> Result<Option<ClipMap>, DemoPlayError> {
    let pak_bytes = paks
        .read_file(map_path)
        .map_err(|err| DemoPlayError::BspLoad(format!("failed reading {map_path}: {err}")))?;

    let bsp_bytes = if let Some(bytes) = pak_bytes {
        Some(bytes)
    } else {
        let disk_path = Path::new(map_path);
        if disk_path.is_file() {
            Some(fs::read(disk_path).map_err(|err| {
                DemoPlayError::BspLoad(format!("failed reading {map_path} from disk: {err}"))
            })?)
        } else {
            None
        }
    };

    match bsp_bytes {
        Some(bytes) => {
            let clip = ClipMap::load(&bytes)
                .map_err(|err| DemoPlayError::BspLoad(format!("invalid BSP {map_path}: {err}")))?;
            Ok(Some(clip))
        }
        None => Ok(None),
    }
}

fn resolve_explicit_demo_path(output_path: &Path, protocol: i32) -> Result<PathBuf, DemoPlayError> {
    if output_path.as_os_str().is_empty() {
        return Err(DemoPlayError::Parse("empty output demo path".to_owned()));
    }
    if output_path.extension().is_some() {
        return Ok(output_path.to_path_buf());
    }
    let mut with_ext = output_path.as_os_str().to_os_string();
    with_ext.push(format!(".{DEMO_EXTENSION}{protocol}"));
    Ok(PathBuf::from(with_ext))
}

fn resolve_auto_demo_path(
    dir: &Path,
    prefix: Option<&str>,
    protocol: i32,
) -> Result<PathBuf, DemoPlayError> {
    fs::create_dir_all(dir)?;

    let mut existing_names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str() {
            existing_names.push(name.to_owned());
        }
    }

    let trimmed_prefix = prefix.map(str::trim).filter(|p| !p.is_empty());
    let filename = match trimmed_prefix {
        None | Some("demo") => {
            let refs: Vec<&str> = existing_names.iter().map(String::as_str).collect();
            DemoRecorder::start_auto_name(&refs, protocol)
        }
        Some(custom_prefix) => {
            validate_custom_prefix(custom_prefix)?;
            pick_prefixed_auto_name(&existing_names, custom_prefix, protocol)
        }
    };

    Ok(dir.join(filename))
}

fn validate_custom_prefix(prefix: &str) -> Result<(), DemoPlayError> {
    if prefix.is_empty()
        || prefix.len() > 48
        || prefix.contains("..")
        || prefix.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
    {
        return Err(DemoPlayError::Parse(format!(
            "invalid demo prefix: {prefix:?}"
        )));
    }
    Ok(())
}

fn pick_prefixed_auto_name(existing: &[String], prefix: &str, protocol: i32) -> String {
    let lower_existing: HashSet<String> = existing
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();

    for index in 0..=MAX_AUTO_DEMO_INDEX {
        let default_stem = demo_filename(index);
        let digits = default_stem.strip_prefix("demo").unwrap_or(&default_stem);
        let candidate = format!("{prefix}{digits}.{DEMO_EXTENSION}{protocol}");
        if !lower_existing.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }

    let max_stem = demo_filename(MAX_AUTO_DEMO_INDEX);
    let digits = max_stem.strip_prefix("demo").unwrap_or(&max_stem);
    format!("{prefix}{digits}.{DEMO_EXTENSION}{protocol}")
}

fn strip_demos_prefix(path: &str) -> &str {
    let without_dot = path.strip_prefix("./").unwrap_or(path);
    if without_dot.len() >= 6 && without_dot[..6].eq_ignore_ascii_case("demos/") {
        &without_dot[6..]
    } else {
        without_dot
    }
}

fn has_demo_extension(path: &str) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    ext.len() > DEMO_EXTENSION.len()
        && ext[..DEMO_EXTENSION.len()].eq_ignore_ascii_case(DEMO_EXTENSION)
        && ext[DEMO_EXTENSION.len()..]
            .chars()
            .all(|ch| ch.is_ascii_digit())
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "average FPS is finite and non-negative before narrowing from f64 to f32"
)]
fn f64_to_f32_non_negative(value: f64) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    value.min(f64::from(f32::MAX)) as f32
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ioq3_cgame::cg_runtime::{CgRuntimeConfig, ScoreboardVisibility};
    use ioq3_cgame::cl_demo_rec::{DEFAULT_DEMO_PROTOCOL, DemoRecorder, DemoWriteGate};
    use ioq3_cgame::cl_parse::{SVC_EOF, SVC_SERVERCOMMAND, SVC_SNAPSHOT};
    use ioq3_cgame::demo::{DEMO_EOF_MARKER, DemoReader, MAX_DEMO_MSGLEN};
    use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, GENTITYNUM_BITS};
    use ioq3_qcommon::msg::Msg;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::player_state::PlayerState;
    use ioq3_renderer::Q3Renderer;
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::types::{RefExport, StereoFrame};

    use super::{
        ClientDemoPlayer, ClientDemoRecorder, DemoMode, DemoPlayError, DemoStepOutcome,
        normalize_demo_candidates,
    };

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("ioq3_demo_play_{tag}_{pid}_{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test directory");
        dir
    }

    /// Build a minimal valid ZIP archive containing stored (uncompressed) entries.
    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = Vec::new();
        let mut central_dir = Vec::new();

        for &(name, data) in entries {
            let name_bytes = name.as_bytes();
            let local_offset = u32::try_from(archive.len()).expect("local offset fits u32");
            let size = u32::try_from(data.len()).expect("entry size fits u32");
            let name_len = u16::try_from(name_bytes.len()).expect("entry name fits u16");

            // Local file header (30 bytes + name + data)
            archive.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            archive.extend_from_slice(&20_u16.to_le_bytes()); // version needed
            archive.extend_from_slice(&0_u16.to_le_bytes()); // flags
            archive.extend_from_slice(&0_u16.to_le_bytes()); // method = stored
            archive.extend_from_slice(&0_u16.to_le_bytes()); // mod time
            archive.extend_from_slice(&0_u16.to_le_bytes()); // mod date
            archive.extend_from_slice(&0_u32.to_le_bytes()); // crc32 (unchecked by PakSet)
            archive.extend_from_slice(&size.to_le_bytes()); // compressed size
            archive.extend_from_slice(&size.to_le_bytes()); // uncompressed size
            archive.extend_from_slice(&name_len.to_le_bytes());
            archive.extend_from_slice(&0_u16.to_le_bytes()); // extra len
            archive.extend_from_slice(name_bytes);
            archive.extend_from_slice(data);

            // Central directory header (46 bytes + name)
            central_dir.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central_dir.extend_from_slice(&20_u16.to_le_bytes()); // version made by
            central_dir.extend_from_slice(&20_u16.to_le_bytes()); // version needed
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // flags
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // method = stored
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // mod time
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // mod date
            central_dir.extend_from_slice(&0_u32.to_le_bytes()); // crc32
            central_dir.extend_from_slice(&size.to_le_bytes());
            central_dir.extend_from_slice(&size.to_le_bytes());
            central_dir.extend_from_slice(&name_len.to_le_bytes());
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // extra len
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // comment len
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // disk start
            central_dir.extend_from_slice(&0_u16.to_le_bytes()); // internal attrs
            central_dir.extend_from_slice(&0_u32.to_le_bytes()); // external attrs
            central_dir.extend_from_slice(&local_offset.to_le_bytes());
            central_dir.extend_from_slice(name_bytes);
        }

        let cd_offset = u32::try_from(archive.len()).expect("cd offset fits u32");
        let cd_size = u32::try_from(central_dir.len()).expect("cd size fits u32");
        let entry_count = u16::try_from(entries.len()).expect("entry count fits u16");

        archive.extend_from_slice(&central_dir);

        // End of central directory record (22 bytes)
        archive.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes()); // disk number
        archive.extend_from_slice(&0_u16.to_le_bytes()); // cd start disk
        archive.extend_from_slice(&entry_count.to_le_bytes());
        archive.extend_from_slice(&entry_count.to_le_bytes());
        archive.extend_from_slice(&cd_size.to_le_bytes());
        archive.extend_from_slice(&cd_offset.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes()); // comment len
        archive
    }

    fn open_synthetic_pak_set(dir: &Path, entries: &[(&str, &[u8])]) -> PakSet {
        let pk3_path = dir.join("pak0.pk3");
        fs::write(&pk3_path, build_stored_zip(entries)).expect("write synthetic pak0.pk3");
        PakSet::open(dir).expect("open synthetic PakSet")
    }

    fn encode_synthetic_gamestate_payload(map_name: &str) -> Vec<u8> {
        let mut rec = DemoRecorder::start("synth.dm_68").expect("start helper DemoRecorder");
        let serverinfo = format!(
            "\\mapname\\{map_name}\\g_gametype\\0\\sv_maxclients\\8\\fraglimit\\20\\timelimit\\10"
        );
        let configstrings: &[(usize, &str)] = &[
            (0, serverinfo.as_str()),
            (21, "1000"),
            (544, "\\n\\Ranger\\t\\0"),
        ];
        rec.write_gamestate(10, 1, configstrings, &[], 0, 0x1234_5678)
            .expect("encode gamestate");
        let raw = rec.finish();
        let mut reader = DemoReader::new(&raw);
        let packet = reader
            .next_packet()
            .expect("read gamestate frame")
            .expect("gamestate packet present");
        packet.data
    }

    fn encode_synthetic_snapshot_payload(
        server_time: i32,
        delta_offset: i32,
        old_ps: Option<&PlayerState>,
        new_ps: &PlayerState,
        server_cmd: Option<(i32, &str)>,
    ) -> Vec<u8> {
        let mut msg = Msg::new(MAX_DEMO_MSGLEN);
        msg.bitstream();
        msg.write_long(1); // reliable_ack
        if let Some((cmd_seq, text)) = server_cmd {
            msg.write_byte(SVC_SERVERCOMMAND);
            msg.write_long(cmd_seq);
            msg.write_string(text);
        }
        msg.write_byte(SVC_SNAPSHOT);
        msg.write_long(server_time);
        msg.write_byte(delta_offset);
        msg.write_byte(0); // snap_flags (active)
        msg.write_byte(1); // areamask length
        msg.write_data(&[0xff]); // areamask
        msg.write_delta_playerstate(old_ps, new_ps);
        let _ = msg.write_bits(ENTITYNUM_NONE, GENTITYNUM_BITS);
        msg.write_byte(SVC_EOF);
        let cursize = usize::try_from(msg.cursize()).expect("valid msg cursize");
        msg.data()[..cursize].to_vec()
    }

    fn sample_player_state(command_time: i32, x: f32) -> PlayerState {
        let mut ps = PlayerState {
            command_time,
            origin: [x, 16.0, 24.0],
            viewangles: [0.0, 90.0, 0.0],
            viewheight: 26,
            client_num: 0,
            weapon: 2,
            ..PlayerState::default()
        };
        ps.stats[0] = 100; // STAT_HEALTH
        ps.stats[2] = 1 << 2; // STAT_WEAPONS (machinegun)
        ps.stats[3] = 50; // STAT_ARMOR
        ps.ammo[2] = 75;
        ps
    }

    fn record_four_snapshot_demo(demo_path: &Path, map_name: &str) -> (PathBuf, usize) {
        let mut recorder =
            ClientDemoRecorder::start(demo_path, None, None).expect("start ClientDemoRecorder");
        let gs_payload = encode_synthetic_gamestate_payload(map_name);
        recorder
            .record_gamestate(10, &gs_payload)
            .expect("record gamestate");

        let ps0 = sample_player_state(1000, 0.0);
        let ps1 = sample_player_state(1050, 16.0);
        let ps2 = sample_player_state(1100, 32.0);
        let ps3 = sample_player_state(1150, 48.0);

        let snap0 = encode_synthetic_snapshot_payload(1000, 0, None, &ps0, Some((1, "cp \"GO!\"")));
        let snap1 = encode_synthetic_snapshot_payload(1050, 1, Some(&ps0), &ps1, None);
        let snap2 = encode_synthetic_snapshot_payload(1100, 1, Some(&ps1), &ps2, None);
        let snap3 = encode_synthetic_snapshot_payload(1150, 1, Some(&ps2), &ps3, None);

        recorder.record_snapshot(11, &snap0).expect("record snap 0");
        recorder.record_snapshot(12, &snap1).expect("record snap 1");
        recorder.record_snapshot(13, &snap2).expect("record snap 2");
        recorder.record_snapshot(14, &snap3).expect("record snap 3");

        recorder.stop().expect("stop recorder and flush EOF")
    }

    #[test]
    fn demo_path_normalization_handles_bare_prefixed_and_explicit_names() {
        let bare = normalize_demo_candidates("four");
        assert!(
            bare.contains(&"four".to_owned()),
            "bare candidates must include exact <name>: {bare:?}"
        );
        assert!(
            bare.contains(&"demos/four".to_owned()),
            "bare candidates must include demos/<name>: {bare:?}"
        );
        assert!(
            bare.contains(&"demos/four.dm_68".to_owned()),
            "bare candidates must include demos/<name>.dm_68: {bare:?}"
        );
        assert!(
            bare.contains(&"demos/four.dm_71".to_owned()),
            "bare candidates must include demos/<name>.dm_71: {bare:?}"
        );

        let prefixed = normalize_demo_candidates("demos\\four");
        assert!(
            prefixed.contains(&"demos/four.dm_68".to_owned())
                && !prefixed.iter().any(|c| c.contains("demos/demos/")),
            "demos/ prefix must normalize slashes without duplicating demos/: {prefixed:?}"
        );

        let explicit = normalize_demo_candidates("demos/four.dm_68");
        assert_eq!(
            explicit,
            vec!["demos/four.dm_68".to_owned()],
            "explicit demos/<name>.dm_68 should normalize to a single canonical candidate"
        );

        let absolute = normalize_demo_candidates("/tmp/custom_match.dm_71");
        assert_eq!(
            absolute,
            vec!["/tmp/custom_match.dm_71".to_owned()],
            "absolute path with explicit .dm_71 extension must not gain a demos/ prefix"
        );

        assert!(
            normalize_demo_candidates("   ").is_empty(),
            "whitespace-only demo name must yield zero candidates"
        );
    }

    #[test]
    fn open_missing_demo_returns_not_found_error() {
        let dir = unique_temp_dir("missing");
        let paks = open_synthetic_pak_set(&dir, &[]);
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        let err = ClientDemoPlayer::open_from_paks_or_disk(
            "nonexistent_demo_xyz",
            DemoMode::RealTime,
            &paks,
            CgRuntimeConfig::default(),
            &mut renderer,
        )
        .expect_err("missing demo must fail with NotFound");

        assert!(
            matches!(&err, DemoPlayError::NotFound(name) if name == "nonexistent_demo_xyz"),
            "expected DemoPlayError::NotFound, got {err:?}"
        );
        assert!(
            err.to_string().contains("nonexistent_demo_xyz"),
            "Display output must mention the missing demo name: {err}"
        );
        assert!(
            err.source().is_none(),
            "NotFound error should not report a lower-level source"
        );

        let empty_err = ClientDemoPlayer::open_from_paks_or_disk(
            "  ",
            DemoMode::TimeDemo,
            &paks,
            CgRuntimeConfig::default(),
            &mut renderer,
        )
        .expect_err("empty demo name must fail with NotFound");
        assert!(
            matches!(empty_err, DemoPlayError::NotFound(_)),
            "expected NotFound for blank demo name, got {empty_err:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_corrupt_bsp_in_pak_returns_bsp_load_error() {
        let dir = unique_temp_dir("corrupt_bsp");
        let mut rec = DemoRecorder::start("corrupt.dm_68").expect("start recorder");
        let serverinfo = "\\mapname\\brokenmap\\g_gametype\\0";
        rec.write_gamestate(1, 1, &[(0, serverinfo)], &[], 0, 0)
            .expect("write gamestate");
        let demo_bytes = rec.finish();

        let paks = open_synthetic_pak_set(
            &dir,
            &[
                ("demos/broken.dm_68", &demo_bytes),
                ("maps/brokenmap.bsp", b"NOT_A_VALID_IBSP_FILE"),
            ],
        );
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        let err = ClientDemoPlayer::open_from_paks_or_disk(
            "broken",
            DemoMode::TimeDemo,
            &paks,
            CgRuntimeConfig::default(),
            &mut renderer,
        )
        .expect_err("corrupt BSP must fail with BspLoad");

        assert!(
            matches!(&err, DemoPlayError::BspLoad(msg) if msg.contains("maps/brokenmap.bsp")),
            "expected BspLoad mentioning maps/brokenmap.bsp, got {err:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorder_auto_naming_skips_existing_indices_and_writes_eof_trailer() {
        let dir = unique_temp_dir("autoname");
        let demos_dir = dir.join("demos");

        // First auto-named recording -> demo0000.dm_68
        let rec0 =
            ClientDemoRecorder::start(Path::new("ignored"), Some(&demos_dir), None).expect("rec0");
        let (path0, count0) = rec0.stop().expect("stop rec0");
        assert_eq!(
            path0,
            demos_dir.join(format!("demo0000.dm_{DEFAULT_DEMO_PROTOCOL}")),
            "first auto-named demo must be demo0000.dm_68"
        );
        assert_eq!(count0, 0, "empty recording should report 0 packets");

        // Verify exact (-1, -1) EOF trailer bytes on disk.
        let raw0 = fs::read(&path0).expect("read demo0000.dm_68");
        let mut expected_eof = Vec::with_capacity(8);
        expected_eof.extend_from_slice(&DEMO_EOF_MARKER.to_le_bytes());
        expected_eof.extend_from_slice(&DEMO_EOF_MARKER.to_le_bytes());
        assert_eq!(
            raw0, expected_eof,
            "stopped empty demo must contain exact (-1, -1) little-endian EOF trailer"
        );

        // Second auto-named recording skips demo0000 -> demo0001.dm_68
        let rec1 =
            ClientDemoRecorder::start(Path::new("ignored"), Some(&demos_dir), None).expect("rec1");
        let (path1, _) = rec1.stop().expect("stop rec1");
        assert_eq!(
            path1,
            demos_dir.join(format!("demo0001.dm_{DEFAULT_DEMO_PROTOCOL}")),
            "second auto-named demo must advance to demo0001.dm_68"
        );

        // Custom prefix auto-naming -> tourney0000.dm_68, then tourney0001.dm_68
        let rec_p0 =
            ClientDemoRecorder::start(Path::new("ignored"), Some(&demos_dir), Some("tourney"))
                .expect("rec_p0");
        let (path_p0, _) = rec_p0.stop().expect("stop rec_p0");
        assert_eq!(
            path_p0,
            demos_dir.join("tourney0000.dm_68"),
            "custom prefix must start at tourney0000.dm_68"
        );

        let rec_p1 =
            ClientDemoRecorder::start(Path::new("ignored"), Some(&demos_dir), Some("tourney"))
                .expect("rec_p1");
        let (path_p1, _) = rec_p1.stop().expect("stop rec_p1");
        assert_eq!(
            path_p1,
            demos_dir.join("tourney0001.dm_68"),
            "custom prefix must advance to tourney0001.dm_68"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recorder_gates_leading_delta_snapshots_until_non_delta() {
        let dir = unique_temp_dir("gate");
        let out_path = dir.join("gated.dm_68");
        let mut recorder =
            ClientDemoRecorder::start(&out_path, None, None).expect("start gated recorder");
        assert_eq!(
            recorder.output_path(),
            out_path.as_path(),
            "output_path must reflect the active recording target"
        );

        let gs = encode_synthetic_gamestate_payload("q3dm1");
        recorder
            .record_gamestate(20, &gs)
            .expect("record gamestate");
        assert_eq!(
            recorder.write_gate(),
            Some(DemoWriteGate::WaitingForNonDelta),
            "gamestate must arm WaitingForNonDelta gate"
        );
        assert_eq!(
            recorder.packets_written(),
            1,
            "gamestate counts as packet 1"
        );

        let ps0 = sample_player_state(1000, 0.0);
        let ps1 = sample_player_state(1050, 10.0);
        // Delta snapshot (delta_offset = 1, seq = 21 -> delta_num = 20 > 0) must be gated.
        let leading_delta = encode_synthetic_snapshot_payload(1000, 1, Some(&ps0), &ps1, None);
        recorder
            .record_snapshot(21, &leading_delta)
            .expect("gated delta snapshot succeeds without writing");
        assert_eq!(
            recorder.packets_written(),
            1,
            "delta snapshot before first non-delta must be dropped by demowaiting gate"
        );
        assert_eq!(
            recorder.write_gate(),
            Some(DemoWriteGate::WaitingForNonDelta),
            "gate must stay WaitingForNonDelta after dropped delta"
        );

        // Non-delta snapshot unlocks gate and writes packet 2.
        let non_delta = encode_synthetic_snapshot_payload(1050, 0, None, &ps0, None);
        recorder
            .record_snapshot(22, &non_delta)
            .expect("record non-delta snapshot");
        assert_eq!(
            recorder.write_gate(),
            Some(DemoWriteGate::Active),
            "non-delta snapshot must unlock DemoWriteGate::Active"
        );
        assert_eq!(
            recorder.packets_written(),
            2,
            "non-delta snapshot must be written"
        );

        // Subsequent delta snapshot is now written as packet 3.
        let follow_delta = encode_synthetic_snapshot_payload(1100, 1, Some(&ps0), &ps1, None);
        recorder
            .record_snapshot(23, &follow_delta)
            .expect("record subsequent delta snapshot");
        assert_eq!(
            recorder.packets_written(),
            3,
            "delta snapshot after unlock must be written"
        );

        let (final_path, count) = recorder.stop().expect("stop gated recorder");
        assert_eq!(final_path, out_path, "stop returns exact output path");
        assert_eq!(count, 3, "final packet count must equal 3");

        let _ = fs::remove_dir_all(&dir);
    }

    fn drive_to_eof(
        player: &mut ClientDemoPlayer,
        renderer: &mut Q3Renderer<MockGl>,
        dt_ms: i32,
        max_steps: usize,
    ) -> (u32, u32, String, u32, f32) {
        let mut played_frames = 0_u32;
        let mut zero_packet_frames = 0_u32;
        for _ in 0..max_steps {
            renderer.begin_frame(StereoFrame::Center);
            let outcome = player.step_and_render(dt_ms, renderer);
            let _ = renderer.end_frame();
            match outcome {
                DemoStepOutcome::Playing {
                    packets_consumed, ..
                } => {
                    played_frames += 1;
                    if packets_consumed == 0 {
                        zero_packet_frames += 1;
                    }
                }
                DemoStepOutcome::Finished {
                    summary,
                    total_frames,
                    avg_fps,
                } => {
                    return (
                        played_frames,
                        zero_packet_frames,
                        summary,
                        total_frames,
                        avg_fps,
                    );
                }
            }
        }
        panic!("demo playback did not reach Finished within {max_steps} steps");
    }

    #[test]
    fn synthetic_record_stop_reload_playback_roundtrip() {
        let dir = unique_temp_dir("roundtrip");
        let paks = open_synthetic_pak_set(&dir, &[]);
        let demo_path = dir.join("roundtrip_arena.dm_68");

        let (written_path, recorded_packets) = record_four_snapshot_demo(&demo_path, "q3dm17");
        assert_eq!(written_path, demo_path, "recorder writes to requested path");
        assert_eq!(recorded_packets, 5, "1 gamestate + 4 snapshots recorded");

        let raw_bytes = fs::read(&written_path).expect("read recorded demo");
        assert!(raw_bytes.len() >= 8, "recorded demo must be >= 8 bytes");
        assert_eq!(
            &raw_bytes[raw_bytes.len() - 8..],
            &[0xff_u8; 8],
            "recorded demo must end with (-1, -1) EOF trailer"
        );

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut player = ClientDemoPlayer::open_from_paks_or_disk(
            written_path.to_str().expect("utf8 path"),
            DemoMode::TimeDemo,
            &paks,
            CgRuntimeConfig::default(),
            &mut renderer,
        )
        .expect("reload recorded demo from disk");

        assert_eq!(player.map_name(), "q3dm17", "map_name from gamestate");
        assert_eq!(player.packets_read(), 1, "open consumes gamestate packet");
        assert_eq!(player.mode(), DemoMode::TimeDemo, "configured TimeDemo");

        for frame_idx in 1..=4_u32 {
            renderer.begin_frame(StereoFrame::Center);
            let outcome = player.step_and_render(20, &mut renderer);
            let _ = renderer.end_frame();
            let DemoStepOutcome::Playing {
                frame_report,
                packets_consumed,
                map_name,
            } = outcome
            else {
                panic!("unexpected early Finished on frame {frame_idx}");
            };
            assert_eq!(packets_consumed, 1, "frame {frame_idx} consumes 1 packet");
            assert_eq!(map_name, "q3dm17", "Playing carries active map name");
            assert!(
                frame_report.hud_stats.total() > 0,
                "frame {frame_idx} must render 2D HUD items"
            );
        }

        assert_eq!(player.packets_read(), recorded_packets, "all packets read");
        assert_eq!(player.frames_rendered(), 4, "4 snapshot frames rendered");

        let DemoStepOutcome::Finished {
            summary,
            total_frames,
            avg_fps,
        } = player.step_and_render(20, &mut renderer)
        else {
            panic!("expected DemoStepOutcome::Finished at EOF");
        };
        assert_eq!(total_frames, 4, "Finished total_frames must equal 4");
        assert!(
            (avg_fps - 50.0).abs() < 0.01,
            "4 frames at 20ms each must average 50.0 fps, got {avg_fps}"
        );
        assert_eq!(
            summary, "4 frames, 0.1 seconds: 50.0 fps",
            "EOF summary must match classic Q3A timedemo format"
        );
        assert!(player.is_finished(), "player remains finished after EOF");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn realtime_vs_timedemo_advancement_and_fps_summary() {
        let dir = unique_temp_dir("modes");
        let paks = open_synthetic_pak_set(&dir, &[]);
        let demo_path = dir.join("pacing.dm_68");
        let (written_path, _) = record_four_snapshot_demo(&demo_path, "q3tourney2");
        let path_str = written_path.to_str().expect("utf8 path");

        // 1. TimeDemo: consumes 1 packet per step (4 playing frames, 0 zero-packet frames).
        let mut td_renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut td_player = ClientDemoPlayer::open_from_paks_or_disk(
            path_str,
            DemoMode::TimeDemo,
            &paks,
            CgRuntimeConfig::default(),
            &mut td_renderer,
        )
        .expect("open in TimeDemo mode");
        let (td_frames, td_zero, td_summary, td_total, td_fps) =
            drive_to_eof(&mut td_player, &mut td_renderer, 16, 10);

        assert_eq!(td_frames, 4, "TimeDemo must render exactly 4 frames");
        assert_eq!(td_total, td_frames, "total_frames matches played count");
        assert_eq!(td_zero, 0, "TimeDemo consumes 1 packet on every frame");
        assert!(
            (td_fps - 62.5).abs() < 0.05,
            "16ms frames must yield 62.5 fps, got {td_fps}"
        );
        assert!(
            td_summary.contains("4 frames") && td_summary.contains("62.5 fps"),
            "TimeDemo summary must include frame count and FPS: {td_summary}"
        );

        // 2. RealTime: snapshots are 50ms apart, so 16ms ticks interpolate with 0-packet frames.
        let mut rt_renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut rt_player = ClientDemoPlayer::open_from_paks_or_disk(
            path_str,
            DemoMode::RealTime,
            &paks,
            CgRuntimeConfig::default(),
            &mut rt_renderer,
        )
        .expect("open in RealTime mode");
        assert_eq!(rt_player.mode(), DemoMode::RealTime, "mode is RealTime");

        let (rt_frames, rt_zero, rt_summary, rt_total, rt_fps) =
            drive_to_eof(&mut rt_player, &mut rt_renderer, 16, 32);
        assert_eq!(rt_total, rt_frames, "RealTime total_frames matches played");
        assert!(
            rt_frames > td_frames && rt_zero > 0,
            "RealTime must pace snapshots with interpolation (rt={rt_frames}, td={td_frames}, zero={rt_zero})"
        );
        assert!(
            (rt_fps - 62.5).abs() < 0.05 && rt_summary.contains("fps"),
            "RealTime summary must compute valid FPS: {rt_summary} ({rt_fps})"
        );

        rt_player.set_mode(DemoMode::TimeDemo);
        assert_eq!(rt_player.mode(), DemoMode::TimeDemo, "set_mode updates");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn baseq3_four_dm68_renders_20_frames_with_triangles_and_2d_hud_if_present() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        let pak0_path = basedir.join("pak0.pk3");
        if !pak0_path.is_file() {
            eprintln!(
                "skipping real demos/four.dm_68 test: {} not present",
                pak0_path.display()
            );
            return;
        }

        let Ok(opened_paks) = PakSet::open(basedir) else {
            eprintln!(
                "skipping real demos/four.dm_68 test: failed to open {}",
                basedir.display()
            );
            return;
        };
        if !opened_paks.contains_file("demos/four.dm_68") {
            eprintln!("skipping real demos/four.dm_68 test: demos/four.dm_68 not in pak");
            return;
        }

        let paks = Arc::new(opened_paks);
        let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("construct Q3Renderer<MockGl> from baseq3 PakSet");

        let mut player = ClientDemoPlayer::open_from_paks_or_disk(
            "demos/four.dm_68",
            DemoMode::TimeDemo,
            &paks,
            CgRuntimeConfig::default(),
            &mut renderer,
        )
        .expect("open real demos/four.dm_68 from baseq3 PakSet");

        assert!(
            !player.map_name().is_empty(),
            "demos/four.dm_68 must populate a non-empty map name"
        );
        assert!(
            player.clip_map().is_some(),
            "demos/four.dm_68 must load a real ClipMap for {}",
            player.map_name()
        );
        assert!(
            renderer.world().is_some(),
            "demos/four.dm_68 must load the real BSP world into Q3Renderer"
        );

        let mut total_triangles = 0_usize;
        let mut total_hud_draws = 0_usize;
        let mut total_2d_cmds = 0_usize;
        let mut total_entities = 0_usize;

        for frame_idx in 1..=20_u32 {
            renderer.begin_frame(StereoFrame::Center);
            let outcome = player.step_and_render(16, &mut renderer);
            let _ = renderer.end_frame();
            let stats = renderer.last_frame_stats();

            match outcome {
                DemoStepOutcome::Playing {
                    frame_report,
                    packets_consumed,
                    map_name,
                } => {
                    assert_eq!(
                        packets_consumed, 1,
                        "frame {frame_idx} must consume 1 packet from demos/four.dm_68"
                    );
                    assert_eq!(
                        map_name,
                        player.map_name(),
                        "frame {frame_idx} map_name must match active map"
                    );
                    total_triangles += stats.triangles_drawn;
                    total_hud_draws += frame_report.hud_stats.total();
                    total_2d_cmds += stats.cmds_2d_drawn;
                    total_entities += frame_report.entities_submitted;
                }
                DemoStepOutcome::Finished { .. } => {
                    panic!("demos/four.dm_68 ended unexpectedly before frame {frame_idx}");
                }
            }
        }

        assert_eq!(
            player.frames_rendered(),
            20,
            "must render exactly 20 frames of demos/four.dm_68"
        );
        assert!(
            total_triangles > 0,
            "20 frames of demos/four.dm_68 must draw non-zero 3D triangles (got {total_triangles})"
        );
        assert!(
            total_hud_draws > 0 && total_2d_cmds > 0,
            "20 frames of demos/four.dm_68 must draw 2D HUD (hud_draws={total_hud_draws}, cmds_2d={total_2d_cmds})"
        );
        assert!(
            total_entities > 0,
            "20 frames of demos/four.dm_68 must submit 3D entities (got {total_entities})"
        );
    }

    #[test]
    fn open_from_pak_resolves_bare_demo_name_without_extension() {
        let dir = unique_temp_dir("pak_lookup");
        let mut rec = DemoRecorder::start("arena.dm_68").expect("start recorder");
        rec.write_gamestate(1, 1, &[(0, "\\mapname\\q3dm6\\g_gametype\\0")], &[], 0, 0)
            .expect("write gamestate");
        let demo_bytes = rec.finish();

        let paks = open_synthetic_pak_set(&dir, &[("demos/arena.dm_68", &demo_bytes)]);
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);

        let mut player = ClientDemoPlayer::open_from_paks_or_disk(
            "arena",
            DemoMode::RealTime,
            &paks,
            CgRuntimeConfig::default(),
            &mut renderer,
        )
        .expect("bare name 'arena' must resolve demos/arena.dm_68 inside PakSet");

        player
            .runtime_mut()
            .set_scoreboard_visibility(ScoreboardVisibility::Visible);
        assert_eq!(
            player.runtime().score_visible,
            ScoreboardVisibility::Visible,
            "runtime_mut must allow configuring CgRuntime overlays"
        );

        assert_eq!(
            player.resolved_path(),
            "demos/arena.dm_68",
            "resolved_path must record the matched pak entry"
        );
        assert_eq!(
            player.map_name(),
            "q3dm6",
            "gamestate mapname must be decoded from pak demo"
        );
        assert!(
            player.runtime().is_initialized(),
            "CgRuntime must be initialized after open"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
