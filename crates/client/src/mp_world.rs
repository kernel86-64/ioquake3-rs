//! Live multiplayer snapshot-to-3D rendering bridge.
//!
//! Connects [`UdpClientSession`] (non-blocking Quake III Arena protocol 68/71
//! UDP transport) through [`ClientMessageParser`] (`cl_parse`) into
//! [`CgRuntime`] (`cg_runtime`) so authoritative remote players, missiles,
//! items, transient effects, map changes, chat, and 2D HUD render directly
//! through [`RefExport`] (`Q3Renderer<G>`).
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired into platform.rs after parallel client modules complete"
    )
)]

use std::collections::VecDeque;
use std::net::SocketAddr;

use ioq3_cgame::cg_draw::HudToggle;
use ioq3_cgame::cg_runtime::{CgFrameReport, CgRuntime, CgRuntimeConfig};
use ioq3_cgame::cg_snapshot::{
    CS_MUSIC, CS_SERVERINFO, CS_SYSTEMINFO, ServerCmdEvent, parse_server_command,
};
use ioq3_cgame::cg_view::{CameraMode, DEFAULT_FOV, PmovePredictor};
use ioq3_cgame::cl_parse::{ClientMessageParser, MAX_RELIABLE_COMMANDS};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, UserCmd};
use ioq3_qcommon::paks_download::DownloadBlock;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_renderer::RefExport;

use crate::net_client::{MoveDeltaMode, NetServerEvent, NetSessionState, UdpClientSession};

/// `STAT_HEALTH` index inside `PlayerState::stats`.
const STAT_HEALTH: usize = 0;

/// `STAT_ARMOR` index inside `PlayerState::stats`.
const STAT_ARMOR: usize = 3;

/// `PERS_SCORE` index inside `PlayerState::persistant`.
const PERS_SCORE: usize = 0;

/// `PERS_TEAM` index inside `PlayerState::persistant`.
const PERS_TEAM: usize = 3;

/// `TEAM_SPECTATOR` value in `PlayerState::persistant[PERS_TEAM]`.
const TEAM_SPECTATOR: i32 = 3;

/// Interval between empty `NetChan` keepalive/gamestate-request packets while
/// `NetSessionState::Connected` (`CL_ReadyToSendPacket` sends 1 packet/sec before gamestate).
const CONNECTED_GAMESTATE_PROBE_MS: i32 = 1000;

/// Maximum millisecond drift allowed between local client clock + offset and
/// incoming snapshot `server_time` before re-anchoring (`CL_SetCGameTime`).
const MAX_SERVER_TIME_DRIFT_MS: i32 = 500;

/// Configuration for initializing an [`MpWorldClient`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MpWorldConfig {
    /// Physical framebuffer width in pixels.
    pub(crate) screen_width: i32,
    /// Physical framebuffer height in pixels.
    pub(crate) screen_height: i32,
    /// Base horizontal field of view in degrees (`cg_fov`).
    pub(crate) fov: f32,
    /// Master toggle controlling 2D HUD and scoreboard rendering (`cg_draw2D`).
    pub(crate) draw_2d: HudToggle,
    /// Camera perspective mode (`cg_thirdPerson`).
    pub(crate) camera_mode: CameraMode,
}

impl Default for MpWorldConfig {
    fn default() -> Self {
        Self {
            screen_width: 640,
            screen_height: 480,
            fov: DEFAULT_FOV,
            draw_2d: HudToggle::Enabled,
            camera_mode: CameraMode::FirstPerson,
        }
    }
}

impl MpWorldConfig {
    /// Convert this multiplayer world configuration into a [`CgRuntimeConfig`].
    #[must_use]
    pub(crate) fn to_cgame_config(self) -> CgRuntimeConfig {
        CgRuntimeConfig {
            screen_width: self.screen_width.max(1),
            screen_height: self.screen_height.max(1),
            fov: self.fov,
            draw_2d: self.draw_2d,
            camera_mode: self.camera_mode,
            ..CgRuntimeConfig::default()
        }
    }
}

/// High-level multiplayer events surfaced by [`MpWorldClient::poll_and_render`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum MpFrameEvent {
    /// Connection handshake progress line (e.g., `Awaiting challenge... 1`, `Awaiting gamestate...`).
    HandshakeStatus(String),
    /// Server advertised a new active map name in `CS_SERVERINFO` (`mapname`).
    MapChanged(String),
    /// Server updated `CS_MUSIC` (either via `SVC_GAMESTATE` or `cs 2` server command).
    MusicChanged(String),
    /// Server console or notification print message (`print` reliable command or OOB `print`).
    ServerPrint(String),
    /// Center-screen announcement banner (`cp` reliable command).
    CenterPrint(String),
    /// Global or team chat line (`chat` or `tchat` reliable command).
    Chat(String),
    /// Server terminated the connection or the session timed out.
    Disconnected(String),
}

/// Interval between reliable-command retransmissions when no `UserCmd`s are being sent
/// (e.g., while waiting for server download blocks or `donedl` gamestate).
const RELIABLE_RETRANSMIT_MS: i32 = 150;

/// Download metadata parsed from `CS_SERVERINFO` and `CS_SYSTEMINFO` on `SVC_GAMESTATE`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ServerDownloadMeta {
    /// Active mod/game directory (`fs_game` from `CS_SYSTEMINFO`, empty for `baseq3`).
    pub(crate) fs_game: String,
    /// Space-separated checksums of all server-loaded paks (`sv_paks`).
    pub(crate) sv_paks: String,
    /// Space-separated `<gamedir>/<pakstem>` names of all server-loaded paks (`sv_pakNames`).
    pub(crate) sv_pak_names: String,
    /// Space-separated checksums of server-referenced paks (`sv_referencedPaks`).
    pub(crate) sv_referenced_paks: String,
    /// Space-separated `<gamedir>/<pakstem>` names of server-referenced paks (`sv_referencedPakNames`).
    pub(crate) sv_referenced_pak_names: String,
    /// Server `sv_allowDownload` bitmask (`DLF_*`).
    pub(crate) sv_allow_download: i32,
    /// Server `sv_dlURL` HTTP/HTTPS redirect base URL (ioquake3 standard).
    pub(crate) sv_dl_url: String,
    /// Server `sv_wwwDownload` flag (`!= 0` enables HTTP/HTTPS redirect).
    pub(crate) sv_www_download: i32,
    /// Server `sv_wwwBaseURL` HTTP/HTTPS redirect base URL.
    pub(crate) sv_www_base_url: String,
    /// Server `sv_wwwDlDisconnected` flag (`!= 0` disconnects during HTTP download).
    pub(crate) sv_www_dl_disconnected: i32,
}

/// Metadata captured when `SVC_GAMESTATE` arrives so the host can check missing paks,
/// send pure checksums (`cp <serverId> <pakChecksums>`), and load the server's BSP map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MpGamestateReady {
    /// Remote server socket address.
    pub(crate) remote_addr: SocketAddr,
    /// Negotiated Q3 network protocol (`68` or `71`).
    pub(crate) protocol: i32,
    /// Server map name from `CS_SERVERINFO` (`mapname`).
    pub(crate) map_name: String,
    /// Initial `CS_MUSIC` configstring from `SVC_GAMESTATE` (empty if unset by server).
    pub(crate) music: String,
    /// Server instance ID from `CS_SYSTEMINFO` (`sv_serverid`).
    pub(crate) server_id: i32,
    /// Pure checksum feed from `SVC_GAMESTATE`.
    pub(crate) checksum_feed: i32,
    /// Whether `sv_pure` is enabled on the server.
    pub(crate) sv_pure: bool,
    /// Space-separated server pak checksums from `CS_SYSTEMINFO` (`sv_paks`).
    pub(crate) sv_paks: String,
    /// Full download/redirect and referenced-pak metadata from `CS_SERVERINFO` + `CS_SYSTEMINFO`.
    pub(crate) download_meta: ServerDownloadMeta,
}

/// Result of polling UDP multiplayer packets and advancing handshake/snapshot state
/// without rendering the 3D scene yet.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct MpPollOutcome {
    /// Number of valid server snapshots decoded during this poll.
    pub(crate) snapshots_received: usize,
    /// Ordered multiplayer events observed during this poll.
    pub(crate) events: Vec<MpFrameEvent>,
    /// Populated on the frame a new `SVC_GAMESTATE` is ingested.
    pub(crate) gamestate_ready: Option<MpGamestateReady>,
    /// `SVC_DOWNLOAD` blocks decoded during this poll while a UDP download is active.
    pub(crate) download_blocks: Vec<DownloadBlock>,
    /// True if the session ended (rejection, server disconnect, or timeout).
    pub(crate) disconnected: bool,
}

/// Per-frame telemetry, HUD snapshot, and event summary returned by
/// [`MpWorldClient::poll_and_render`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct MpFrameSummary {
    /// Effective render timestamp in milliseconds passed to `CgRuntime`.
    pub(crate) render_time_ms: i32,
    /// Number of valid server snapshots decoded during this frame.
    pub(crate) snapshots_received: usize,
    /// Total 3D entities submitted to [`RefExport::add_ref_entity_to_scene`] this frame.
    pub(crate) entities_submitted: usize,
    /// Local player health (`STAT_HEALTH`) from the active/predicted `PlayerState`.
    pub(crate) hud_health: i32,
    /// Local player armor (`STAT_ARMOR`) from the active/predicted `PlayerState`.
    pub(crate) hud_armor: i32,
    /// Current weapon ammo count from the active/predicted `PlayerState`.
    pub(crate) hud_ammo: i32,
    /// Local player score (`PERS_SCORE`, or leading score when spectating).
    pub(crate) hud_score: i32,
    /// Local player powerup timers (`ps.powerups`, indexed by `PW_*`) from the active/predicted `PlayerState`.
    pub(crate) hud_powerups: [i32; 16],
    /// Currently connected server map name (`mapname`), if known.
    pub(crate) connected_map: Option<String>,
    /// Ordered list of multiplayer events observed during this frame.
    pub(crate) events: Vec<MpFrameEvent>,
}

/// Tracks whether the client needs to request an uncompressed snapshot (`CLC_MOVENODELTA`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum SnapshotSyncMode {
    /// Delta-compressed snapshots are healthy (`CLC_MOVE`).
    #[default]
    Normal,
    /// A delta snapshot was dropped due to a missing base; request a full snapshot.
    NeedsFullSnapshot,
}

/// Origin of a `CS_MUSIC` configstring observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MusicChangeOrigin {
    /// Initial `CS_MUSIC` observed in `SVC_GAMESTATE`.
    Gamestate,
    /// Explicit `cs 2` server command received after gamestate.
    ServerCommand,
}

/// Tracks whether the client has transmitted at least one packet after entering `Active`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ActivePacketState {
    /// Gamestate received, awaiting the first outgoing acknowledgement packet.
    #[default]
    AwaitingInitialAck,
    /// At least one active client packet has been transmitted.
    Transmitted,
}

/// Live multiplayer client bridging UDP network packets, message parsing, and 3D/2D cgame
/// rendering over [`RefExport`].
#[derive(Debug)]
pub(crate) struct MpWorldClient {
    session: UdpClientSession,
    parser: ClientMessageParser,
    cgame: CgRuntime,
    config: MpWorldConfig,
    current_map: Option<String>,
    current_music: Option<String>,
    server_id: i32,
    server_time_delta: Option<i32>,
    latest_server_time: Option<i32>,
    reliable_sequence: i32,
    pending_reliable_commands: VecDeque<(i32, String)>,
    last_acked_sequence: i32,
    active_packet_state: ActivePacketState,
    snapshot_sync: SnapshotSyncMode,
    total_snapshots_received: usize,
    last_frame_report: Option<CgFrameReport>,
    last_logged_phase: Option<(NetSessionState, u32)>,
    last_connected_probe_ms: Option<i32>,
    last_reliable_tx_ms: Option<i32>,
    reliable_dirty: bool,
    pending_gamestate: Option<MpGamestateReady>,
    pending_download_blocks: Vec<DownloadBlock>,
}

impl MpWorldClient {
    /// Create a live multiplayer world client wrapping `session` and initializing
    /// [`CgRuntime`] with `config` against `renderer`.
    #[must_use]
    pub(crate) fn new<R: RefExport>(
        session: UdpClientSession,
        config: MpWorldConfig,
        renderer: &mut R,
    ) -> Self {
        let cgame = CgRuntime::init(config.to_cgame_config(), renderer);
        let initial_map = session.server_map_name().map(str::to_owned);
        let initial_server_id = session.server_id();
        Self {
            session,
            parser: ClientMessageParser::new(),
            cgame,
            config,
            current_map: initial_map,
            current_music: None,
            server_id: initial_server_id,
            server_time_delta: None,
            latest_server_time: None,
            reliable_sequence: 0,
            pending_reliable_commands: VecDeque::new(),
            last_acked_sequence: 0,
            active_packet_state: ActivePacketState::AwaitingInitialAck,
            snapshot_sync: SnapshotSyncMode::Normal,
            total_snapshots_received: 0,
            last_frame_report: None,
            last_logged_phase: None,
            last_connected_probe_ms: None,
            last_reliable_tx_ms: None,
            reliable_dirty: false,
            pending_gamestate: None,
            pending_download_blocks: Vec::new(),
        }
    }

    /// Enable or disable `SVC_DOWNLOAD` parsing for active UDP file transfers.
    pub(crate) fn set_download_expected_block(&mut self, expected_block: Option<i32>) {
        self.parser.set_download_expected_block(expected_block);
    }

    /// Immediately transmit any queued reliable client commands (such as `download`,
    /// `nextdl`, `stopdl`, or `donedl`) without sending a `CLC_MOVE` usercmd.
    pub(crate) fn flush_reliable_commands(&mut self, now_ms: i32) {
        self.reliable_dirty = true;
        self.transmit_active_packet(now_ms, &[]);
    }

    /// Keep the embedded `CgRuntime` viewport dimensions synced with live window resizes
    /// and fullscreen toggles (`vid_restart` / `SDL_WINDOWEVENT_SIZE_CHANGED`).
    pub(crate) fn set_screen_size(&mut self, width: i32, height: i32) {
        let w = width.max(1);
        let h = height.max(1);
        self.cgame.view_config.screen_width = w;
        self.cgame.view_config.screen_height = h;
    }

    /// Poll incoming UDP packets at `now_ms`, track handshake attempt progress,
    /// ingest gamestates/snapshots/commands, and transmit active client packets
    /// without invoking 3D scene rendering.
    pub(crate) fn poll_network(&mut self, now_ms: i32, usercmds: &[UserCmd]) -> MpPollOutcome {
        let mut events = Vec::new();
        let mut snapshots_received = 0_usize;
        let mut disconnected = false;

        self.record_handshake_progress_if_changed(&mut events);

        let net_events = self.session.poll(now_ms);
        for net_event in net_events {
            match net_event {
                NetServerEvent::GamestateReceived {
                    server_message_sequence,
                    raw_payload,
                }
                | NetServerEvent::SnapshotPacket {
                    server_message_sequence,
                    raw_payload,
                } => {
                    snapshots_received =
                        snapshots_received.saturating_add(self.ingest_server_payload(
                            server_message_sequence,
                            &raw_payload,
                            now_ms,
                            &mut events,
                        ));
                }
                NetServerEvent::Print(text) => {
                    events.push(MpFrameEvent::ServerPrint(text));
                }
                NetServerEvent::Disconnected(reason) => {
                    self.clear_session_runtime_state();
                    events.push(MpFrameEvent::Disconnected(reason));
                    disconnected = true;
                }
                NetServerEvent::Challenged { .. } | NetServerEvent::Connected => {}
            }
        }

        self.record_handshake_progress_if_changed(&mut events);
        self.transmit_active_packet(now_ms, usercmds);

        MpPollOutcome {
            snapshots_received,
            events,
            gamestate_ready: self.pending_gamestate.take(),
            download_blocks: std::mem::take(&mut self.pending_download_blocks),
            disconnected,
        }
    }

    /// Render the active multiplayer 3D scene and 2D HUD via `CgRuntime::draw_active_frame`.
    pub(crate) fn render_world<R: RefExport, P: PmovePredictor>(
        &mut self,
        now_ms: i32,
        usercmds: &[UserCmd],
        clip: &ClipMap,
        predictor: &mut P,
        renderer: &mut R,
    ) -> MpFrameSummary {
        let render_time_ms = self.effective_render_time_ms(now_ms);
        let frame_report =
            self.cgame
                .draw_active_frame(render_time_ms, usercmds, Some(clip), predictor, renderer);
        self.last_frame_report = Some(frame_report);

        let (hud_health, hud_armor, hud_ammo, hud_score, hud_powerups) = self.extract_hud_readout();

        MpFrameSummary {
            render_time_ms: frame_report.render_time_ms,
            snapshots_received: 0,
            entities_submitted: frame_report.entities_submitted,
            hud_health,
            hud_armor,
            hud_ammo,
            hud_score,
            hud_powerups,
            connected_map: self.current_map.clone(),
            events: Vec::new(),
        }
    }

    /// Poll incoming UDP packets at `now_ms`, parse gamestates/snapshots/server commands,
    /// transmit `usercmds` and queued reliable commands when active, and render the 3D scene
    /// and 2D HUD via `CgRuntime::draw_active_frame`.
    pub(crate) fn poll_and_render<R: RefExport, P: PmovePredictor>(
        &mut self,
        now_ms: i32,
        usercmds: &[UserCmd],
        clip: &ClipMap,
        predictor: &mut P,
        renderer: &mut R,
    ) -> MpFrameSummary {
        let poll = self.poll_network(now_ms, usercmds);
        let mut summary = self.render_world(now_ms, usercmds, clip, predictor, renderer);
        summary.snapshots_received = poll.snapshots_received;
        summary.events = poll.events;
        summary
    }

    /// Whether the session has received `SVC_GAMESTATE` and at least one live snapshot
    /// so it is ready to render the multiplayer 3D world.
    #[must_use]
    pub(crate) const fn is_ready_to_render_world(&self) -> bool {
        matches!(self.session.state(), NetSessionState::Active) && self.total_snapshots_received > 0
    }

    /// Human-readable connecting phase string for the authentic Q3A connecting overlay.
    #[must_use]
    pub(crate) fn connect_phase_status(&self) -> String {
        match self.session.state() {
            NetSessionState::Challenging => format!(
                "Awaiting challenge... (attempt {})",
                self.session.connect_packet_count().max(1)
            ),
            NetSessionState::Connecting => format!(
                "Awaiting connection... (attempt {}, protocol {})",
                self.session.connect_packet_count().max(1),
                self.session.protocol()
            ),
            NetSessionState::Connected => {
                format!(
                    "Awaiting gamestate... (protocol {})",
                    self.session.protocol()
                )
            }
            NetSessionState::Active => match self.server_map() {
                Some(map) if !map.is_empty() => format!("Loading {map}..."),
                _ => "Awaiting snapshot...".to_owned(),
            },
            NetSessionState::Disconnected => "Disconnected".to_owned(),
        }
    }

    /// Format a clear console error line for a disconnect or handshake timeout,
    /// including which connection phase timed out.
    #[must_use]
    pub(crate) fn format_disconnect_error(&self, reason: &str) -> String {
        let addr = self.session.remote_addr();
        let phase = self.session.last_disconnect_phase();
        if reason.eq_ignore_ascii_case("Server connection timed out") {
            match phase {
                Some(NetSessionState::Challenging) => {
                    format!("Connection to {addr} failed: timed out awaiting challenge")
                }
                Some(NetSessionState::Connecting) => {
                    format!("Connection to {addr} failed: timed out awaiting connection")
                }
                Some(NetSessionState::Connected) => {
                    format!("Connection to {addr} failed: timed out awaiting gamestate")
                }
                Some(NetSessionState::Active | NetSessionState::Disconnected) | None => {
                    format!("Disconnected from {addr}: connection timed out")
                }
            }
        } else if matches!(
            phase,
            Some(
                NetSessionState::Challenging
                    | NetSessionState::Connecting
                    | NetSessionState::Connected
            )
        ) {
            format!("Connection to {addr} failed: {reason}")
        } else {
            format!("Disconnected from server: {reason}")
        }
    }

    fn record_handshake_progress_if_changed(&mut self, events: &mut Vec<MpFrameEvent>) {
        let state = self.session.state();
        if matches!(
            state,
            NetSessionState::Disconnected | NetSessionState::Active
        ) {
            return;
        }
        let count = self.session.connect_packet_count();
        let key = (state, count);
        if self.last_logged_phase == Some(key) {
            return;
        }
        self.last_logged_phase = Some(key);
        let msg = match state {
            NetSessionState::Challenging => format!("Awaiting challenge... {}", count.max(1)),
            NetSessionState::Connecting => format!(
                "Awaiting connection... {} (protocol {})",
                count.max(1),
                self.session.protocol()
            ),
            NetSessionState::Connected => {
                format!(
                    "Awaiting gamestate... (protocol {})",
                    self.session.protocol()
                )
            }
            NetSessionState::Disconnected | NetSessionState::Active => return,
        };
        events.push(MpFrameEvent::HandshakeStatus(msg));
    }

    /// Queue a reliable client command string (such as `"say hello"`, `"score"`, or `"team s"`)
    /// to be transmitted over `CLC_CLIENTCOMMAND` until acknowledged by the server.
    ///
    /// Empty or whitespace-only commands and commands submitted while disconnected are ignored.
    pub(crate) fn send_reliable_command(&mut self, cmd: &str) {
        if self.session.state() == NetSessionState::Disconnected {
            return;
        }
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return;
        }
        let bounded = truncate_utf8(trimmed, MAX_STRING_CHARS.saturating_sub(1));
        self.reliable_sequence = self.reliable_sequence.wrapping_add(1);
        if self.pending_reliable_commands.len() >= MAX_RELIABLE_COMMANDS {
            let _ = self.pending_reliable_commands.pop_front();
        }
        self.pending_reliable_commands
            .push_back((self.reliable_sequence, bounded.to_owned()));
        self.reliable_dirty = true;
    }

    /// Disconnect from the server (transmitting a `"disconnect"` burst when connected),
    /// shut down the cgame runtime, and clear pending multiplayer state.
    pub(crate) fn disconnect(&mut self) {
        self.session.disconnect();
        self.clear_session_runtime_state();
        self.cgame.shutdown();
    }

    /// Current network lifecycle state of the underlying [`UdpClientSession`].
    #[must_use]
    pub(crate) const fn state(&self) -> NetSessionState {
        self.session.state()
    }

    /// Active map name advertised by the server in `CS_SERVERINFO` (`mapname`), if known.
    #[must_use]
    pub(crate) fn server_map(&self) -> Option<&str> {
        self.current_map
            .as_deref()
            .or_else(|| self.session.server_map_name())
    }

    /// Active [`MpWorldConfig`] used to configure the cgame runtime.
    #[must_use]
    pub(crate) const fn config(&self) -> MpWorldConfig {
        self.config
    }

    /// Number of unacknowledged reliable client commands currently queued for transmission.
    #[must_use]
    pub(crate) fn pending_reliable_count(&self) -> usize {
        self.pending_reliable_commands.len()
    }

    /// Snapshot of currently queued reliable client commands (in FIFO sequence order).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn pending_reliable_commands(&self) -> Vec<String> {
        self.pending_reliable_commands
            .iter()
            .map(|(_, cmd)| cmd.clone())
            .collect()
    }

    /// Cumulative number of valid snapshots decoded over the lifetime of this client.
    #[must_use]
    pub(crate) const fn total_snapshots_received(&self) -> usize {
        self.total_snapshots_received
    }

    /// Most recent [`CgFrameReport`] emitted by [`CgRuntime::draw_active_frame`], if any.
    #[must_use]
    pub(crate) const fn last_frame_report(&self) -> Option<CgFrameReport> {
        self.last_frame_report
    }

    /// Borrow the underlying [`UdpClientSession`].
    #[must_use]
    pub(crate) const fn session(&self) -> &UdpClientSession {
        &self.session
    }

    /// Borrow the underlying [`ClientMessageParser`].
    #[must_use]
    pub(crate) const fn parser(&self) -> &ClientMessageParser {
        &self.parser
    }

    /// Borrow the underlying [`CgRuntime`].
    #[must_use]
    pub(crate) const fn cgame(&self) -> &CgRuntime {
        &self.cgame
    }

    /// Mutably borrow the underlying [`CgRuntime`].
    pub(crate) const fn cgame_mut(&mut self) -> &mut CgRuntime {
        &mut self.cgame
    }

    /// Parse one raw server message bitstream payload, feed gamestate/snapshots/commands into
    /// [`CgRuntime`], update map/time/reliable-ack tracking, and return the count of valid
    /// snapshots decoded (`0` or `1`).
    fn ingest_server_payload(
        &mut self,
        server_message_sequence: i32,
        raw_payload: &[u8],
        now_ms: i32,
        events: &mut Vec<MpFrameEvent>,
    ) -> usize {
        let Ok(outcome) = self
            .parser
            .parse_server_message(raw_payload, server_message_sequence)
        else {
            return 0;
        };

        self.prune_acknowledged_reliable_commands(outcome.reliable_acknowledge);

        if outcome.received_gamestate {
            self.cgame.ingest_gamestate(&self.parser.game_state);
            self.session.set_checksum_feed(self.parser.checksum_feed);
            self.server_time_delta = None;
            self.latest_server_time = None;
            self.active_packet_state = ActivePacketState::AwaitingInitialAck;
            self.snapshot_sync = SnapshotSyncMode::Normal;

            self.refresh_server_id_from_configstrings();
            let gamestate_map = self.cgame.server_info.map_name.clone();
            self.record_map_if_changed(&gamestate_map, events);
            let gamestate_music = self
                .cgame
                .configstrings
                .get(CS_MUSIC)
                .unwrap_or_default()
                .trim()
                .to_owned();
            self.record_music_if_changed(&gamestate_music, MusicChangeOrigin::Gamestate, events);

            let (sv_pure, sv_paks) = self.extract_pure_server_info();
            let download_meta = self.extract_download_meta();
            self.pending_gamestate = Some(MpGamestateReady {
                remote_addr: self.session.remote_addr(),
                protocol: self.session.protocol(),
                map_name: gamestate_map,
                music: gamestate_music,
                server_id: self.server_id,
                checksum_feed: self.parser.checksum_feed,
                sv_pure,
                sv_paks,
                download_meta,
            });
        }

        if !outcome.download_blocks.is_empty() {
            self.pending_download_blocks.extend(outcome.download_blocks);
        }

        let mut cmd_strings = Vec::with_capacity(outcome.server_commands.len());
        for (_, raw_cmd) in &outcome.server_commands {
            self.inspect_server_command_for_events(raw_cmd, events);
            cmd_strings.push(raw_cmd.clone());
        }

        if let Some(parsed_snap) = &outcome.snapshot {
            self.update_server_time_anchor(parsed_snap.server_time, now_ms);
            let cg_snap = parsed_snap.to_cgame_snapshot(self.parser.server_command_sequence);
            self.cgame
                .ingest_parsed_snapshot_with_commands(cg_snap, cmd_strings);
            self.snapshot_sync = SnapshotSyncMode::Normal;
            self.total_snapshots_received = self.total_snapshots_received.saturating_add(1);
            1
        } else {
            for cmd in cmd_strings {
                self.cgame.queue_server_command(cmd);
            }
            if outcome.dropped_invalid_snapshot {
                self.snapshot_sync = SnapshotSyncMode::NeedsFullSnapshot;
            }
            0
        }
    }

    fn inspect_server_command_for_events(&mut self, raw_cmd: &str, events: &mut Vec<MpFrameEvent>) {
        match parse_server_command(raw_cmd) {
            ServerCmdEvent::Print(text) => {
                events.push(MpFrameEvent::ServerPrint(text));
            }
            ServerCmdEvent::CenterPrint(text) => {
                events.push(MpFrameEvent::CenterPrint(text));
            }
            ServerCmdEvent::Chat { text, .. } => {
                events.push(MpFrameEvent::Chat(text));
            }
            ServerCmdEvent::ConfigString { index, value } => {
                if index == CS_SERVERINFO {
                    if let Some(new_map) = extract_info_key(&value, b"mapname") {
                        self.record_map_if_changed(&new_map, events);
                    }
                } else if index == CS_MUSIC {
                    self.record_music_if_changed(&value, MusicChangeOrigin::ServerCommand, events);
                } else if index == CS_SYSTEMINFO
                    && let Some(id_str) = extract_info_key(&value, b"sv_serverid")
                    && let Ok(parsed_id) = id_str.trim().parse::<i32>()
                {
                    self.server_id = parsed_id;
                }
            }
            ServerCmdEvent::Scores { .. }
            | ServerCmdEvent::MapRestart
            | ServerCmdEvent::LoadDeferred
            | ServerCmdEvent::Unknown(_) => {}
        }
    }

    fn record_map_if_changed(&mut self, map_name: &str, events: &mut Vec<MpFrameEvent>) {
        if map_name.is_empty() {
            return;
        }
        if self.current_map.as_deref() != Some(map_name) {
            self.current_map = Some(map_name.to_owned());
            events.push(MpFrameEvent::MapChanged(map_name.to_owned()));
        }
    }

    fn record_music_if_changed(
        &mut self,
        music: &str,
        origin: MusicChangeOrigin,
        events: &mut Vec<MpFrameEvent>,
    ) {
        let trimmed = music.trim();
        if self.current_music.as_deref() == Some(trimmed) {
            return;
        }
        if origin == MusicChangeOrigin::Gamestate
            && self.current_music.is_none()
            && trimmed.is_empty()
        {
            return;
        }
        self.current_music = Some(trimmed.to_owned());
        events.push(MpFrameEvent::MusicChanged(trimmed.to_owned()));
    }

    fn refresh_server_id_from_configstrings(&mut self) {
        if let Some(sys_info) = self.cgame.configstrings.get(CS_SYSTEMINFO)
            && let Some(id_str) = extract_info_key(sys_info, b"sv_serverid")
            && let Ok(parsed_id) = id_str.trim().parse::<i32>()
        {
            self.server_id = parsed_id;
            return;
        }
        let session_id = self.session.server_id();
        if session_id != 0 {
            self.server_id = session_id;
        }
    }

    fn extract_pure_server_info(&self) -> (bool, String) {
        if let Some(sys_info) = self.cgame.configstrings.get(CS_SYSTEMINFO) {
            let pure = extract_info_key(sys_info, b"sv_pure")
                .and_then(|v| v.trim().parse::<i32>().ok())
                .is_some_and(|v| v != 0);
            let paks = extract_info_key(sys_info, b"sv_paks").unwrap_or_default();
            return (pure, paks);
        }
        (
            self.session.gamestate_sv_pure(),
            self.session.gamestate_sv_paks().to_owned(),
        )
    }

    fn extract_download_meta(&self) -> ServerDownloadMeta {
        let server_info = self
            .cgame
            .configstrings
            .get(CS_SERVERINFO)
            .unwrap_or_default();
        let sys_info = self
            .cgame
            .configstrings
            .get(CS_SYSTEMINFO)
            .unwrap_or_default();
        let info_str = |primary: &str, secondary: &str, key: &[u8]| -> String {
            extract_info_key(primary, key)
                .filter(|v| !v.trim().is_empty())
                .or_else(|| extract_info_key(secondary, key))
                .unwrap_or_default()
        };
        let info_i32 = |primary: &str, secondary: &str, key: &[u8]| -> i32 {
            extract_info_key(primary, key)
                .and_then(|v| v.trim().parse::<i32>().ok())
                .or_else(|| {
                    extract_info_key(secondary, key).and_then(|v| v.trim().parse::<i32>().ok())
                })
                .unwrap_or(0)
        };
        ServerDownloadMeta {
            fs_game: extract_info_key(sys_info, b"fs_game").unwrap_or_default(),
            sv_paks: extract_info_key(sys_info, b"sv_paks")
                .unwrap_or_else(|| self.session.gamestate_sv_paks().to_owned()),
            sv_pak_names: extract_info_key(sys_info, b"sv_pakNames").unwrap_or_default(),
            sv_referenced_paks: extract_info_key(sys_info, b"sv_referencedPaks")
                .unwrap_or_default(),
            sv_referenced_pak_names: extract_info_key(sys_info, b"sv_referencedPakNames")
                .unwrap_or_default(),
            sv_allow_download: info_i32(server_info, sys_info, b"sv_allowDownload"),
            sv_dl_url: info_str(server_info, sys_info, b"sv_dlURL"),
            sv_www_download: info_i32(sys_info, server_info, b"sv_wwwDownload"),
            sv_www_base_url: info_str(sys_info, server_info, b"sv_wwwBaseURL"),
            sv_www_dl_disconnected: info_i32(sys_info, server_info, b"sv_wwwDlDisconnected"),
        }
    }

    fn prune_acknowledged_reliable_commands(&mut self, reliable_ack: i32) {
        let session_ack = self.session.reliable_acknowledge();
        let effective_ack = if session_ack.wrapping_sub(reliable_ack) > 0 {
            session_ack
        } else {
            reliable_ack
        };
        while let Some((seq, _)) = self.pending_reliable_commands.front() {
            if seq.wrapping_sub(effective_ack) <= 0 {
                let _ = self.pending_reliable_commands.pop_front();
            } else {
                break;
            }
        }
    }

    fn transmit_active_packet(&mut self, now_ms: i32, usercmds: &[UserCmd]) {
        // Real Q3A/ioquake3 servers (`SV_ExecuteClientMessage`) stay in `CS_CONNECTED` until
        // the client transmits a `NetChan` packet with `messageAcknowledge = 0 > gamestateMessageNum (-1)`,
        // at which point the server calls `SV_SendClientGameState`. Match `CL_ReadyToSendPacket`:
        // send immediately upon entering `Connected`, then once every 1000 ms until gamestate arrives.
        if self.session.state() == NetSessionState::Connected {
            let should_probe = self
                .last_connected_probe_ms
                .is_none_or(|prev| now_ms.wrapping_sub(prev) >= CONNECTED_GAMESTATE_PROBE_MS);
            if should_probe && self.session.send_usercmds(0, 0, 0, &[], &[]).is_ok() {
                self.last_connected_probe_ms = Some(now_ms);
            }
            return;
        }
        if self.session.state() != NetSessionState::Active {
            return;
        }

        let msg_ack = self.session.incoming_sequence();
        let reliable_retransmit_due = !self.pending_reliable_commands.is_empty()
            && (self.reliable_dirty
                || self
                    .last_reliable_tx_ms
                    .is_none_or(|prev| now_ms.wrapping_sub(prev) >= RELIABLE_RETRANSMIT_MS));
        let should_send = !usercmds.is_empty()
            || reliable_retransmit_due
            || msg_ack != self.last_acked_sequence
            || self.active_packet_state == ActivePacketState::AwaitingInitialAck
            || self.snapshot_sync == SnapshotSyncMode::NeedsFullSnapshot;
        if !should_send {
            return;
        }

        let server_id = if self.server_id != 0 {
            self.server_id
        } else {
            self.session.server_id()
        };
        let rel_ack = self.session.server_command_sequence();
        let reliable_refs: Vec<(i32, &str)> = self
            .pending_reliable_commands
            .iter()
            .map(|(seq, text)| (*seq, text.as_str()))
            .collect();

        let send_result = match self.snapshot_sync {
            SnapshotSyncMode::Normal => {
                self.session
                    .send_usercmds(server_id, msg_ack, rel_ack, usercmds, &reliable_refs)
            }
            SnapshotSyncMode::NeedsFullSnapshot => self.session.send_usercmds_with_mode(
                server_id,
                msg_ack,
                rel_ack,
                usercmds,
                &reliable_refs,
                MoveDeltaMode::NoDelta,
            ),
        };

        if send_result.is_ok() {
            self.last_acked_sequence = msg_ack;
            self.active_packet_state = ActivePacketState::Transmitted;
            self.reliable_dirty = false;
            if !self.pending_reliable_commands.is_empty() {
                self.last_reliable_tx_ms = Some(now_ms);
            }
        }
    }

    fn update_server_time_anchor(&mut self, snap_server_time: i32, now_ms: i32) {
        self.latest_server_time = Some(snap_server_time);
        match self.server_time_delta {
            None => {
                self.server_time_delta = Some(snap_server_time.wrapping_sub(now_ms));
            }
            Some(delta) => {
                let estimated = now_ms.wrapping_add(delta);
                let drift = estimated.wrapping_sub(snap_server_time);
                if !(-MAX_SERVER_TIME_DRIFT_MS..=MAX_SERVER_TIME_DRIFT_MS).contains(&drift) {
                    self.server_time_delta = Some(snap_server_time.wrapping_sub(now_ms));
                }
            }
        }
    }

    fn effective_render_time_ms(&self, now_ms: i32) -> i32 {
        match self.server_time_delta {
            Some(delta) => now_ms.wrapping_add(delta),
            None => self.latest_server_time.unwrap_or(now_ms),
        }
    }

    fn extract_hud_readout(&self) -> (i32, i32, i32, i32, [i32; 16]) {
        let ps: Option<&PlayerState> = self
            .cgame
            .last_predicted_ps
            .as_ref()
            .or_else(|| self.cgame.snapshots.snap.as_ref().map(|snap| &snap.ps));
        let Some(ps) = ps else {
            return (0, 0, 0, 0, [0; 16]);
        };

        let health = ps.stats[STAT_HEALTH];
        let armor = ps.stats[STAT_ARMOR];
        let weapon_idx = usize::try_from(ps.weapon).unwrap_or(0);
        let ammo = ps.ammo.get(weapon_idx).copied().unwrap_or(0);
        let score = if ps.persistant[PERS_TEAM] == TEAM_SPECTATOR {
            self.cgame.scores1
        } else {
            ps.persistant[PERS_SCORE]
        };
        (health, armor, ammo, score, ps.powerups)
    }

    fn clear_session_runtime_state(&mut self) {
        self.current_map = None;
        self.current_music = None;
        self.server_id = 0;
        self.server_time_delta = None;
        self.latest_server_time = None;
        self.pending_reliable_commands.clear();
        self.last_acked_sequence = 0;
        self.active_packet_state = ActivePacketState::AwaitingInitialAck;
        self.snapshot_sync = SnapshotSyncMode::Normal;
        self.last_logged_phase = None;
        self.last_connected_probe_ms = None;
        self.last_reliable_tx_ms = None;
        self.reliable_dirty = false;
        self.pending_gamestate = None;
        self.pending_download_blocks.clear();
        self.parser.set_download_expected_block(None);
    }
}

fn extract_info_key(info: &str, key: &[u8]) -> Option<String> {
    let raw = info_value_for_key(info.as_bytes(), key).ok()?;
    if raw.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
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
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
    use std::path::Path;
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use ioq3_cgame::cg_draw::HudToggle;
    use ioq3_cgame::cg_view::{CameraMode, DEFAULT_FOV};
    use ioq3_cgame::cl_parse::{
        MAX_RELIABLE_COMMANDS, SVC_CONFIGSTRING, SVC_EOF, SVC_GAMESTATE, SVC_SERVERCOMMAND,
        SVC_SNAPSHOT,
    };
    use ioq3_qcommon::cm_load::ClipMap;
    use ioq3_qcommon::entity_state::{ENTITYNUM_NONE, EntityState, GENTITYNUM_BITS};
    use ioq3_qcommon::msg::{Msg, UserCmd};
    use ioq3_qcommon::net::MAX_MSGLEN;
    use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
    use ioq3_qcommon::player_state::PlayerState;
    use ioq3_renderer::gl_state::MockGl;
    use ioq3_renderer::{Q3Renderer, RefExport, StereoFrame};
    use ioq3_server::dedicated::DedicatedServerRunner;
    use ioq3_server::sv_client::ProtocolCompat;
    use ioq3_server::sv_loopback::{LocalServer, LocalServerConfig};

    use super::{MpFrameEvent, MpWorldClient, MpWorldConfig, PERS_SCORE, STAT_ARMOR, STAT_HEALTH};
    use crate::net_client::{
        BindScope, ClientUserInfo, NetSessionState, OOB_HEADER, PROTOCOL_IOQ3_VERSION,
        PROTOCOL_LEGACY_VERSION, ProtocolMode, UdpClientSession,
    };

    fn noop_predictor(ps: &mut PlayerState, cmd: &UserCmd, _clip: Option<&ClipMap>) {
        ps.command_time = cmd.server_time;
    }

    fn bind_dummy_client() -> (UdpSocket, MpWorldClient, Q3Renderer<MockGl>) {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind dummy server socket");
        let server_addr = server_sock.local_addr().expect("dummy server local_addr");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1000,
        )
        .expect("connect dummy session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        (server_sock, client, renderer)
    }

    fn build_gamestate_payload(
        reliable_ack: i32,
        server_cmd_seq: i32,
        configstrings: &[(i32, &str)],
        client_num: i32,
        checksum_feed: i32,
    ) -> Vec<u8> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        msg.write_long(reliable_ack);
        msg.write_byte(SVC_GAMESTATE);
        msg.write_long(server_cmd_seq);
        for &(idx, value) in configstrings {
            msg.write_byte(SVC_CONFIGSTRING);
            msg.write_short(idx);
            msg.write_big_string(value);
        }
        msg.write_byte(SVC_EOF);
        msg.write_long(client_num);
        msg.write_long(checksum_feed);
        msg.write_byte(SVC_EOF);
        let len = usize::try_from(msg.cursize()).expect("positive cursize");
        msg.data()[..len].to_vec()
    }

    fn build_server_commands_payload(reliable_ack: i32, cmds: &[(i32, &str)]) -> Vec<u8> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        msg.write_long(reliable_ack);
        for &(seq, text) in cmds {
            msg.write_byte(SVC_SERVERCOMMAND);
            msg.write_long(seq);
            msg.write_string(text);
        }
        msg.write_byte(SVC_EOF);
        let len = usize::try_from(msg.cursize()).expect("positive cursize");
        msg.data()[..len].to_vec()
    }

    fn build_uncompressed_snapshot_payload(
        reliable_ack: i32,
        server_time: i32,
        ps: &PlayerState,
        entities: &[EntityState],
        server_cmds: &[(i32, &str)],
    ) -> Vec<u8> {
        let mut msg = Msg::new(MAX_MSGLEN);
        msg.bitstream();
        msg.write_long(reliable_ack);
        for &(seq, text) in server_cmds {
            msg.write_byte(SVC_SERVERCOMMAND);
            msg.write_long(seq);
            msg.write_string(text);
        }
        msg.write_byte(SVC_SNAPSHOT);
        msg.write_long(server_time);
        msg.write_byte(0); // delta_num = -1 (uncompressed)
        msg.write_byte(0); // snap_flags = active
        msg.write_byte(1); // areamask length = 1
        msg.write_data(&[0xff]);
        msg.write_delta_playerstate(None, ps);
        let null_entity = EntityState::default();
        for es in entities {
            msg.write_delta_entity(&null_entity, Some(es), true);
        }
        msg.write_bits(ENTITYNUM_NONE, GENTITYNUM_BITS)
            .expect("write ENTITYNUM_NONE");
        msg.write_byte(SVC_EOF);
        let len = usize::try_from(msg.cursize()).expect("positive cursize");
        msg.data()[..len].to_vec()
    }

    fn build_oob(text: &str) -> Vec<u8> {
        let mut buf = Vec::with_capacity(OOB_HEADER.len() + text.len());
        buf.extend_from_slice(&OOB_HEADER);
        buf.extend_from_slice(text.as_bytes());
        buf
    }

    fn recv_with_timeout(sock: &UdpSocket, timeout_ms: u64) -> Option<(Vec<u8>, SocketAddr)> {
        sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)))
            .expect("set_read_timeout");
        let mut buf = vec![0_u8; MAX_MSGLEN];
        match sock.recv_from(&mut buf) {
            Ok((len, addr)) => Some((buf[..len].to_vec(), addr)),
            Err(_) => None,
        }
    }

    #[test]
    fn config_defaults_and_cgame_conversion() {
        let def = MpWorldConfig::default();
        assert_eq!(def.screen_width, 640, "default width is 640");
        assert_eq!(def.screen_height, 480, "default height is 480");
        assert!(
            (def.fov - DEFAULT_FOV).abs() < f32::EPSILON,
            "default fov matches DEFAULT_FOV"
        );
        assert_eq!(def.draw_2d, HudToggle::Enabled, "default draw_2d enabled");
        assert_eq!(
            def.camera_mode,
            CameraMode::FirstPerson,
            "default camera is first-person"
        );

        let custom = MpWorldConfig {
            screen_width: 1280,
            screen_height: 720,
            fov: 105.0,
            draw_2d: HudToggle::Disabled,
            camera_mode: CameraMode::ThirdPerson,
        };
        let cg_cfg = custom.to_cgame_config();
        assert_eq!(
            cg_cfg.screen_width, 1280,
            "width forwarded to CgRuntimeConfig"
        );
        assert_eq!(
            cg_cfg.screen_height, 720,
            "height forwarded to CgRuntimeConfig"
        );
        assert!((cg_cfg.fov - 105.0).abs() < f32::EPSILON, "fov forwarded");
        assert_eq!(cg_cfg.draw_2d, HudToggle::Disabled, "draw_2d forwarded");
        assert_eq!(
            cg_cfg.camera_mode,
            CameraMode::ThirdPerson,
            "camera_mode forwarded"
        );

        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind dummy socket");
        let server_addr = server_sock.local_addr().expect("dummy addr");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            500,
        )
        .expect("connect dummy session");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 1280, 720);
        let client = MpWorldClient::new(session, custom, &mut renderer);
        assert_eq!(client.config(), custom, "stored config matches");
        assert_eq!(
            client.cgame().view_config.third_person,
            CameraMode::ThirdPerson,
            "cgame initialized with third-person camera"
        );
        assert_eq!(
            client.cgame().hud_config.draw_2d,
            HudToggle::Disabled,
            "cgame initialized with disabled HUD"
        );
    }

    #[test]
    fn reliable_command_queueing_pruning_and_overflow_bound() {
        let (_sock, mut client, _renderer) = bind_dummy_client();

        // Empty/whitespace commands are ignored.
        client.send_reliable_command("");
        client.send_reliable_command("   \t  ");
        assert_eq!(
            client.pending_reliable_count(),
            0,
            "blank commands must not be queued"
        );

        client.send_reliable_command("say hello world");
        client.send_reliable_command("score");
        client.send_reliable_command("team r");
        assert_eq!(client.pending_reliable_count(), 3, "three commands queued");

        // Server acknowledges sequence 2 -> first two pruned, third retained.
        let payload = build_server_commands_payload(2, &[]);
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &payload, 1050, &mut events);
        assert_eq!(
            client.pending_reliable_count(),
            1,
            "commands <= ack 2 pruned"
        );

        // Overflowing past MAX_RELIABLE_COMMANDS keeps the queue bounded.
        for idx in 0..(MAX_RELIABLE_COMMANDS + 10) {
            client.send_reliable_command(&format!("say msg {idx}"));
        }
        assert_eq!(
            client.pending_reliable_count(),
            MAX_RELIABLE_COMMANDS,
            "queue length capped at MAX_RELIABLE_COMMANDS"
        );
    }

    #[test]
    fn map_change_detection_from_gamestate_and_configstring_command() {
        let (_sock, mut client, _renderer) = bind_dummy_client();
        assert_eq!(client.server_map(), None, "no map before gamestate");

        let gs = build_gamestate_payload(
            0,
            0,
            &[
                (0, "\\mapname\\q3dm1\\g_gametype\\0"),
                (1, "\\sv_serverid\\42"),
            ],
            0,
            0x1234,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1000, &mut events);
        assert_eq!(
            client.server_map(),
            Some("q3dm1"),
            "gamestate sets server_map to q3dm1"
        );
        assert_eq!(
            events,
            vec![MpFrameEvent::MapChanged("q3dm1".to_owned())],
            "gamestate emits MapChanged"
        );

        // Repeating the same map in CS_SERVERINFO must not emit a duplicate MapChanged.
        let same_map_cmd = build_server_commands_payload(
            0,
            &[(1, "cs 0 \"\\mapname\\q3dm1\\g_gametype\\0\\fraglimit\\20\"")],
        );
        events.clear();
        let _ = client.ingest_server_payload(2, &same_map_cmd, 1050, &mut events);
        assert!(
            events.is_empty(),
            "unchanged mapname must not emit MapChanged, got {events:?}"
        );

        // Updating CS_SERVERINFO to a new mapname emits MapChanged.
        let next_map_cmd =
            build_server_commands_payload(0, &[(2, "cs 0 \"\\mapname\\q3dm17\\g_gametype\\0\"")]);
        let _ = client.ingest_server_payload(3, &next_map_cmd, 1100, &mut events);
        assert_eq!(
            client.server_map(),
            Some("q3dm17"),
            "cs 0 updates server_map to q3dm17"
        );
        assert_eq!(
            events,
            vec![MpFrameEvent::MapChanged("q3dm17".to_owned())],
            "cs 0 with new map emits MapChanged"
        );
    }

    #[test]
    fn server_commands_emit_print_center_print_and_chat_events() {
        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(0, 0, &[(0, "\\mapname\\q3dm1")], 0, 77);
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1000, &mut events);
        events.clear();

        let cmds_payload = build_server_commands_payload(
            0,
            &[
                (1, "print \"Sarge entered the game\n\""),
                (2, "cp \"You have taken the lead\""),
                (3, "chat \"Sarge\x19: ^2gg\""),
                (4, "tchat \"(Visor)\x19: \x19^5incoming\""),
            ],
        );
        let _ = client.ingest_server_payload(2, &cmds_payload, 1050, &mut events);
        assert_eq!(
            events,
            vec![
                MpFrameEvent::ServerPrint("Sarge entered the game\n".to_owned()),
                MpFrameEvent::CenterPrint("You have taken the lead".to_owned()),
                MpFrameEvent::Chat("Sarge: ^2gg".to_owned()),
                MpFrameEvent::Chat("(Visor): ^5incoming".to_owned()),
            ],
            "all reliable server commands translated into MpFrameEvent variants"
        );

        // Drive one frame so queued standalone commands apply to CgRuntime as well.
        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        let _ = client.poll_and_render(1050, &[], &clip, &mut pred, &mut renderer);
        assert_eq!(
            client.cgame().chat_log.len(),
            2,
            "CgRuntime recorded both chat messages"
        );
        assert_eq!(
            client
                .cgame()
                .active_center_print
                .as_ref()
                .map(|b| b.text.as_str()),
            Some("You have taken the lead"),
            "CgRuntime stored active center print banner"
        );
    }

    #[test]
    fn disconnect_clears_session_map_and_pending_reliable_commands() {
        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(0, 0, &[(0, "\\mapname\\q3dm1")], 0, 9);
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1000, &mut events);
        client.send_reliable_command("say goodbye");

        assert_eq!(
            client.server_map(),
            Some("q3dm1"),
            "map active before disconnect"
        );
        assert_eq!(
            client.pending_reliable_count(),
            1,
            "command queued before disconnect"
        );

        client.disconnect();
        assert_eq!(
            client.state(),
            NetSessionState::Disconnected,
            "state is Disconnected"
        );
        assert_eq!(client.server_map(), None, "map cleared on disconnect");
        assert_eq!(
            client.pending_reliable_count(),
            0,
            "pending reliable commands cleared"
        );
        assert!(
            !client.cgame().is_initialized(),
            "cgame runtime shut down on disconnect"
        );

        // Commands queued while disconnected are ignored.
        client.send_reliable_command("say ignored");
        assert_eq!(
            client.pending_reliable_count(),
            0,
            "disconnected client ignores send_reliable_command"
        );

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        let summary = client.poll_and_render(1100, &[], &clip, &mut pred, &mut renderer);
        assert_eq!(
            summary.snapshots_received, 0,
            "disconnected poll receives 0 snapshots"
        );
        assert_eq!(
            summary.entities_submitted, 0,
            "disconnected poll submits 0 entities"
        );
        assert!(
            summary.events.is_empty(),
            "disconnected poll emits no events"
        );
    }

    #[test]
    fn server_oob_disconnect_and_print_events_propagate() {
        let (server_sock, mut client, mut renderer) = bind_dummy_client();
        let (_, client_addr) =
            recv_with_timeout(&server_sock, 500).expect("receive initial getchallenge");

        let print_pkt = build_oob("print\nWelcome to Arena");
        server_sock
            .send_to(&print_pkt, client_addr)
            .expect("send OOB print");
        let disc_pkt = build_oob("disconnect Server full");
        server_sock
            .send_to(&disc_pkt, client_addr)
            .expect("send OOB disconnect");

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut all_events = Vec::new();
        while Instant::now() < deadline && client.state() != NetSessionState::Disconnected {
            let summary = client.poll_and_render(1050, &[], &clip, &mut pred, &mut renderer);
            all_events.extend(summary.events);
            thread::sleep(Duration::from_millis(2));
        }

        assert_eq!(
            client.state(),
            NetSessionState::Disconnected,
            "server OOB disconnect transitions session to Disconnected"
        );
        assert!(
            all_events.iter().any(
                |e| matches!(e, MpFrameEvent::ServerPrint(msg) if msg.contains("Welcome to Arena"))
            ),
            "OOB print propagated as ServerPrint, got {all_events:?}"
        );
        assert!(
            all_events.contains(&MpFrameEvent::Disconnected("Server full".to_owned())),
            "OOB disconnect propagated as Disconnected, got {all_events:?}"
        );
    }

    #[test]
    fn snapshot_ingest_populates_hud_summary_and_renders_entities() {
        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(
            0,
            0,
            &[
                (0, "\\mapname\\q3dm1\\g_gametype\\0"),
                (1, "\\sv_serverid\\101"),
            ],
            0,
            555,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1000, &mut events);

        let mut ps = PlayerState {
            command_time: 2000,
            client_num: 0,
            origin: [0.0, 0.0, 32.0],
            viewheight: 26,
            weapon: 5, // WP_ROCKET_LAUNCHER
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = 100;
        ps.stats[STAT_ARMOR] = 50;
        ps.ammo[5] = 15;
        ps.persistant[PERS_SCORE] = 7;

        let remote_player = EntityState {
            number: 1,
            e_type: 1, // ET_PLAYER
            origin: [128.0, 0.0, 32.0],
            ..EntityState::default()
        };
        let rocket = EntityState {
            number: 65,
            e_type: 3, // ET_MISSILE
            origin: [200.0, 16.0, 48.0],
            ..EntityState::default()
        };

        let snap_payload =
            build_uncompressed_snapshot_payload(0, 2000, &ps, &[remote_player, rocket], &[]);
        let decoded = client.ingest_server_payload(2, &snap_payload, 1050, &mut events);
        assert_eq!(decoded, 1, "one valid snapshot decoded");
        assert_eq!(
            client.total_snapshots_received(),
            1,
            "total_snapshots_received incremented"
        );

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        renderer.begin_frame(StereoFrame::Center);
        let summary = client.poll_and_render(1050, &[], &clip, &mut pred, &mut renderer);
        let _ = renderer.end_frame();

        assert_eq!(
            summary.render_time_ms, 2000,
            "anchored to snapshot server_time"
        );
        assert_eq!(
            summary.entities_submitted, 2,
            "both remote player and rocket submitted"
        );
        assert_eq!(summary.hud_health, 100, "hud_health matches STAT_HEALTH");
        assert_eq!(summary.hud_armor, 50, "hud_armor matches STAT_ARMOR");
        assert_eq!(
            summary.hud_ammo, 15,
            "hud_ammo matches rocket launcher ammo"
        );
        assert_eq!(summary.hud_score, 7, "hud_score matches PERS_SCORE");
        assert_eq!(
            summary.connected_map.as_deref(),
            Some("q3dm1"),
            "connected_map populated"
        );
        assert!(
            renderer.last_frame_stats().cmds_2d_drawn > 0,
            "2D HUD drew stretch pics into Q3Renderer"
        );
        let report = client
            .last_frame_report()
            .expect("last_frame_report populated after poll_and_render");
        assert_eq!(
            report.entities_submitted, 2,
            "last_frame_report matches summary entities_submitted"
        );
        assert_eq!(
            client.parser().client_num,
            0,
            "parser exposes decoded client_num"
        );
        client.cgame_mut().set_camera_mode(CameraMode::ThirdPerson);
        assert_eq!(
            client.cgame().view_config.third_person,
            CameraMode::ThirdPerson,
            "cgame_mut updates runtime camera mode"
        );
    }

    #[test]
    fn server_time_anchor_handles_clock_offset_and_large_jumps() {
        let (_sock, mut client, _renderer) = bind_dummy_client();

        // Server running at 500_000 ms while local client clock starts at 1_000 ms.
        client.update_server_time_anchor(500_000, 1_000);
        assert_eq!(
            client.effective_render_time_ms(1_000),
            500_000,
            "initial anchor maps 1_000 -> 500_000"
        );
        assert_eq!(
            client.effective_render_time_ms(1_050),
            500_050,
            "clock advances smoothly by +50ms"
        );

        // Small jitter within MAX_SERVER_TIME_DRIFT_MS preserves smooth anchor.
        client.update_server_time_anchor(500_060, 1_050);
        assert_eq!(
            client.effective_render_time_ms(1_100),
            500_100,
            "small drift does not snap clock"
        );

        // Map restart jumping server_time backwards to 100ms re-anchors immediately.
        client.update_server_time_anchor(100, 1_150);
        assert_eq!(
            client.effective_render_time_ms(1_150),
            100,
            "large backwards jump re-anchors render time"
        );
        assert_eq!(
            client.effective_render_time_ms(1_200),
            150,
            "clock advances from re-anchored baseline"
        );
    }

    #[derive(Default)]
    struct LiveRunMetrics {
        now_ms: i32,
        saw_map_changed: bool,
        max_entities_submitted: usize,
        max_draw_surfs: usize,
        max_triangles: usize,
        max_cmds_2d: usize,
    }

    fn drive_live_udp_loop(
        server: &mut DedicatedServerRunner,
        client: &mut MpWorldClient,
        clip: &ClipMap,
        renderer: &mut Q3Renderer<MockGl>,
        expected_protocol: i32,
    ) -> LiveRunMetrics {
        let mut pred = noop_predictor;
        let mut metrics = LiveRunMetrics {
            now_ms: 1000,
            ..LiveRunMetrics::default()
        };
        let mut sent_chat_cmd = false;
        let mut rendered_active_frames = 0_usize;

        for tick in 0..80 {
            metrics.now_ms += 50;
            let _ = server.poll_and_step(metrics.now_ms, 50);
            thread::sleep(Duration::from_millis(2));

            let cmds = [UserCmd {
                server_time: metrics.now_ms,
                forward_move: 127,
                ..UserCmd::default()
            }];

            renderer.begin_frame(StereoFrame::Center);
            let summary = client.poll_and_render(metrics.now_ms, &cmds, clip, &mut pred, renderer);
            let _ = renderer.end_frame();

            for event in &summary.events {
                match event {
                    MpFrameEvent::MapChanged(map) if map == "q3dm1" => {
                        metrics.saw_map_changed = true;
                    }
                    MpFrameEvent::Disconnected(reason) => {
                        panic!("unexpected disconnect on protocol {expected_protocol}: {reason}");
                    }
                    _ => {}
                }
            }

            if client.state() == NetSessionState::Active && !sent_chat_cmd {
                client.send_reliable_command("say hello from mp_world");
                sent_chat_cmd = true;
            }

            let stats = renderer.last_frame_stats();
            metrics.max_entities_submitted = metrics
                .max_entities_submitted
                .max(summary.entities_submitted);
            metrics.max_draw_surfs = metrics.max_draw_surfs.max(stats.draw_surfs_rendered);
            metrics.max_triangles = metrics.max_triangles.max(stats.triangles_drawn);
            metrics.max_cmds_2d = metrics.max_cmds_2d.max(stats.cmds_2d_drawn);

            if client.total_snapshots_received() > 0 && stats.draw_surfs_rendered > 0 {
                rendered_active_frames += 1;
            }
            if rendered_active_frames >= 4
                && client.total_snapshots_received() >= 3
                && client.pending_reliable_count() == 0
                && tick >= 10
            {
                break;
            }
        }
        metrics
    }

    fn run_live_udp_q3dm1_test(
        compat: ProtocolCompat,
        expected_protocol: i32,
        expected_mode: ProtocolMode,
    ) {
        let basedir = Path::new(DEFAULT_BASEDIR);
        let Ok(paks) = PakSet::open(basedir) else {
            return;
        };
        let paks = Arc::new(paks);
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp from pak set");
        let clip = ClipMap::load(&bsp_bytes).expect("load q3dm1 ClipMap");

        let server_cfg = LocalServerConfig {
            protocol: expected_protocol,
            protocol_compat: compat,
            max_clients: 8,
            ..LocalServerConfig::default()
        };
        let local = LocalServer::spawn_from_pak_set("q3dm1", &paks, server_cfg)
            .expect("spawn q3dm1 LocalServer");
        let mut server = DedicatedServerRunner::bind_with_local_server(
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            local,
        )
        .expect("bind DedicatedServerRunner");
        let server_addr = server.local_addr().expect("dedicated server local_addr");

        let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("create Q3Renderer<MockGl> from pak set");

        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: format!("MpBridge{expected_protocol}"),
                model: "sarge".to_owned(),
                ..ClientUserInfo::default()
            },
            BindScope::LoopbackOnly,
            1000,
        )
        .expect("connect UdpClientSession");

        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        let metrics = drive_live_udp_loop(
            &mut server,
            &mut client,
            &clip,
            &mut renderer,
            expected_protocol,
        );

        assert_eq!(
            client.session().protocol_mode(),
            expected_mode,
            "negotiated protocol mode must match {expected_protocol}"
        );
        assert_eq!(
            client.state(),
            NetSessionState::Active,
            "client must reach Active state on protocol {expected_protocol}"
        );
        assert_eq!(
            client.server_map(),
            Some("q3dm1"),
            "active server map must be q3dm1 on protocol {expected_protocol}"
        );
        assert!(
            metrics.saw_map_changed,
            "MapChanged(q3dm1) must fire on protocol {expected_protocol}"
        );
        assert!(
            client.total_snapshots_received() > 0,
            "must decode non-zero live snapshots on protocol {expected_protocol}"
        );
        assert!(
            renderer.world().is_some(),
            "CgRuntime must auto-load q3dm1.bsp into Q3Renderer on protocol {expected_protocol}"
        );
        assert!(
            metrics.max_draw_surfs > 0,
            "3D world must render non-zero draw surfaces on protocol {expected_protocol}"
        );
        assert!(
            metrics.max_triangles > 0,
            "3D world must render non-zero triangles on protocol {expected_protocol}"
        );
        assert!(
            metrics.max_entities_submitted > 0,
            "snapshot must submit non-zero 3D entities on protocol {expected_protocol}"
        );
        assert!(
            metrics.max_cmds_2d > 0,
            "2D HUD must emit non-zero draw commands on protocol {expected_protocol}"
        );
        assert_eq!(
            client.pending_reliable_count(),
            0,
            "reliable command must be acknowledged by server on protocol {expected_protocol}"
        );

        client.disconnect();
        assert_eq!(
            client.state(),
            NetSessionState::Disconnected,
            "disconnect resets client state on protocol {expected_protocol}"
        );
        let _ = server.poll_and_step(metrics.now_ms + 50, 50);
    }

    #[test]
    fn live_udp_multiplayer_protocol_68_legacy_renders_q3dm1() {
        run_live_udp_q3dm1_test(
            ProtocolCompat::Legacy,
            PROTOCOL_LEGACY_VERSION,
            ProtocolMode::Legacy68,
        );
    }

    #[test]
    fn live_udp_multiplayer_protocol_71_modern_renders_q3dm1() {
        run_live_udp_q3dm1_test(
            ProtocolCompat::Modern,
            PROTOCOL_IOQ3_VERSION,
            ProtocolMode::Ioq3,
        );
    }

    #[test]
    fn silent_server_logs_retries_times_out_and_never_becomes_ready_to_render() {
        let silent_sock = UdpSocket::bind("127.0.0.1:0").expect("bind silent server");
        let server_addr = silent_sock.local_addr().expect("silent addr");
        let mut session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            0,
        )
        .expect("connect");
        session.set_connect_timeout_ms(9_000);

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);

        let mut logged_statuses = Vec::new();
        let mut final_error = None;
        for now_ms in [0_i32, 1_500, 3_000, 6_000, 9_000] {
            let outcome = client.poll_network(now_ms, &[]);
            assert!(
                !client.is_ready_to_render_world(),
                "silent server must never become ready to render offline world"
            );
            for ev in outcome.events {
                match ev {
                    MpFrameEvent::HandshakeStatus(msg) => logged_statuses.push(msg),
                    MpFrameEvent::Disconnected(reason) => {
                        final_error = Some(client.format_disconnect_error(&reason));
                    }
                    _ => {}
                }
            }
        }

        assert_eq!(
            logged_statuses,
            vec![
                "Awaiting challenge... 1",
                "Awaiting challenge... 2",
                "Awaiting challenge... 3",
            ],
            "each 3000ms retry must log its attempt number"
        );
        let err = final_error.expect("silent server must emit timeout disconnect");
        assert!(
            err.contains("timed out awaiting challenge"),
            "timeout error must identify challenge phase, got: {err}"
        );
        assert_eq!(client.state(), NetSessionState::Disconnected);
    }

    #[test]
    fn server_full_print_rejection_surfaces_exact_error_and_disconnects() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind mock full server");
        let server_addr = server_sock.local_addr().expect("mock addr");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1_000,
        )
        .expect("connect");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);

        let (_, client_addr) = recv_with_timeout(&server_sock, 500).expect("getchallenge");
        let ch = build_oob("challengeResponse 4444");
        server_sock.send_to(&ch, client_addr).expect("send ch");

        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && client.state() != NetSessionState::Connecting {
            let _ = client.poll_network(1_050, &[]);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(client.state(), NetSessionState::Connecting);
        let _ = recv_with_timeout(&server_sock, 500).expect("connect pkt");

        let full = build_oob("print\nServer is full.\n");
        server_sock.send_to(&full, client_addr).expect("send full");

        let mut all_events = Vec::new();
        let mut formatted_err = None;
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && client.state() != NetSessionState::Disconnected {
            let out = client.poll_network(1_100, &[]);
            for ev in out.events {
                if let MpFrameEvent::Disconnected(ref reason) = ev {
                    formatted_err = Some(client.format_disconnect_error(reason));
                }
                all_events.push(ev);
            }
            thread::sleep(Duration::from_millis(2));
        }

        assert_eq!(client.state(), NetSessionState::Disconnected);
        assert!(!client.is_ready_to_render_world());
        assert!(
            all_events.iter().any(
                |e| matches!(e, MpFrameEvent::ServerPrint(m) if m.contains("Server is full."))
            ),
            "exact server message must be logged, got {all_events:?}"
        );
        let err = formatted_err.expect("formatted disconnect error");
        assert!(
            err.contains("Server is full."),
            "disconnect error must include server reason, got {err}"
        );
    }

    #[test]
    fn poll_network_connect_to_local_dedicated_server_emits_gamestate_and_enters_active_rendering()
    {
        let basedir = Path::new(DEFAULT_BASEDIR);
        let Ok(paks) = PakSet::open(basedir) else {
            return;
        };
        let paks = Arc::new(paks);
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("load q3dm1 ClipMap");

        let server_cfg = LocalServerConfig {
            protocol: PROTOCOL_IOQ3_VERSION,
            protocol_compat: ProtocolCompat::Modern,
            max_clients: 8,
            ..LocalServerConfig::default()
        };
        let local = LocalServer::spawn_from_pak_set("q3dm1", &paks, server_cfg)
            .expect("spawn q3dm1 server");
        let mut server = DedicatedServerRunner::bind_with_local_server(
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            local,
        )
        .expect("bind dedicated server");
        let server_addr = server.local_addr().expect("server addr");

        let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("create Q3Renderer");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1_000,
        )
        .expect("connect");
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);

        let mut saw_gamestate = None;
        let mut saw_progress = Vec::new();
        let mut pred = noop_predictor;
        let mut now_ms = 1_000_i32;

        for _ in 0..80 {
            now_ms += 50;
            let _ = server.poll_and_step(now_ms, 50);
            thread::sleep(Duration::from_millis(2));
            let outcome = client.poll_network(now_ms, &[]);
            for ev in outcome.events {
                if let MpFrameEvent::HandshakeStatus(line) = ev {
                    saw_progress.push(line);
                }
            }
            if let Some(gs) = outcome.gamestate_ready {
                saw_gamestate = Some(gs);
            }
            if client.is_ready_to_render_world() {
                renderer.begin_frame(StereoFrame::Center);
                let _ = client.render_world(now_ms, &[], &clip, &mut pred, &mut renderer);
                let _ = renderer.end_frame();
                break;
            }
        }

        let gs = saw_gamestate.expect("must receive gamestate_ready on connect");
        assert_eq!(gs.map_name, "q3dm1");
        assert_eq!(gs.remote_addr, server_addr);
        assert!(
            !saw_progress.is_empty(),
            "handshake progress lines must be emitted before gamestate"
        );
        assert!(
            client.is_ready_to_render_world(),
            "client must enter active MP rendering after first snapshot"
        );
        client.disconnect();
    }

    #[test]
    fn explicit_cs_music_clear_emits_event_even_after_empty_gamestate_music() {
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let dummy_sock = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind dummy");
        let session = UdpClientSession::connect_addr(
            dummy_sock.local_addr().expect("dummy addr"),
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            100,
        )
        .expect("dummy session");
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);

        let mut events = Vec::new();
        // Empty CS_MUSIC in initial gamestate does not emit a stop event so BSP fallback can run.
        client.record_music_if_changed("", super::MusicChangeOrigin::Gamestate, &mut events);
        assert_eq!(
            events,
            Vec::new(),
            "empty initial CS_MUSIC must not emit stop event"
        );

        // An explicit `cs 2 ""` server command MUST emit MusicChanged("") to silence fallback music.
        client.inspect_server_command_for_events("cs 2 \"\"", &mut events);
        assert_eq!(events, vec![MpFrameEvent::MusicChanged(String::new())]);

        // Subsequent `cs 2 "music/fla22k_02.wav"` emits the new track cleanly.
        events.clear();
        client.inspect_server_command_for_events("cs 2 \"music/fla22k_02.wav\"", &mut events);
        assert_eq!(
            events,
            vec![MpFrameEvent::MusicChanged("music/fla22k_02.wav".to_owned())]
        );
    }

    struct MpQuadSpyRenderer {
        inner: Q3Renderer<MockGl>,
        entities: Vec<ioq3_renderer::RefEntity>,
        lights: Vec<([f32; 3], f32, [f32; 3])>,
        pics: Vec<ioq3_renderer::QHandle>,
    }

    impl RefExport for MpQuadSpyRenderer {
        fn begin_registration(&mut self) -> ioq3_renderer::GlConfig {
            self.inner.begin_registration()
        }
        fn register_model(&mut self, name: &str) -> ioq3_renderer::QHandle {
            self.inner.register_model(name)
        }
        fn register_skin(&mut self, name: &str) -> ioq3_renderer::QHandle {
            self.inner.register_skin(name)
        }
        fn register_shader(&mut self, name: &str) -> ioq3_renderer::QHandle {
            self.inner.register_shader(name)
        }
        fn register_shader_no_mip(&mut self, name: &str) -> ioq3_renderer::QHandle {
            self.inner.register_shader_no_mip(name)
        }
        fn load_world(&mut self, name: &str) {
            self.inner.load_world(name);
        }
        fn end_registration(&mut self) {
            self.inner.end_registration();
        }
        fn clear_scene(&mut self) {
            self.entities.clear();
            self.lights.clear();
            self.inner.clear_scene();
        }
        fn add_ref_entity_to_scene(&mut self, entity: &ioq3_renderer::RefEntity) {
            self.entities.push(*entity);
            self.inner.add_ref_entity_to_scene(entity);
        }
        fn add_poly_to_scene(
            &mut self,
            shader: ioq3_renderer::QHandle,
            verts: &[ioq3_renderer::PolyVert],
        ) {
            self.inner.add_poly_to_scene(shader, verts);
        }
        fn light_for_point(&self, point: [f32; 3]) -> Option<ioq3_renderer::EntityLight> {
            self.inner.light_for_point(point)
        }
        fn add_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.lights.push((org, intensity, rgb));
            self.inner.add_light_to_scene(org, intensity, rgb);
        }
        fn add_additive_light_to_scene(&mut self, org: [f32; 3], intensity: f32, rgb: [f32; 3]) {
            self.inner.add_additive_light_to_scene(org, intensity, rgb);
        }
        fn render_scene(&mut self, refdef: &ioq3_renderer::RefDef) {
            self.inner.render_scene(refdef);
        }
        fn set_color(&mut self, rgba: Option<[f32; 4]>) {
            self.inner.set_color(rgba);
        }
        fn draw_stretch_pic(
            &mut self,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            s1: f32,
            t1: f32,
            s2: f32,
            t2: f32,
            shader: ioq3_renderer::QHandle,
        ) {
            self.pics.push(shader);
            self.inner
                .draw_stretch_pic(x, y, w, h, s1, t1, s2, t2, shader);
        }
        fn begin_frame(&mut self, stereo: StereoFrame) {
            self.pics.clear();
            self.inner.begin_frame(stereo);
        }
        fn end_frame(&mut self) -> (i32, i32) {
            self.inner.end_frame()
        }
        fn lerp_tag(
            &self,
            model: ioq3_renderer::QHandle,
            start_frame: i32,
            end_frame: i32,
            frac: f32,
            tag_name: &str,
        ) -> Option<ioq3_renderer::Orientation> {
            self.inner
                .lerp_tag(model, start_frame, end_frame, frac, tag_name)
        }
        fn model_bounds(&self, model: ioq3_renderer::QHandle) -> Option<([f32; 3], [f32; 3])> {
            self.inner.model_bounds(model)
        }
        fn remap_shader(&mut self, old: &str, new: &str, offset: &str) {
            self.inner.remap_shader(old, new, offset);
        }
        fn mark_fragments(
            &self,
            points: &[[f32; 3]],
            projection: [f32; 3],
            max_points: usize,
            max_fragments: usize,
        ) -> (Vec<[f32; 3]>, Vec<ioq3_renderer::MarkFragment>) {
            self.inner
                .mark_fragments(points, projection, max_points, max_fragments)
        }
        fn in_pvs(&self, p1: [f32; 3], p2: [f32; 3]) -> bool {
            self.inner.in_pvs(p1, p2)
        }
    }

    #[test]
    fn mp_quad_powerup_emits_blue_dlight_shell_overlay_hud_countdown_and_wearoff_sound() {
        use ioq3_cgame::cg_weapons::CgameEffect;
        use ioq3_game::bg_public::ET_PLAYER;
        use ioq3_qcommon::entity_state::EntityState;

        let (_sock, mut client, base_renderer) = bind_dummy_client();
        let mut spy = MpQuadSpyRenderer {
            inner: base_renderer,
            entities: Vec::new(),
            lights: Vec::new(),
            pics: Vec::new(),
        };

        let mut ps = PlayerState {
            client_num: 0,
            origin: [10.0, 20.0, 30.0],
            weapon: 5,
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = 100;
        ps.ammo[5] = 10;
        ps.powerups[1] = 25_000; // PW_QUAD expires at serverTime 25_000

        let mut remote_quad_player = EntityState {
            number: 2,
            e_type: ET_PLAYER,
            powerups: 1 << 1, // PW_QUAD bit set
            ..EntityState::default()
        };
        remote_quad_player.pos.tr_base = [200.0, 50.0, 30.0];

        let gs = build_gamestate_payload(
            0,
            0,
            &[
                (0, "\\mapname\\q3dm1\\g_gametype\\0"),
                (1, "\\sv_serverid\\101"),
            ],
            0,
            555,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1_000, &mut events);

        // Frame 1 at serverTime = 21_500 (3.5s left -> Quad active, dlight + shell + HUD icon).
        let snap1 = build_uncompressed_snapshot_payload(0, 21_500, &ps, &[remote_quad_player], &[]);
        assert_eq!(
            client.ingest_server_payload(2, &snap1, 1_000, &mut events),
            1
        );

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        spy.begin_frame(StereoFrame::Center);
        let summary1 = client.render_world(1_000, &[], &clip, &mut pred, &mut spy);
        let _ = spy.end_frame();

        assert_eq!(summary1.hud_powerups[1], 25_000);
        let quad_shader = client.cgame().effect_media.quad_shader;
        assert!(
            spy.entities.iter().any(|e| e.custom_shader == quad_shader),
            "MP remote player with PW_QUAD must submit powerups/quad shell pass"
        );
        let blue_lights = spy
            .lights
            .iter()
            .filter(|&&(_, intensity, rgb)| {
                (200.0..=231.0).contains(&intensity)
                    && (rgb[0] - 0.2).abs() < 1e-4
                    && (rgb[1] - 0.2).abs() < 1e-4
                    && (rgb[2] - 1.0).abs() < 1e-4
            })
            .count();
        assert_eq!(
            blue_lights, 2,
            "both local player (ps.powerups[PW_QUAD]) and remote Quad player must emit blue dlights"
        );
        let hud_quad_icon = client.cgame().hud_media.powerup_icons[1];
        assert!(
            spy.pics.contains(&hud_quad_icon),
            "MP HUD must draw icons/quad when ps.powerups[PW_QUAD] > serverTime"
        );

        // Frame 2 at serverTime = 22_500 (crosses 3s remaining -> wearoff.wav PlaySound emitted).
        let snap2 = build_uncompressed_snapshot_payload(0, 22_500, &ps, &[remote_quad_player], &[]);
        assert_eq!(
            client.ingest_server_payload(3, &snap2, 2_000, &mut events),
            1
        );
        spy.begin_frame(StereoFrame::Center);
        let _ = client.render_world(2_000, &[], &clip, &mut pred, &mut spy);
        let _ = spy.end_frame();
        assert!(
            client.cgame().last_effects.iter().any(|ef| matches!(
                ef,
                CgameEffect::PlaySound {
                    path: "sound/items/wearoff.wav",
                    ..
                }
            )),
            "MP Quad crossing 3s remaining must emit sound/items/wearoff.wav"
        );
    }
}
