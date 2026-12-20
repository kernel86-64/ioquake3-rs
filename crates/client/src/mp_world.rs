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
use std::path::{Path, PathBuf};

use ioq3_cgame::cg_draw::HudToggle;
use ioq3_cgame::cg_public::MAX_CONFIGSTRINGS;
use ioq3_cgame::cg_runtime::{
    BulletTracerConfig, CgFrameReport, CgRuntime, CgRuntimeConfig, ItemRenderMode, MarksMode,
    PredictionMode, ShadowMode,
};
use ioq3_cgame::cg_snapshot::{
    CS_MUSIC, CS_SERVERINFO, CS_SYSTEMINFO, ServerCmdEvent, parse_server_command,
};
use ioq3_cgame::cg_view::{CameraMode, DEFAULT_FOV, PmovePredictor};
use ioq3_cgame::cl_demo_rec::DemoWriteGate;
use ioq3_cgame::cl_input::{MAX_PACKET_USERCMDS, PITCH, YAW, angle_to_short};
use ioq3_cgame::cl_parse::{
    ClientMessageParser, MAX_RELIABLE_COMMANDS, ParseOutcome, ParsedVoipPacket,
};
use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::msg::{MAX_STRING_CHARS, UserCmd};
use ioq3_qcommon::paks_download::DownloadBlock;
use ioq3_qcommon::player_state::PlayerState;
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_qcommon::vm::VmError;
use ioq3_renderer::RefExport;
use ioq3_renderer::gl_state::GlApi;
use ioq3_renderer::types::StereoFrame;
use ioq3_server::sv_voip::{ClientVoipPacket, ServerVoipPacket};

use crate::audio::ClientAudio;
use crate::cgame_vm_bridge::{CgameVmFrameStats, CgameVmMode, CgameVmResources, LiveCgameVmBridge};
use crate::demo_play::{ClientDemoRecorder, DemoPlayError};
use crate::net_client::{MoveDeltaMode, NetServerEvent, NetSessionState, UdpClientSession};

/// `STAT_HEALTH` index inside `PlayerState::stats`.
const STAT_HEALTH: usize = 0;

/// `STAT_WEAPONS` owned-weapon bitmask index inside `PlayerState::stats`.
const STAT_WEAPONS: usize = 2;

/// `STAT_ARMOR` index inside `PlayerState::stats`.
const STAT_ARMOR: usize = 3;

/// `PERS_SCORE` index inside `PlayerState::persistant`.
const PERS_SCORE: usize = 0;

/// `PERS_TEAM` index inside `PlayerState::persistant`.
const PERS_TEAM: usize = 3;

/// `PERS_SPAWN_COUNT` index inside `PlayerState::persistant` (increments on every respawn).
const PERS_SPAWN_COUNT: usize = 4;

/// `TEAM_SPECTATOR` value in `PlayerState::persistant[PERS_TEAM]`.
const TEAM_SPECTATOR: i32 = 3;

/// `PM_DEAD` value in `PlayerState::pm_type`.
const PM_DEAD: i32 = 3;

/// `SNAPFLAG_NOT_ACTIVE` bit in snapshot `snap_flags` (sent before `SV_ClientEnterWorld`).
const SNAPFLAG_NOT_ACTIVE: i32 = 2;

/// `WP_GAUNTLET` weapon wire ID (infinite melee fallback weapon).
const WP_GAUNTLET: u8 = 1;

/// Maximum weapon wire slots in `PlayerState::ammo` (`MAX_WEAPONS`).
const MAX_WEAPON_SLOTS: usize = 16;

/// Interval between empty `NetChan` keepalive/gamestate-request packets while
/// `NetSessionState::Connected` (`CL_ReadyToSendPacket` sends 1 packet/sec before gamestate).
const CONNECTED_GAMESTATE_PROBE_MS: i32 = 1000;

/// Maximum millisecond drift allowed between local client clock + offset and
/// incoming snapshot `server_time` before resetting (`RESET_TIME` in `CL_AdjustTimeDelta`).
const MAX_SERVER_TIME_DRIFT_MS: i32 = 500;

/// Drift threshold above which `CL_AdjustTimeDelta` cuts the offset error in half.
const FAST_SERVER_TIME_DRIFT_MS: i32 = 100;

/// Safety margin before the latest received snapshot timestamp at which `CL_SetCGameTime`
/// marks `extrapolated_snapshot = true` so `CL_AdjustTimeDelta` nudges the buffer back.
const EXTRAPOLATE_MARGIN_MS: i32 = 5;

/// Default `cl_maxpackets` rate limit (packets per second).
const DEFAULT_MAX_PACKETS: i32 = 30;

/// Minimum clamped `cl_maxpackets` value (`CL_ReadyToSendPacket`).
const MIN_MAX_PACKETS: i32 = 15;

/// Maximum clamped `cl_maxpackets` value (`CL_ReadyToSendPacket`).
const MAX_MAX_PACKETS: i32 = 125;

/// Default `cl_packetdup` redundant command packet count.
const DEFAULT_PACKET_DUP: i32 = 1;

/// Maximum clamped `cl_packetdup` value (`CL_WritePacket`).
const MAX_PACKET_DUP: i32 = 5;

/// Maximum magnitude of `cl_timeNudge` in milliseconds (`CL_SetCGameTime`).
const MAX_TIME_NUDGE_MS: i32 = 30;

/// Maximum single-frame pitch change in degrees (`CL_CreateCmd`).
const MAX_PITCH_STEP_DEG: f32 = 90.0;

/// Default `pmove_msec` value when `pmove_fixed` is enabled.
const DEFAULT_PMOVE_MSEC: i32 = 8;

/// Minimum physics `UserCmd` interval in milliseconds (`8 ms` = 125 Hz, Q3A's golden physics
/// step). Decoupling `UserCmd` emission to `8 ms` while rendering & mouse look run at full
/// display FPS (144–1000 FPS) preserves authentic Q3A gravity/bhop physics on `pmove_fixed 0`
/// internet servers and prevents `MAX_PACKET_USERCMDS` (32) packet overflow.
const USERCMD_PHYSICS_MSEC: i32 = 8;

/// Transient button bits latched across skipped sub-8ms display frames so brief taps are
/// never lost between 125 Hz physics `UserCmd` ticks (`BUTTON_ATTACK | BUTTON_USE_HOLDABLE | BUTTON_GESTURE`).
const LATCHABLE_BUTTONS: i32 = 1 | 4 | 8;

/// Edge-input latch carrying brief button/jump/weapon taps across sub-8ms display frames.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct PendingCmdLatch {
    buttons: i32,
    jump_rising_edge: bool,
    prev_raw_up_move: i8,
    weapon: u8,
}

/// Maximum number of recent outgoing packet command watermarks retained for `cl_packetdup`.
const OUT_PACKET_HISTORY: usize = 128;

/// Extended local `UserCmd` ring-buffer capacity for client-side prediction at up to 1000 FPS.
/// Outgoing UDP packets still respect the wire limit [`MAX_PACKET_USERCMDS`] (32).
const LOCAL_CMD_HISTORY_CAP: usize = 512;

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

/// Relative weapon-cycle direction for multiplayer authoritative weapon switching.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MpWeaponCycleDir {
    /// Switch to the next owned weapon (`weapnext`).
    Next,
    /// Switch to the previous owned weapon (`weapprev`).
    Prev,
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
    /// Player death or frag obituary notification line (`EV_OBITUARY`).
    Obituary(String),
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

/// Whether vertical mouse movement pitches the camera (`cl_freelook`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum MpFreelook {
    /// Mouse Y adjusts camera pitch (`cl_freelook 1`).
    #[default]
    Enabled,
    /// Mouse Y does not pitch the camera (`cl_freelook 0`).
    Disabled,
}

/// Whether the local player is currently holding `+zoom` (`CG_ZoomDown_f` / `CG_ZoomUp_f`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum MpZoomState {
    /// Normal unzoomed field of view (`-zoom`).
    #[default]
    Normal,
    /// Zoomed in toward `cg_zoomfov` (`+zoom`).
    Zoomed,
}

/// Live networking and prediction cvar snapshot synchronized into [`MpWorldClient`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MpNetCvars {
    pub(crate) max_packets: i32,
    pub(crate) packet_dup: i32,
    pub(crate) time_nudge_ms: i32,
    pub(crate) error_decay_ms: i32,
    pub(crate) prediction_mode: PredictionMode,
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

/// Tracks whether at least one active (non-`SNAPFLAG_NOT_ACTIVE`) snapshot has been received
/// after `SVC_GAMESTATE` (`CL_FirstSnapshot`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ActiveSnapshotState {
    #[default]
    AwaitingFirstActive,
    ReceivedActive,
}

/// Live multiplayer client bridging UDP network packets, message parsing, and 3D/2D cgame
/// rendering over [`RefExport`].
#[derive(Debug)]
pub(crate) struct MpWorldClient {
    session: UdpClientSession,
    parser: ClientMessageParser,
    cgame: CgRuntime,
    cgame_vm: Option<LiveCgameVmBridge>,
    config: MpWorldConfig,
    current_map: Option<String>,
    current_music: Option<String>,
    server_id: i32,
    server_time_delta: Option<i32>,
    server_time: i32,
    old_server_time: i32,
    latest_server_time: Option<i32>,
    new_snapshots: bool,
    extrapolated_snapshot: bool,
    last_clock_advance_ms: Option<i32>,
    last_frame_dt_ms: i32,
    latest_valid_snap_message_num: Option<i32>,
    active_snapshot_state: ActiveSnapshotState,
    selected_wp_id: u8,
    last_spawn_count: Option<i32>,
    time_nudge_ms: i32,
    max_packets: i32,
    packet_dup: i32,
    pmove_fixed: i32,
    pmove_msec: i32,
    /// Client-owned local view angles `[PITCH, YAW, ROLL]` in degrees (`cl.viewangles`).
    /// Updated immediately every display frame from mouse input and never overwritten by
    /// 20 Hz server snapshots (`ps.delta_angles` handles teleports and respawns).
    viewangles: [f32; 3],
    /// Edge-input latch for sub-8ms display frames between 125 Hz physics `UserCmd` ticks.
    pending_latch: PendingCmdLatch,
    /// Monotonically increasing usercmd sequence counter (`cl.cmdNumber`).
    cmd_number: i32,
    /// Chronological `CMD_BACKUP` (64) ring buffer of local `UserCmd`s (`cl.cmds`).
    cmd_history: Vec<UserCmd>,
    /// Sequence numbers parallel to `cmd_history`.
    cmd_history_nums: Vec<i32>,
    /// `p_cmdNumber` recorded for each transmitted outgoing packet (`cl.outPackets`).
    out_packet_cmd_numbers: VecDeque<i32>,
    /// Local millisecond timestamp of the most recent active outgoing move packet.
    last_usercmd_packet_ms: Option<i32>,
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
    pending_voip_packets: Vec<ServerVoipPacket>,
    demo_recorder: Option<ClientDemoRecorder>,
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
            cgame_vm: None,
            config,
            current_map: initial_map,
            current_music: None,
            server_id: initial_server_id,
            server_time_delta: None,
            server_time: 0,
            old_server_time: 0,
            latest_server_time: None,
            new_snapshots: false,
            extrapolated_snapshot: false,
            last_clock_advance_ms: None,
            last_frame_dt_ms: 8,
            latest_valid_snap_message_num: None,
            active_snapshot_state: ActiveSnapshotState::AwaitingFirstActive,
            selected_wp_id: 0,
            last_spawn_count: None,
            time_nudge_ms: 0,
            max_packets: DEFAULT_MAX_PACKETS,
            packet_dup: DEFAULT_PACKET_DUP,
            pmove_fixed: 0,
            pmove_msec: DEFAULT_PMOVE_MSEC,
            viewangles: [0.0; 3],
            pending_latch: PendingCmdLatch::default(),
            cmd_number: 0,
            cmd_history: Vec::with_capacity(LOCAL_CMD_HISTORY_CAP),
            cmd_history_nums: Vec::with_capacity(LOCAL_CMD_HISTORY_CAP),
            out_packet_cmd_numbers: VecDeque::with_capacity(OUT_PACKET_HISTORY),
            last_usercmd_packet_ms: None,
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
            pending_voip_packets: Vec::new(),
            demo_recorder: None,
        }
    }

    /// Synchronize live networking and prediction cvars (`cl_maxpackets`, `cl_packetdup`,
    /// `cl_timeNudge`, `cg_errordecay`, `cg_nopredict`).
    pub(crate) fn set_net_cvars(&mut self, cvars: MpNetCvars) {
        self.max_packets = cvars.max_packets.clamp(MIN_MAX_PACKETS, MAX_MAX_PACKETS);
        self.packet_dup = cvars.packet_dup.clamp(0, MAX_PACKET_DUP);
        self.time_nudge_ms = cvars
            .time_nudge_ms
            .clamp(-MAX_TIME_NUDGE_MS, MAX_TIME_NUDGE_MS);
        self.cgame.set_error_decay_ms(cvars.error_decay_ms);
        self.cgame.set_prediction_mode(cvars.prediction_mode);
    }

    /// Toggle 2D simple-item sprites (`cg_simpleItems`) on the embedded `CgRuntime`.
    pub(crate) const fn set_simple_items(&mut self, mode: ItemRenderMode) {
        self.cgame.set_simple_items(mode);
    }

    /// Toggle persistent world impact decals (`cg_marks`) on the embedded `CgRuntime`.
    pub(crate) const fn set_marks_mode(&mut self, mode: MarksMode) {
        self.cgame.set_marks_mode(mode);
    }

    /// Set the player and entity shadow rendering mode (`cg_shadows`) on the embedded `CgRuntime`.
    pub(crate) const fn set_shadow_mode(&mut self, mode: ShadowMode) {
        self.cgame.set_shadow_mode(mode);
    }

    /// Update live Machinegun bullet tracer cvars (`cg_tracerChance`, `cg_tracerWidth`,
    /// `cg_tracerLength`) on the embedded `CgRuntime`.
    pub(crate) fn set_tracer_config(&mut self, chance: f32, width: f32, length: f32) {
        self.cgame.set_tracer_config(BulletTracerConfig {
            chance,
            width,
            length,
        });
    }

    /// Update client-owned local view angles (`cl.viewangles`) immediately from relative mouse
    /// deltas (`CL_MouseMove` + `CL_CreateCmd`).
    ///
    /// Unlike offline single-player mode, raw `cl.viewangles[PITCH]` is NOT clamped to
    /// `[-89, 89]` here because the server/client `PM_UpdateViewAngles` adds `ps.delta_angles`
    /// and performs the authoritative `[-16000, 16000]` short-angle clamp without deadzones.
    pub(crate) fn apply_mouse_look(
        &mut self,
        dx: i32,
        dy: i32,
        sensitivity: f32,
        m_yaw: f32,
        m_pitch: f32,
        freelook: MpFreelook,
    ) {
        let zoom_scale = self.cgame.view.zoom_sensitivity;
        let mx = i32_to_f32(dx) * sensitivity * zoom_scale;
        let my = i32_to_f32(dy) * sensitivity * zoom_scale;

        self.viewangles[YAW] = wrap_angle_360(self.viewangles[YAW] - m_yaw * mx);

        if freelook == MpFreelook::Enabled {
            let old_pitch = self.viewangles[PITCH];
            let delta_pitch = (m_pitch * my).clamp(-MAX_PITCH_STEP_DEG, MAX_PITCH_STEP_DEG);
            self.viewangles[PITCH] = wrap_angle_signed_180(old_pitch + delta_pitch);
        }
        self.cgame
            .set_live_view_angles(Some(self.viewangles_shorts()));
    }

    /// Apply angular look deltas in degrees (e.g., from gamepad right stick), respecting zoom
    /// sensitivity scaling and `cl_freelook`.
    pub(crate) fn apply_view_angle_delta(
        &mut self,
        yaw_delta_deg: f32,
        pitch_delta_deg: f32,
        freelook: MpFreelook,
    ) {
        let zoom_scale = self.cgame.view.zoom_sensitivity;
        self.viewangles[YAW] = wrap_angle_360(self.viewangles[YAW] + yaw_delta_deg * zoom_scale);
        if freelook == MpFreelook::Enabled {
            let delta_pitch =
                (pitch_delta_deg * zoom_scale).clamp(-MAX_PITCH_STEP_DEG, MAX_PITCH_STEP_DEG);
            self.viewangles[PITCH] = wrap_angle_signed_180(self.viewangles[PITCH] + delta_pitch);
        }
        self.cgame
            .set_live_view_angles(Some(self.viewangles_shorts()));
    }

    /// Current client-owned local view angles `[PITCH, YAW, ROLL]` in degrees (`cl.viewangles`).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn viewangles(&self) -> [f32; 3] {
        self.viewangles
    }

    /// Encode current `cl.viewangles` into 16-bit Quake III `UserCmd::angles` (`CL_FinishMove`).
    #[must_use]
    pub(crate) fn viewangles_shorts(&self) -> [i32; 3] {
        [
            angle_to_short(self.viewangles[0]),
            angle_to_short(self.viewangles[1]),
            angle_to_short(self.viewangles[2]),
        ]
    }

    /// Server-advertised `(pmove_fixed, pmove_msec)` parameters from `CS_SYSTEMINFO`.
    #[must_use]
    pub(crate) const fn pmove_params(&self) -> (i32, i32) {
        (self.pmove_fixed, self.pmove_msec)
    }

    /// Chronological slice of local `UserCmd`s retained in the `CMD_BACKUP` (64) ring buffer.
    #[must_use]
    pub(crate) fn usercmd_history(&self) -> &[UserCmd] {
        &self.cmd_history
    }

    /// Current client view of server time in milliseconds (`cl.serverTime`), without mutating
    /// clock-drift state.
    #[must_use]
    pub(crate) fn current_server_time_ms(&self, now_ms: i32) -> i32 {
        if self.server_time_delta.is_some() && self.last_clock_advance_ms.is_some() {
            self.server_time
        } else {
            self.effective_render_time_ms(now_ms)
        }
    }

    /// Stamp `cmd.server_time` in the server's clock domain (`cl.serverTime`) and append it
    /// to the `CMD_BACKUP` ring buffer at a clean `<= 125 Hz` (`>= 8 ms`) physics cadence
    /// while updating live camera viewangles on every display frame (144–1000 FPS).
    pub(crate) fn push_local_usercmd(&mut self, mut cmd: UserCmd, now_ms: i32) -> UserCmd {
        let cmd_time = self.ensure_server_time_for_frame(now_ms);
        if cmd.weapon == 0 && self.selected_wp_id > 0 {
            cmd.weapon = self.selected_wp_id;
        }
        self.cgame.set_live_view_angles(Some(cmd.angles));

        let is_jump_rising = cmd.up_move > 0 && self.pending_latch.prev_raw_up_move <= 0;
        self.pending_latch.prev_raw_up_move = cmd.up_move;

        if let Some(&last_cmd) = self.cmd_history.last() {
            let elapsed = cmd_time.wrapping_sub(last_cmd.server_time);
            let high_fps_decouple = self.last_frame_dt_ms < USERCMD_PHYSICS_MSEC;
            if elapsed == 0 || (high_fps_decouple && (0..USERCMD_PHYSICS_MSEC).contains(&elapsed)) {
                // Sub-125 Hz display frame (144..1000 FPS) or stalled clock: latch transient edge
                // inputs so brief taps are delivered cleanly on the next 8 ms tick without
                // corrupting `pmove_fixed 0` server physics or overflowing `MAX_PACKET_USERCMDS` (32).
                self.pending_latch.buttons |= cmd.buttons & LATCHABLE_BUTTONS;
                if is_jump_rising {
                    self.pending_latch.jump_rising_edge = true;
                }
                if cmd.weapon != 0 {
                    self.pending_latch.weapon = cmd.weapon;
                }
                cmd.server_time = cmd_time;
                return cmd;
            }

            cmd.buttons |= self.pending_latch.buttons;
            if self.pending_latch.jump_rising_edge && cmd.up_move <= 0 {
                cmd.up_move = 127;
            }
            if cmd.weapon == 0 && self.pending_latch.weapon != 0 {
                cmd.weapon = self.pending_latch.weapon;
            }
            self.pending_latch.buttons = 0;
            self.pending_latch.jump_rising_edge = false;
            self.pending_latch.weapon = 0;

            // At >125 FPS (`last_frame_dt_ms < 8`, e.g. 144/165/240/333/500/1000 FPS), lock
            // `cmd.server_time` onto an exact 8 ms grid (`last + 8`) so non-divisors like 144 FPS
            // (7ms) or 165 FPS (6ms) emit pure `msec = 8` commands without 14ms/12ms aliasing.
            cmd.server_time = if (USERCMD_PHYSICS_MSEC..USERCMD_PHYSICS_MSEC * 4).contains(&elapsed)
                && self.last_frame_dt_ms < USERCMD_PHYSICS_MSEC
            {
                last_cmd.server_time.wrapping_add(USERCMD_PHYSICS_MSEC)
            } else {
                cmd_time
            };
        } else {
            self.pending_latch.buttons = 0;
            self.pending_latch.jump_rising_edge = false;
            self.pending_latch.weapon = 0;
            cmd.server_time = cmd_time;
        }

        self.cmd_number = self.cmd_number.wrapping_add(1);
        if self.cmd_history.len() >= LOCAL_CMD_HISTORY_CAP {
            let _ = self.cmd_history.remove(0);
            let _ = self.cmd_history_nums.remove(0);
        }
        self.cmd_history.push(cmd);
        self.cmd_history_nums.push(self.cmd_number);
        cmd
    }

    /// Poll incoming UDP packets at `now_ms`, track handshake attempt progress, ingest
    /// gamestates/snapshots/commands, and advance the monotonic server clock (`CL_SetCGameTime`
    /// + `CL_AdjustTimeDelta`) without transmitting an outgoing move packet yet.
    pub(crate) fn poll_incoming(&mut self, now_ms: i32) -> MpPollOutcome {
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
        if !disconnected {
            let _ = self.advance_server_time(now_ms);
            self.drain_cgame_obituary_events(&mut events);
        }

        MpPollOutcome {
            snapshots_received,
            events,
            gamestate_ready: self.pending_gamestate.take(),
            download_blocks: std::mem::take(&mut self.pending_download_blocks),
            disconnected,
        }
    }

    /// Transmit queued reliable commands and accumulated `UserCmd`s from the `CMD_BACKUP`
    /// ring buffer, honoring `cl_maxpackets` rate pacing and `cl_packetdup` redundancy
    /// (`CL_ReadyToSendPacket` + `CL_WritePacket`).
    pub(crate) fn flush_outgoing_packet(&mut self, now_ms: i32) {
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
        let urgent_send = reliable_retransmit_due
            || self.active_packet_state == ActivePacketState::AwaitingInitialAck
            || self.snapshot_sync == SnapshotSyncMode::NeedsFullSnapshot;

        let is_loopback = self.session.remote_addr().ip().is_loopback();
        let last_sent_cmd_num = self.out_packet_cmd_numbers.back().copied().unwrap_or(0);
        let unsent_cmds =
            usize::try_from(self.cmd_number.wrapping_sub(last_sent_cmd_num).max(0)).unwrap_or(0);
        let min_interval_ms = 1000 / self.max_packets.clamp(MIN_MAX_PACKETS, MAX_MAX_PACKETS);
        let rate_ready = is_loopback
            || unsent_cmds >= MAX_PACKET_USERCMDS
            || self
                .last_usercmd_packet_ms
                .is_none_or(|prev| now_ms.wrapping_sub(prev) >= min_interval_ms);

        if !urgent_send && !rate_ready {
            return;
        }

        let batch = self.collect_outgoing_usercmds();
        let has_new_cmd = unsent_cmds > 0;
        let should_send = urgent_send || has_new_cmd || msg_ack != self.last_acked_sequence;
        if !should_send {
            return;
        }

        if self.send_active_packet_payload(now_ms, msg_ack, &batch) {
            self.last_usercmd_packet_ms = Some(now_ms);
            if self.out_packet_cmd_numbers.len() >= OUT_PACKET_HISTORY {
                let _ = self.out_packet_cmd_numbers.pop_front();
            }
            self.out_packet_cmd_numbers.push_back(self.cmd_number);
        }
    }

    /// Render the active multiplayer 3D scene and 2D HUD using the client's internal
    /// `CMD_BACKUP` (64) `UserCmd` ring buffer for smooth full-FPS prediction.
    pub(crate) fn render_world_predicted<R: RefExport, P: PmovePredictor>(
        &mut self,
        now_ms: i32,
        clip: &ClipMap,
        predictor: &mut P,
        renderer: &mut R,
    ) -> MpFrameSummary {
        let render_time_ms = self.ensure_server_time_for_frame(now_ms);
        let frame_report = self.cgame.draw_active_frame(
            render_time_ms,
            &self.cmd_history,
            Some(clip),
            predictor,
            renderer,
        );
        self.last_frame_report = Some(frame_report);
        let mut events = Vec::new();
        self.drain_cgame_obituary_events(&mut events);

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
            events,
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

    /// Synchronize `+zoom` / `-zoom` state and `cg_zoomfov` into the embedded
    /// [`CgRuntime`] (`CG_ZoomDown_f` / `CG_ZoomUp_f`).
    ///
    /// Transitions smoothly over `ZOOM_TIME` (150 ms) in the synchronized server clock domain
    /// when `state` changes, without resetting the transition timer on held frames.
    pub(crate) fn set_zoom(&mut self, state: MpZoomState, zoom_fov: f32, now_ms: i32) {
        if zoom_fov.is_finite() && zoom_fov > 0.0 {
            self.cgame.view_config.zoom_fov = zoom_fov.clamp(1.0, 160.0);
        }
        let zoom_time_ms = self.ensure_server_time_for_frame(now_ms);
        let mut zoom = self.cgame.view_config.zoom_state;
        match state {
            MpZoomState::Zoomed => zoom.zoom_down(zoom_time_ms),
            MpZoomState::Normal => zoom.zoom_up(zoom_time_ms),
        }
        self.cgame.set_zoom_state(zoom);
    }

    /// Poll incoming UDP packets at `now_ms`, track handshake attempt progress,
    /// ingest gamestates/snapshots/commands, and transmit active client packets
    /// without invoking 3D scene rendering.
    pub(crate) fn poll_network(&mut self, now_ms: i32, usercmds: &[UserCmd]) -> MpPollOutcome {
        let outcome = self.poll_incoming(now_ms);
        if !outcome.disconnected {
            self.transmit_active_packet(now_ms, usercmds);
        }
        outcome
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
        let render_time_ms = self.ensure_server_time_for_frame(now_ms);
        let effective_cmds = if usercmds.is_empty() && !self.cmd_history.is_empty() {
            self.cmd_history.as_slice()
        } else {
            usercmds
        };
        let frame_report = self.cgame.draw_active_frame(
            render_time_ms,
            effective_cmds,
            Some(clip),
            predictor,
            renderer,
        );
        self.last_frame_report = Some(frame_report);
        let mut events = Vec::new();
        self.drain_cgame_obituary_events(&mut events);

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
            events,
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
        let mut combined_events = poll.events;
        combined_events.extend(summary.events);
        summary.events = combined_events;
        summary
    }

    /// Whether the session has received `SVC_GAMESTATE` and at least one active live snapshot
    /// (without `SNAPFLAG_NOT_ACTIVE`, matching `CL_FirstSnapshot`) so it is ready to render
    /// the multiplayer 3D world.
    #[must_use]
    pub(crate) const fn is_ready_to_render_world(&self) -> bool {
        matches!(self.session.state(), NetSessionState::Active)
            && matches!(
                self.active_snapshot_state,
                ActiveSnapshotState::ReceivedActive
            )
    }

    /// Read-only view of the client's synchronized server clock (`cl.serverTime = now_ms + serverTimeDelta`).
    #[must_use]
    pub(crate) fn server_time_ms(&self, now_ms: i32) -> i32 {
        let raw = self.effective_render_time_ms(now_ms);
        if self.server_time_delta.is_some()
            && self.last_clock_advance_ms.is_some()
            && raw.wrapping_sub(self.server_time) < 0
        {
            return self.server_time;
        }
        raw
    }

    /// Advance and return the client's monotonic server-synchronized `UserCmd` timestamp
    /// (`CL_SetCGameTime` / `cl.serverTime`), also tracking snapshot extrapolation.
    pub(crate) fn next_cmd_server_time_ms(&mut self, now_ms: i32) -> i32 {
        self.ensure_server_time_for_frame(now_ms)
    }

    /// Borrow the freshest authoritative server [`PlayerState`] from the latest parsed
    /// snapshot (falling back to cgame snapshot / predicted state when no parsed snapshot exists).
    #[must_use]
    pub(crate) fn current_player_state(&self) -> Option<&PlayerState> {
        self.parser
            .latest_snapshot()
            .map(|snap| &snap.ps)
            .or_else(|| self.cgame.snapshots.snap.as_ref().map(|snap| &snap.ps))
            .or(self.cgame.last_predicted_ps.as_ref())
    }

    /// Returns `true` when the server reports the local player is dead (`PM_DEAD` or `health <= 0`)
    /// and not spectating (`TEAM_SPECTATOR`).
    #[must_use]
    pub(crate) fn is_local_player_dead(&self) -> bool {
        let Some(ps) = self.current_player_state() else {
            return false;
        };
        if ps.persistant[PERS_TEAM] == TEAM_SPECTATOR {
            return false;
        }
        ps.pm_type == PM_DEAD || ps.stats[STAT_HEALTH] <= 0
    }

    /// Display name of the player who most recently fragged the local client (`cg.killerName`).
    #[must_use]
    pub(crate) fn killer_name(&self) -> Option<&str> {
        self.cgame.killer_name.as_deref()
    }

    fn drain_cgame_obituary_events(&mut self, events: &mut Vec<MpFrameEvent>) {
        for line in self.cgame.drain_obituary_lines() {
            events.push(MpFrameEvent::Obituary(line));
        }
    }

    /// Returns `true` when the local player is currently on `TEAM_SPECTATOR`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_local_player_spectator(&self) -> bool {
        self.current_player_state()
            .is_some_and(|ps| ps.persistant[PERS_TEAM] == TEAM_SPECTATOR)
    }

    /// Currently selected Quake III wire weapon ID (`cl.cgameUserCmdValue`, `WP_*`).
    #[must_use]
    pub(crate) const fn selected_wp_id(&self) -> u8 {
        self.selected_wp_id
    }

    /// Request switching to a specific Quake III wire weapon ID (`WP_GAUNTLET..=WP_BFG`)
    /// if owned in the server's authoritative `ps.stats[STAT_WEAPONS]` with non-zero ammo.
    pub(crate) fn select_wp_id(&mut self, wp_id: u8, now_ms: i32) -> bool {
        let wp_usize = usize::from(wp_id);
        if wp_id == 0 || wp_usize >= MAX_WEAPON_SLOTS {
            return false;
        }
        if let Some(ps) = self.current_player_state() {
            let owned = ps.stats[STAT_WEAPONS];
            if owned != 0 && (owned & (1_i32 << wp_id)) == 0 {
                return false;
            }
            let ammo = ps.ammo.get(wp_usize).copied().unwrap_or(0);
            if wp_id != WP_GAUNTLET && ammo == 0 {
                return false;
            }
        }
        self.selected_wp_id = wp_id;
        let render_time = self.effective_render_time_ms(now_ms);
        self.cgame.select_weapon(wp_usize, render_time);
        true
    }

    /// Cycle through owned weapons with available ammo in `ps.stats[STAT_WEAPONS]` (`weapnext`/`weapprev`).
    pub(crate) fn cycle_owned_wp_id(&mut self, dir: MpWeaponCycleDir, now_ms: i32) -> u8 {
        let Some(ps) = self.current_player_state().copied() else {
            return self.selected_wp_id;
        };
        let owned = ps.stats[STAT_WEAPONS];
        let start =
            if self.selected_wp_id > 0 && usize::from(self.selected_wp_id) < MAX_WEAPON_SLOTS {
                usize::from(self.selected_wp_id)
            } else {
                usize::from(WP_GAUNTLET)
            };
        for step in 1..MAX_WEAPON_SLOTS {
            let candidate = match dir {
                MpWeaponCycleDir::Next => ((start - 1 + step) % (MAX_WEAPON_SLOTS - 1)) + 1,
                MpWeaponCycleDir::Prev => {
                    ((start - 1 + (MAX_WEAPON_SLOTS - 1) - (step % (MAX_WEAPON_SLOTS - 1)))
                        % (MAX_WEAPON_SLOTS - 1))
                        + 1
                }
            };
            let bit = 1_i32 << candidate;
            let ammo = ps.ammo.get(candidate).copied().unwrap_or(0);
            if (owned & bit) != 0 && (candidate == usize::from(WP_GAUNTLET) || ammo != 0) {
                let candidate_u8 = u8::try_from(candidate).unwrap_or(WP_GAUNTLET);
                self.selected_wp_id = candidate_u8;
                let render_time = self.effective_render_time_ms(now_ms);
                self.cgame.select_weapon(candidate, render_time);
                return candidate_u8;
            }
        }
        self.selected_wp_id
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
    /// finalize any active `.dm_68`/`.dm_71` demo recording, shut down the cgame runtime,
    /// and clear pending multiplayer state.
    pub(crate) fn disconnect(&mut self) {
        self.cgame_vm = None;
        if let Some(recorder) = self.demo_recorder.take() {
            let _ = recorder.stop();
        }
        self.session.disconnect();
        self.clear_session_runtime_state();
        self.cgame.shutdown();
    }

    /// Start live `.dm_68`/`.dm_71` demo recording into `demos_dir` (`CL_Record_f`).
    ///
    /// Synthesizes an initial `SVC_GAMESTATE` packet from live configstrings and entity
    /// baselines, arms `DemoWriteGate::WaitingForNonDelta`, and immediately requests an
    /// uncompressed snapshot (`CLC_MOVENODELTA`) from the server so playback starts cleanly.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Parse`] if already recording, not in an active level, or
    /// `requested_name` is invalid, or [`DemoPlayError::Io`] on filesystem failure.
    pub(crate) fn start_demo_recording(
        &mut self,
        demos_dir: &Path,
        requested_name: Option<&str>,
    ) -> Result<PathBuf, DemoPlayError> {
        if self.demo_recorder.is_some() {
            return Err(DemoPlayError::Parse("Already recording a demo.".to_owned()));
        }
        if self.session.state() != NetSessionState::Active || !self.is_ready_to_render_world() {
            return Err(DemoPlayError::Parse(
                "You must be in a level to record.".to_owned(),
            ));
        }

        let protocol = self.session.protocol();
        let trimmed = requested_name.map(str::trim).filter(|s| !s.is_empty());
        let mut recorder = match trimmed {
            None => {
                ClientDemoRecorder::start_with_protocol(demos_dir, Some(demos_dir), None, protocol)?
            }
            Some(raw_name) => {
                if raw_name.contains("..")
                    || raw_name.contains('/')
                    || raw_name.contains('\\')
                    || raw_name.contains('\0')
                {
                    return Err(DemoPlayError::Parse(format!(
                        "invalid demo name: {raw_name:?}"
                    )));
                }
                let target = demos_dir.join(raw_name);
                ClientDemoRecorder::start_with_protocol(&target, None, None, protocol)?
            }
        };

        let configstrings: Vec<(usize, &str)> = (0..MAX_CONFIGSTRINGS)
            .filter_map(|index| {
                let value = self.cgame.configstrings.get(index)?;
                (!value.is_empty()).then_some((index, value))
            })
            .collect();
        let baselines: Vec<EntityState> = self
            .parser
            .entity_baselines
            .iter()
            .copied()
            .filter(|ent| ent.number != 0)
            .collect();

        recorder.record_synthetic_gamestate(
            self.session.incoming_sequence(),
            self.reliable_sequence,
            self.parser.server_command_sequence,
            &configstrings,
            &baselines,
            self.parser.client_num,
            self.parser.checksum_feed,
        )?;

        let out_path = recorder.output_path().to_path_buf();
        self.demo_recorder = Some(recorder);
        // Request an immediate full non-delta snapshot (`CLC_MOVENODELTA`) to unlock
        // `DemoWriteGate::WaitingForNonDelta` on the very next server snapshot.
        self.snapshot_sync = SnapshotSyncMode::NeedsFullSnapshot;
        Ok(out_path)
    }

    /// Finalize and flush the active demo recording with the `(-1, -1)` EOF trailer
    /// (`CL_StopRecord_f`), returning `Ok(Some((path, packets_written)))` or `Ok(None)` if idle.
    ///
    /// # Errors
    ///
    /// Returns [`DemoPlayError::Io`] if writing or flushing the file fails.
    pub(crate) fn stop_demo_recording(
        &mut self,
    ) -> Result<Option<(PathBuf, usize)>, DemoPlayError> {
        let Some(recorder) = self.demo_recorder.take() else {
            return Ok(None);
        };
        let result = recorder.stop()?;
        Ok(Some(result))
    }

    /// Return `(demo_filename, bytes_written)` while live recording is active (`SCR_DrawDemoRecording`).
    #[must_use]
    pub(crate) fn demo_recording_status(&self) -> Option<(&str, usize)> {
        let rec = self.demo_recorder.as_ref()?;
        Some((rec.demo_name(), rec.bytes_written()))
    }

    /// Queue a Protocol 71 `CLC_VOIP_OPUS` packet for outbound transmission on the next netchan tick.
    pub(crate) fn queue_outgoing_voip(&mut self, packet: ClientVoipPacket) {
        self.session.queue_voip_packet(packet);
    }

    /// Drain incoming `SVC_VOIP_OPUS` packets received since the last call.
    pub(crate) fn drain_incoming_voip_packets(&mut self) -> Vec<ServerVoipPacket> {
        std::mem::take(&mut self.pending_voip_packets)
    }

    /// Return the server's advertised `sv_voipProtocol` from `CS_SYSTEMINFO` (e.g. `"opus"`).
    #[must_use]
    pub(crate) fn sv_voip_protocol(&self) -> String {
        self.cgame
            .configstrings
            .get(CS_SYSTEMINFO)
            .and_then(|sysinfo| extract_info_key(sysinfo, b"sv_voipProtocol"))
            .unwrap_or_default()
    }

    /// Return the local client slot number received in `SVC_GAMESTATE` (`clc.clientNum`).
    #[must_use]
    pub(crate) fn local_client_num(&self) -> Option<u16> {
        u16::try_from(self.parser.client_num).ok()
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

    /// Whether a live `vm/cgame.qvm` bridge is active for this session.
    #[must_use]
    pub(crate) const fn has_cgame_vm(&self) -> bool {
        self.cgame_vm.is_some()
    }

    /// Initialize or disable the optional `vm/cgame.qvm` bridge according to `cl_vm_cgame`
    /// and `fs_game`, leaving native [`CgRuntime`] untouched when inactive.
    pub(crate) fn maybe_init_cgame_vm<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
    ) -> Result<bool, String> {
        let mode = CgameVmMode::from_cvar_int(res.console.cvar_int("cl_vm_cgame"));
        let fs_game = res.console.cvar_string("fs_game");
        if !mode.should_use_qvm(&fs_game, res.paks) {
            self.shutdown_cgame_vm(res);
            return Ok(false);
        }
        self.shutdown_cgame_vm(res);
        let mut bridge = LiveCgameVmBridge::from_mod_or_pak_set(&fs_game, res.paks)
            .map_err(|err| err.to_string())?;
        bridge.sync_from_parser(&self.parser);
        bridge.sync_user_cmds(&self.cmd_history, &self.cmd_history_nums);
        bridge
            .init(
                res,
                self.parser.server_message_sequence,
                self.parser.server_command_sequence,
                self.parser.client_num,
            )
            .map_err(|err| format!("CG_INIT trapped: {err}"))?;
        for cmd in bridge.drain_client_commands() {
            self.send_reliable_command(&cmd);
        }
        for cmd in bridge.drain_console_commands() {
            res.console.exec_ui_command(&cmd);
        }
        self.cgame_vm = Some(bridge);
        Ok(true)
    }

    /// Render the active frame via `vm/cgame.qvm` when enabled, flushing audio and commands.
    pub(crate) fn render_world_cgame_vm<G: GlApi>(
        &mut self,
        now_ms: i32,
        stereo_frame: StereoFrame,
        res: &mut CgameVmResources<'_, G>,
        audio: &mut ClientAudio,
    ) -> Result<Option<CgameVmFrameStats>, VmError> {
        if self.cgame_vm.is_none() {
            return Ok(None);
        }
        let render_time_ms = self.ensure_server_time_for_frame(now_ms);
        let Some(bridge) = self.cgame_vm.as_mut() else {
            return Ok(None);
        };
        bridge.set_time_ms(now_ms);
        bridge.sync_from_parser(&self.parser);
        bridge.sync_user_cmds(&self.cmd_history, &self.cmd_history_nums);
        let stats = bridge.draw_active_frame(res, render_time_ms, stereo_frame)?;
        let _ = bridge.flush_sounds(audio, res.paks);
        let selected_wp = bridge.selected_weapon();
        let client_cmds = bridge.drain_client_commands();
        let console_cmds = bridge.drain_console_commands();
        if let Ok(wp_u8) = u8::try_from(selected_wp)
            && wp_u8 > 0
        {
            self.selected_wp_id = wp_u8;
        }
        for cmd in client_cmds {
            self.send_reliable_command(&cmd);
        }
        for cmd in console_cmds {
            res.console.exec_ui_command(&cmd);
        }
        Ok(Some(stats))
    }

    /// Forward a console command to `vm/cgame.qvm` (`CG_CONSOLE_COMMAND`) if active and registered.
    pub(crate) fn cgame_vm_console_command<G: GlApi>(
        &mut self,
        res: &mut CgameVmResources<'_, G>,
        command_line: &str,
    ) -> Result<bool, VmError> {
        let Some(bridge) = self.cgame_vm.as_mut() else {
            return Ok(false);
        };
        let first_tok = command_line.split_whitespace().next().unwrap_or("");
        if first_tok.is_empty() || !bridge.handles_console_command(first_tok) {
            return Ok(false);
        }
        let handled = bridge.console_command(res, command_line)?;
        let client_cmds = bridge.drain_client_commands();
        let console_cmds = bridge.drain_console_commands();
        for cmd in client_cmds {
            self.send_reliable_command(&cmd);
        }
        for cmd in console_cmds {
            res.console.exec_ui_command(&cmd);
        }
        Ok(handled)
    }

    /// Shut down and drop any active `vm/cgame.qvm` bridge (`CG_SHUTDOWN`).
    pub(crate) fn shutdown_cgame_vm<G: GlApi>(&mut self, res: &mut CgameVmResources<'_, G>) {
        if let Some(mut bridge) = self.cgame_vm.take() {
            let _ = bridge.shutdown(res);
        }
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
        self.record_incoming_demo_packet(server_message_sequence, raw_payload, &outcome);

        if outcome.received_gamestate {
            self.cgame.ingest_gamestate(&self.parser.game_state);
            self.session.set_checksum_feed(self.parser.checksum_feed);
            self.server_time_delta = None;
            self.server_time = 0;
            self.old_server_time = 0;
            self.latest_server_time = None;
            self.new_snapshots = false;
            self.extrapolated_snapshot = false;
            self.last_clock_advance_ms = None;
            self.latest_valid_snap_message_num = None;
            self.active_snapshot_state = ActiveSnapshotState::AwaitingFirstActive;
            self.selected_wp_id = 0;
            self.last_spawn_count = None;
            self.cmd_history.clear();
            self.cmd_history_nums.clear();
            self.cmd_number = 0;
            self.out_packet_cmd_numbers.clear();
            self.last_usercmd_packet_ms = None;
            self.active_packet_state = ActivePacketState::AwaitingInitialAck;
            self.snapshot_sync = SnapshotSyncMode::Normal;

            self.refresh_server_id_from_configstrings();
            self.refresh_pmove_params_from_configstrings();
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
        self.record_incoming_voip_packets(outcome.voip_packets);

        let mut cmd_strings = Vec::with_capacity(outcome.server_commands.len());
        for (_, raw_cmd) in &outcome.server_commands {
            self.inspect_server_command_for_events(raw_cmd, events);
            cmd_strings.push(raw_cmd.clone());
        }

        if let Some(parsed_snap) = &outcome.snapshot {
            self.update_server_time_anchor(parsed_snap.server_time, now_ms);
            self.latest_valid_snap_message_num = Some(parsed_snap.message_num);
            if (parsed_snap.snap_flags & SNAPFLAG_NOT_ACTIVE) == 0 {
                self.active_snapshot_state = ActiveSnapshotState::ReceivedActive;
                self.sync_weapon_from_player_state(&parsed_snap.ps);
            }
            let cg_snap = parsed_snap.to_cgame_snapshot(self.parser.server_command_sequence);
            self.cgame
                .ingest_parsed_snapshot_with_commands(cg_snap, cmd_strings);
            let still_waiting_for_demo_keyframe = self
                .demo_recorder
                .as_ref()
                .is_some_and(|rec| rec.write_gate() == Some(DemoWriteGate::WaitingForNonDelta));
            self.snapshot_sync = if still_waiting_for_demo_keyframe {
                SnapshotSyncMode::NeedsFullSnapshot
            } else {
                SnapshotSyncMode::Normal
            };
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

    fn record_incoming_voip_packets(&mut self, voip_packets: Vec<ParsedVoipPacket>) {
        if voip_packets.is_empty() {
            return;
        }
        self.pending_voip_packets
            .extend(voip_packets.into_iter().map(|pkt| ServerVoipPacket {
                sender: pkt.sender,
                generation: pkt.generation,
                sequence: pkt.sequence,
                frames: pkt.frames,
                flags: pkt.flags,
                data: pkt.data,
            }));
    }

    fn record_incoming_demo_packet(
        &mut self,
        server_message_sequence: i32,
        raw_payload: &[u8],
        outcome: &ParseOutcome,
    ) {
        let Some(recorder) = self.demo_recorder.as_mut() else {
            return;
        };
        if outcome.received_gamestate {
            let _ = recorder.record_gamestate(server_message_sequence, raw_payload);
            return;
        }
        let is_non_delta = outcome
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.delta_num <= 0);
        if recorder.write_gate() == Some(DemoWriteGate::WaitingForNonDelta) && is_non_delta {
            let _ = recorder.notify_non_delta_snapshot();
        }
        let _ = recorder.record_snapshot(server_message_sequence, raw_payload);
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
                    self.refresh_pmove_params_from_configstrings();
                } else if index == CS_MUSIC {
                    self.record_music_if_changed(&value, MusicChangeOrigin::ServerCommand, events);
                } else if index == CS_SYSTEMINFO {
                    if let Some(id_str) = extract_info_key(&value, b"sv_serverid")
                        && let Ok(parsed_id) = id_str.trim().parse::<i32>()
                    {
                        self.server_id = parsed_id;
                    }
                    self.update_pmove_params_from_sysinfo(&value);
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

    fn refresh_pmove_params_from_configstrings(&mut self) {
        self.pmove_fixed = 0;
        self.pmove_msec = DEFAULT_PMOVE_MSEC;
        // Check `CS_SERVERINFO` as a fallback (used by some OSP/CPMA servers), then let
        // authoritative `CS_SYSTEMINFO` override it when present.
        if let Some(server_info) = self.cgame.configstrings.get(CS_SERVERINFO) {
            let owned = server_info.to_owned();
            self.update_pmove_params_from_sysinfo(&owned);
        }
        if let Some(sys_info) = self.cgame.configstrings.get(CS_SYSTEMINFO) {
            let owned = sys_info.to_owned();
            self.update_pmove_params_from_sysinfo(&owned);
        } else {
            self.cgame
                .set_pmove_params(self.pmove_fixed, self.pmove_msec);
        }
    }

    fn update_pmove_params_from_sysinfo(&mut self, sys_info: &str) {
        if let Some(fixed_str) = extract_info_key(sys_info, b"pmove_fixed")
            && let Ok(v) = fixed_str.trim().parse::<i32>()
        {
            self.pmove_fixed = v;
        }
        if let Some(msec_str) = extract_info_key(sys_info, b"pmove_msec")
            && let Ok(v) = msec_str.trim().parse::<i32>()
        {
            self.pmove_msec = v.clamp(8, 33);
        }
        self.cgame
            .set_pmove_params(self.pmove_fixed, self.pmove_msec);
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

        let outgoing_cmds = if usercmds.is_empty() {
            Vec::new()
        } else {
            self.record_and_select_packet_usercmds(now_ms, usercmds)
        };
        if self.send_active_packet_payload(now_ms, msg_ack, &outgoing_cmds) {
            if self.out_packet_cmd_numbers.len() >= OUT_PACKET_HISTORY {
                let _ = self.out_packet_cmd_numbers.pop_front();
            }
            self.out_packet_cmd_numbers.push_back(self.cmd_number);
        }
    }

    fn send_active_packet_payload(
        &mut self,
        now_ms: i32,
        msg_ack: i32,
        outgoing_cmds: &[UserCmd],
    ) -> bool {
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

        let delta_mode = if self.snapshot_sync == SnapshotSyncMode::NeedsFullSnapshot
            || self.latest_valid_snap_message_num != Some(msg_ack)
        {
            MoveDeltaMode::NoDelta
        } else {
            MoveDeltaMode::Delta
        };

        let send_result = self.session.send_usercmds_with_mode(
            server_id,
            msg_ack,
            rel_ack,
            outgoing_cmds,
            &reliable_refs,
            delta_mode,
        );

        if send_result.is_ok() {
            self.last_acked_sequence = msg_ack;
            self.active_packet_state = ActivePacketState::Transmitted;
            self.reliable_dirty = false;
            if !self.pending_reliable_commands.is_empty() {
                self.last_reliable_tx_ms = Some(now_ms);
            }
            true
        } else {
            false
        }
    }

    fn collect_outgoing_usercmds(&self) -> Vec<UserCmd> {
        if self.cmd_history.is_empty() {
            return Vec::new();
        }
        let dup = usize::try_from(self.packet_dup.clamp(0, MAX_PACKET_DUP)).unwrap_or(1);
        let lookback = 1_usize.saturating_add(dup);
        let base_cmd_num = if self.out_packet_cmd_numbers.len() >= lookback {
            self.out_packet_cmd_numbers[self.out_packet_cmd_numbers.len() - lookback]
        } else {
            0
        };

        let mut batch: Vec<UserCmd> = self
            .cmd_history
            .iter()
            .zip(self.cmd_history_nums.iter())
            .filter_map(|(&cmd, &seq)| (seq.wrapping_sub(base_cmd_num) > 0).then_some(cmd))
            .collect();
        if batch.len() > MAX_PACKET_USERCMDS {
            let drop_count = batch.len() - MAX_PACKET_USERCMDS;
            batch.drain(..drop_count);
        }
        batch
    }

    fn record_and_select_packet_usercmds(
        &mut self,
        now_ms: i32,
        incoming_cmds: &[UserCmd],
    ) -> Vec<UserCmd> {
        if incoming_cmds.is_empty() {
            return Vec::new();
        }

        let synced_server_time = self.next_cmd_server_time_ms(now_ms);
        for &raw_cmd in incoming_cmds {
            let mut cmd = raw_cmd;
            if self.server_time_delta.is_some() {
                let diff = cmd.server_time.wrapping_sub(synced_server_time);
                if !(-MAX_SERVER_TIME_DRIFT_MS..=MAX_SERVER_TIME_DRIFT_MS).contains(&diff) {
                    cmd.server_time = synced_server_time;
                }
            }
            if let Some(prev) = self.cmd_history.last()
                && cmd.server_time.wrapping_sub(prev.server_time) <= 0
            {
                cmd.server_time = prev.server_time.wrapping_add(1);
            }
            if cmd.weapon == 0 && self.selected_wp_id > 0 {
                cmd.weapon = self.selected_wp_id;
            }
            self.cmd_number = self.cmd_number.wrapping_add(1);
            if self.cmd_history.len() >= LOCAL_CMD_HISTORY_CAP {
                let _ = self.cmd_history.remove(0);
                let _ = self.cmd_history_nums.remove(0);
            }
            self.cmd_history.push(cmd);
            self.cmd_history_nums.push(self.cmd_number);
        }

        self.collect_outgoing_usercmds()
    }

    fn sync_weapon_from_player_state(&mut self, ps: &PlayerState) {
        let spawn_count = ps.persistant[PERS_SPAWN_COUNT];
        let owned_mask = ps.stats[STAT_WEAPONS];
        let ps_weapon = u8::try_from(ps.weapon.clamp(0, 255)).unwrap_or(0);
        let is_respawn = self.last_spawn_count != Some(spawn_count);
        let is_dead = ps.pm_type == PM_DEAD || ps.stats[STAT_HEALTH] <= 0;

        if is_respawn {
            self.last_spawn_count = Some(spawn_count);
            let resolved = resolve_valid_weapon(ps_weapon, owned_mask, &ps.ammo);
            if resolved > 0 || !is_dead {
                self.selected_wp_id = resolved;
            }
            return;
        }

        if is_dead {
            if self.selected_wp_id == 0 && ps_weapon > 0 {
                self.selected_wp_id = ps_weapon;
            }
            return;
        }

        let current_owned = self.selected_wp_id > 0
            && usize::from(self.selected_wp_id) < MAX_WEAPON_SLOTS
            && (owned_mask == 0 || (owned_mask & (1_i32 << self.selected_wp_id)) != 0);
        if !current_owned {
            self.selected_wp_id = resolve_valid_weapon(ps_weapon, owned_mask, &ps.ammo);
        }
    }

    /// Port of `CL_AdjustTimeDelta` (`code/client/cl_cgame.c`):
    /// syncs `server_time_delta` so `cl.serverTime = now_ms + server_time_delta` tracks
    /// `snap_server_time` even when the server has been running for hours (`40_000_000` ms)
    /// while client uptime is small (`500` ms).
    fn update_server_time_anchor(&mut self, snap_server_time: i32, now_ms: i32) {
        self.latest_server_time = Some(snap_server_time);
        let new_delta = snap_server_time.wrapping_sub(now_ms);
        match self.server_time_delta {
            None => {
                self.server_time_delta = Some(new_delta);
                self.server_time = snap_server_time;
                self.old_server_time = snap_server_time;
                self.new_snapshots = false;
                self.extrapolated_snapshot = false;
            }
            Some(delta) => {
                let estimated = now_ms.wrapping_add(delta);
                let drift = estimated.wrapping_sub(snap_server_time);
                if (-MAX_SERVER_TIME_DRIFT_MS..=MAX_SERVER_TIME_DRIFT_MS).contains(&drift) {
                    self.new_snapshots = true;
                } else {
                    self.server_time_delta = Some(new_delta);
                    self.server_time = snap_server_time;
                    self.old_server_time = snap_server_time;
                    self.new_snapshots = false;
                    self.extrapolated_snapshot = false;
                }
            }
        }
    }

    fn ensure_server_time_for_frame(&mut self, now_ms: i32) -> i32 {
        if self.last_clock_advance_ms == Some(now_ms) && self.server_time_delta.is_some() {
            return self.server_time;
        }
        self.advance_server_time(now_ms)
    }

    /// Advance the client's monotonic server clock (`CL_SetCGameTime` + `CL_AdjustTimeDelta`).
    ///
    /// Keeps `cl.serverTime` smoothly lagged by one snapshot interval (~50ms) behind incoming
    /// snapshots so `SnapshotTimeline` continuously interpolates between `snap` and `next_snap`,
    /// while guaranteeing time never flows backwards.
    pub(crate) fn advance_server_time(&mut self, now_ms: i32) -> i32 {
        if let Some(prev_now) = self.last_clock_advance_ms {
            let dt = now_ms.wrapping_sub(prev_now);
            if dt > 0 {
                self.last_frame_dt_ms = dt.min(200);
            }
        }
        self.last_clock_advance_ms = Some(now_ms);
        let Some(delta) = self.server_time_delta else {
            // Authentic Q3A `CA_PRIMED`: before `CL_FirstSnapshot`, `cl.serverTime` stays at `0`
            // rather than leaking local client uptime `now_ms` into pre-active `UserCmd`s.
            return self.latest_server_time.unwrap_or(0);
        };

        let tn = self
            .time_nudge_ms
            .clamp(-MAX_TIME_NUDGE_MS, MAX_TIME_NUDGE_MS);
        let raw_time = now_ms.wrapping_add(delta).wrapping_sub(tn);
        let next_time = if raw_time.wrapping_sub(self.old_server_time) < 0 {
            self.old_server_time
        } else {
            raw_time
        };
        self.server_time = next_time;
        self.old_server_time = next_time;

        if let Some(latest_snap_time) = self.latest_server_time
            && now_ms
                .wrapping_add(delta)
                .wrapping_sub(latest_snap_time.wrapping_sub(EXTRAPOLATE_MARGIN_MS))
                >= 0
        {
            self.extrapolated_snapshot = true;
        }

        if self.new_snapshots {
            self.adjust_time_delta(now_ms);
        }

        self.server_time
    }

    fn adjust_time_delta(&mut self, now_ms: i32) {
        self.new_snapshots = false;
        let (Some(delta), Some(latest_snap_time)) =
            (self.server_time_delta, self.latest_server_time)
        else {
            return;
        };

        let new_delta = latest_snap_time.wrapping_sub(now_ms);
        let delta_diff = new_delta.wrapping_sub(delta).abs();

        if delta_diff > MAX_SERVER_TIME_DRIFT_MS {
            self.server_time_delta = Some(new_delta);
            self.server_time = latest_snap_time;
            self.old_server_time = latest_snap_time;
            self.extrapolated_snapshot = false;
        } else if delta_diff > FAST_SERVER_TIME_DRIFT_MS {
            self.server_time_delta = Some(delta.wrapping_add(new_delta.wrapping_sub(delta) / 2));
        } else if self.extrapolated_snapshot {
            self.extrapolated_snapshot = false;
            // Converge cleanly into a 1-snapshot interpolation buffer without stalling
            // `cl.serverTime` on high-FPS frames: step `-1ms` at 500–1000 FPS (`dt <= 2ms`),
            // `-3ms` during initial convergence at <= 333 FPS, and `-2ms` steady-state
            // (`cl_cgame.c:838-845`).
            let step = if self.last_frame_dt_ms <= 2 {
                1
            } else if self.total_snapshots_received <= 18 {
                3
            } else {
                2
            };
            self.server_time_delta = Some(delta.wrapping_sub(step));
        } else {
            self.server_time_delta = Some(delta.wrapping_add(1));
        }
    }

    fn effective_render_time_ms(&self, now_ms: i32) -> i32 {
        match self.server_time_delta {
            Some(delta) => {
                let tn = self
                    .time_nudge_ms
                    .clamp(-MAX_TIME_NUDGE_MS, MAX_TIME_NUDGE_MS);
                now_ms.wrapping_add(delta).wrapping_sub(tn)
            }
            None => self.latest_server_time.unwrap_or(0),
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
        self.server_time = 0;
        self.old_server_time = 0;
        self.latest_server_time = None;
        self.new_snapshots = false;
        self.extrapolated_snapshot = false;
        self.last_clock_advance_ms = None;
        self.latest_valid_snap_message_num = None;
        self.active_snapshot_state = ActiveSnapshotState::AwaitingFirstActive;
        self.selected_wp_id = 0;
        self.last_spawn_count = None;
        self.pmove_fixed = 0;
        self.pmove_msec = DEFAULT_PMOVE_MSEC;
        self.cgame
            .set_pmove_params(self.pmove_fixed, self.pmove_msec);
        self.viewangles = [0.0; 3];
        self.pending_latch = PendingCmdLatch::default();
        self.cgame.set_live_view_angles(None);
        self.cmd_number = 0;
        self.cmd_history.clear();
        self.cmd_history_nums.clear();
        self.out_packet_cmd_numbers.clear();
        self.last_usercmd_packet_ms = None;
        self.pending_reliable_commands.clear();
        self.last_acked_sequence = 0;
        self.active_packet_state = ActivePacketState::AwaitingInitialAck;
        self.snapshot_sync = SnapshotSyncMode::Normal;
        self.last_logged_phase = None;
        self.last_connected_probe_ms = None;
        self.last_reliable_tx_ms = None;
        self.reliable_dirty = false;
        self.cgame_vm = None;
        if let Some(recorder) = self.demo_recorder.take() {
            let _ = recorder.stop();
        }
        self.pending_gamestate = None;
        self.pending_download_blocks.clear();
        self.parser.set_download_expected_block(None);
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "relative mouse deltas and millisecond spans convert i32 to f32 matching Q3 C"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

fn wrap_angle_360(deg: f32) -> f32 {
    let wrapped = deg.rem_euclid(360.0_f32);
    if wrapped.is_finite() {
        wrapped
    } else {
        0.0_f32
    }
}

fn wrap_angle_signed_180(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0_f32;
    }
    let wrapped = (deg + 180.0_f32).rem_euclid(360.0_f32) - 180.0_f32;
    if wrapped.is_finite() {
        wrapped
    } else {
        0.0_f32
    }
}

fn resolve_valid_weapon(ps_weapon: u8, owned_mask: i32, ammo: &[i32; MAX_WEAPON_SLOTS]) -> u8 {
    let ps_wp_usize = usize::from(ps_weapon);
    if ps_weapon > 0
        && ps_wp_usize < MAX_WEAPON_SLOTS
        && (owned_mask == 0 || (owned_mask & (1_i32 << ps_weapon)) != 0)
    {
        return ps_weapon;
    }
    for wp in (2..MAX_WEAPON_SLOTS).rev() {
        if (owned_mask & (1_i32 << wp)) != 0 && ammo.get(wp).copied().unwrap_or(0) != 0 {
            return u8::try_from(wp).unwrap_or(WP_GAUNTLET);
        }
    }
    if (owned_mask & (1_i32 << WP_GAUNTLET)) != 0 {
        return WP_GAUNTLET;
    }
    if ps_weapon > 0 && ps_wp_usize < MAX_WEAPON_SLOTS {
        return ps_weapon;
    }
    0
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

        // Small jitter within MAX_SERVER_TIME_DRIFT_MS applies gentle CL_AdjustTimeDelta drift
        // without snapping the clock.
        client.update_server_time_anchor(500_060, 1_050);
        let drifted = client.effective_render_time_ms(1_100);
        assert!(
            (500_098..=500_105).contains(&drifted),
            "small drift must nudge gently without snapping, got {drifted}"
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

    struct TestPmoveHost<'a> {
        map: &'a ClipMap,
    }

    impl ioq3_game::bg_pmove::PmoveHost for TestPmoveHost<'_> {
        fn trace(
            &mut self,
            start: [f32; 3],
            end: [f32; 3],
            mins: [f32; 3],
            maxs: [f32; 3],
            _pass: i32,
            mask: i32,
        ) -> (ioq3_qcommon::cm_trace::TraceResult, i32) {
            let tr =
                ioq3_qcommon::cm_trace::box_trace(self.map, start, end, mins, maxs, 0, mask, false);
            let ent = if tr.fraction < 1.0 || tr.startsolid {
                ioq3_game::bg_pmove::ENTITYNUM_WORLD
            } else {
                ioq3_game::bg_pmove::ENTITYNUM_NONE
            };
            (tr, ent)
        }

        fn point_contents(&mut self, point: [f32; 3], _pass: i32) -> i32 {
            self.map.point_contents(point, 0)
        }
    }

    fn real_pmove_predictor(ps: &mut PlayerState, cmd: &UserCmd, clip: Option<&ClipMap>) {
        if let Some(cm) = clip {
            let mut pm = ioq3_game::bg_public::Pmove {
                ps: *ps,
                cmd: *cmd,
                tracemask: crate::collision::PLAYER_MASK,
                ..ioq3_game::bg_public::Pmove::default()
            };
            ioq3_game::bg_pmove::pmove(&mut pm, &mut TestPmoveHost { map: cm });
            *ps = pm.ps;
        }
    }

    fn angle_delta_deg(a: f32, b: f32) -> f32 {
        let mut d = (a - b) % 360.0_f32;
        if d > 180.0_f32 {
            d -= 360.0_f32;
        } else if d < -180.0_f32 {
            d += 360.0_f32;
        }
        d
    }

    #[test]
    fn local_mouse_look_rotates_monotonically_at_high_fps_despite_stale_20hz_snapshots_and_handles_delta_angles_teleport()
     {
        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(
            0,
            0,
            &[(0, "\\mapname\\q3dm1"), (1, "\\sv_serverid\\55")],
            0,
            1234,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1_000, &mut events);

        let server_base = 5_000_000_i32;
        let make_stale_ps = |cmd_time: i32, delta_yaw_deg: f32, e_flags: i32| {
            let mut ps = PlayerState {
                command_time: cmd_time,
                pm_type: ioq3_game::bg_public::PM_NOCLIP,
                origin: [0.0, 0.0, 64.0],
                speed: 320,
                gravity: 800,
                viewheight: 26,
                client_num: 0,
                // Deliberately stale 20 Hz server viewangles that must NEVER overwrite local look.
                viewangles: [0.0, 0.0, 0.0],
                delta_angles: [0, super::angle_to_short(delta_yaw_deg), 0],
                e_flags,
                ..PlayerState::default()
            };
            ps.stats[STAT_HEALTH] = 100;
            ps
        };

        let clip = ClipMap::default();
        let mut pred = real_pmove_predictor;
        let mut seq = 2_i32;
        let mut recorded_yaws = Vec::new();

        // Simulate 20 display frames at 16ms (~62.5 FPS) while server snapshots arrive only every 50ms.
        for frame in 0..20_i32 {
            let now_ms = 1_000 + frame * 16;
            if frame == 0 || (frame * 16) % 50 < 16 {
                let snap_time = server_base + frame * 16;
                let ps = make_stale_ps(snap_time - 20, 0.0, 0);
                let payload = build_uncompressed_snapshot_payload(0, snap_time, &ps, &[], &[]);
                let _ = client.ingest_server_payload(seq, &payload, now_ms, &mut events);
                seq += 1;
            }
            let _ = client.advance_server_time(now_ms);
            // Smooth constant mouse turn left (dx = -20 -> positive yaw step every frame).
            client.apply_mouse_look(-20, 0, 5.0, 0.022, 0.022, super::MpFreelook::Enabled);
            let cmd = UserCmd {
                angles: client.viewangles_shorts(),
                ..UserCmd::default()
            };
            let _ = client.push_local_usercmd(cmd, now_ms);

            renderer.begin_frame(StereoFrame::Center);
            let _ = client.render_world_predicted(now_ms, &clip, &mut pred, &mut renderer);
            let _ = renderer.end_frame();

            let yaw = client
                .cgame()
                .last_predicted_ps
                .expect("predicted ps")
                .viewangles[1];
            recorded_yaws.push(yaw);
        }

        // Every single 16ms frame must rotate forward smoothly by ~2.2 degrees (never snapping back to 0).
        assert!(
            client.viewangles()[1] > 40.0,
            "local cl.viewangles yaw must have accumulated across all 20 frames, got {:?}",
            client.viewangles()
        );
        for pair in recorded_yaws.windows(2) {
            let step = angle_delta_deg(pair[1], pair[0]);
            assert!(
                step > 1.5 && step < 3.0,
                "expected smooth ~2.2 deg yaw increment per 16ms frame, got step={step:.3} ({pair:?})"
            );
        }

        // Now deliver a teleport/respawn snapshot changing ps.delta_angles[YAW] by +180 degrees.
        let yaw_before_tp = *recorded_yaws.last().expect("has yaw");
        let tp_now = 1_000 + 20 * 16;
        let tp_server_time = client.current_server_time_ms(tp_now) + 100;
        let tp_ps = make_stale_ps(
            client.current_server_time_ms(tp_now) - 10,
            180.0,
            ioq3_cgame::cg_snapshot::EF_TELEPORT_BIT,
        );
        let tp_payload = build_uncompressed_snapshot_payload(0, tp_server_time, &tp_ps, &[], &[]);
        let _ = client.ingest_server_payload(seq, &tp_payload, tp_now, &mut events);

        // Advance time past the teleport snapshot so it activates cleanly.
        let post_tp_now = tp_now + 120;
        let _ = client.advance_server_time(post_tp_now);
        let cmd = UserCmd {
            angles: client.viewangles_shorts(),
            ..UserCmd::default()
        };
        let _ = client.push_local_usercmd(cmd, post_tp_now);
        renderer.begin_frame(StereoFrame::Center);
        let _ = client.render_world_predicted(post_tp_now, &clip, &mut pred, &mut renderer);
        let _ = renderer.end_frame();

        let yaw_after_tp = client
            .cgame()
            .last_predicted_ps
            .expect("post-teleport ps")
            .viewangles[1];
        let tp_shift = angle_delta_deg(yaw_after_tp, yaw_before_tp).abs();
        assert!(
            (tp_shift - 180.0).abs() < 1.0,
            "delta_angles +180 teleport must rotate camera by ~180 deg immediately (before={yaw_before_tp:.2}, after={yaw_after_tp:.2}, shift={tp_shift:.2})"
        );
    }

    #[test]
    fn client_side_pmove_prediction_advances_smoothly_at_60fps_between_20hz_snapshots_and_reconciles_with_errordecay()
     {
        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(
            0,
            0,
            &[(0, "\\mapname\\q3dm1"), (1, "\\sv_serverid\\88")],
            0,
            5678,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1_000, &mut events);

        // Server clock is 5,000,000 ms ahead of local SDL_GetTicks (1,000 ms) — authentic remote server scenario!
        let server_t0 = 5_000_000_i32;
        let mut initial_ps = PlayerState {
            command_time: server_t0,
            pm_type: ioq3_game::bg_public::PM_NOCLIP,
            origin: [0.0, 0.0, 64.0],
            speed: 320,
            gravity: 800,
            viewheight: 26,
            client_num: 0,
            ..PlayerState::default()
        };
        initial_ps.stats[STAT_HEALTH] = 100;
        let snap1 = build_uncompressed_snapshot_payload(0, server_t0, &initial_ps, &[], &[]);
        let _ = client.ingest_server_payload(2, &snap1, 1_000, &mut events);

        let clip = ClipMap::default();
        let mut pred = real_pmove_predictor;
        let mut view_xs = Vec::new();

        // Hold +forward for 4 consecutive 16ms frames (64ms) BEFORE any second snapshot arrives!
        for frame in 1..=4_i32 {
            let now_ms = 1_000 + frame * 16;
            let _ = client.advance_server_time(now_ms);
            let cmd = UserCmd {
                angles: client.viewangles_shorts(),
                forward_move: 127,
                ..UserCmd::default()
            };
            let stamped = client.push_local_usercmd(cmd, now_ms);
            assert!(
                stamped.server_time > server_t0,
                "UserCmd server_time ({}) must be in server clock domain (> {server_t0})",
                stamped.server_time
            );

            renderer.begin_frame(StereoFrame::Center);
            let _ = client.render_world_predicted(now_ms, &clip, &mut pred, &mut renderer);
            let _ = renderer.end_frame();

            let view_x = client.cgame().last_refdef.as_ref().expect("refdef").vieworg[0];
            view_xs.push(view_x);
        }

        assert!(
            view_xs.windows(2).all(|w| w[1] > w[0] + 0.5),
            "predicted camera X must advance smoothly every 16ms frame between 20 Hz snapshots: {view_xs:?}"
        );

        // Now deliver a server snapshot at cmd_time matching frame 4, but nudged back by 20 units
        // (e.g. knockback/bump) -> cg_errordecay (100ms) must absorb the discrepancy smoothly!
        let predicted_ps_f4 = client
            .cgame()
            .last_predicted_ps
            .expect("predicted ps at frame 4");
        let mut reconciled_ps = predicted_ps_f4;
        reconciled_ps.origin[0] -= 20.0;
        let snap2_time = predicted_ps_f4.command_time;
        let snap2 = build_uncompressed_snapshot_payload(0, snap2_time, &reconciled_ps, &[], &[]);
        let now_f5 = 1_000 + 5 * 16;
        let _ = client.ingest_server_payload(3, &snap2, now_f5, &mut events);

        let _ = client.advance_server_time(now_f5);
        let cmd_f5 = UserCmd {
            angles: client.viewangles_shorts(),
            forward_move: 0,
            ..UserCmd::default()
        };
        let _ = client.push_local_usercmd(cmd_f5, now_f5);
        renderer.begin_frame(StereoFrame::Center);
        let _ = client.render_world_predicted(now_f5, &clip, &mut pred, &mut renderer);
        let _ = renderer.end_frame();

        let err_after_miss = client.cgame().predict.error_decay.error[0];
        assert!(
            (err_after_miss - 20.0).abs() < 1.0,
            "20-unit server correction must engage cg_errordecay smoothly, got error={err_after_miss:.2}"
        );
        let refdef_x_f5 = client.cgame().last_refdef.as_ref().expect("refdef").vieworg[0];
        let ps_x_f5 = client.cgame().last_predicted_ps.expect("ps").origin[0];
        assert!(
            refdef_x_f5 > ps_x_f5 + 10.0,
            "decayed error offset must keep camera vieworg ({refdef_x_f5:.2}) close to pre-correction trajectory rather than snapping straight to {ps_x_f5:.2}"
        );
    }

    #[test]
    fn remote_player_interpolates_smoothly_between_20hz_snapshots_via_time_delta_buffer() {
        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(
            0,
            0,
            &[(0, "\\mapname\\q3dm1"), (1, "\\sv_serverid\\99")],
            0,
            9012,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1_000, &mut events);

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        let server_base = 100_000_i32;
        let mut seq = 2_i32;
        let mut next_snap_idx = 0_i32;
        let mut intermediate_fracs = Vec::new();
        let mut remote_xs_in_steady_state = Vec::new();

        // Run ~1.4 seconds of 62.5 FPS (16ms) rendering while 20 Hz (50ms) snapshots arrive.
        for frame in 0..90_i32 {
            let now_ms = 1_000 + frame * 16;
            while next_snap_idx * 50 <= frame * 16 {
                let snap_time = server_base + next_snap_idx * 50;
                let mut ps = PlayerState {
                    command_time: snap_time,
                    client_num: 0,
                    origin: [0.0, 0.0, 32.0],
                    viewheight: 26,
                    ..PlayerState::default()
                };
                ps.stats[STAT_HEALTH] = 100;
                let remote_x =
                    100.0_f32 + f32::from(i16::try_from(next_snap_idx).unwrap_or(0)) * 20.0;
                let remote = EntityState {
                    number: 1,
                    e_type: 1, // ET_PLAYER
                    pos: ioq3_qcommon::entity_state::Trajectory {
                        tr_type: ioq3_cgame::cg_snapshot::TR_INTERPOLATE,
                        tr_base: [remote_x, 0.0, 32.0],
                        tr_delta: [400.0, 0.0, 0.0],
                        ..ioq3_qcommon::entity_state::Trajectory::default()
                    },
                    origin: [remote_x, 0.0, 32.0],
                    ..EntityState::default()
                };
                let payload =
                    build_uncompressed_snapshot_payload(0, snap_time, &ps, &[remote], &[]);
                let _ = client.ingest_server_payload(seq, &payload, now_ms, &mut events);
                seq += 1;
                next_snap_idx += 1;
            }

            let _ = client.advance_server_time(now_ms);
            renderer.begin_frame(StereoFrame::Center);
            let _ = client.render_world_predicted(now_ms, &clip, &mut pred, &mut renderer);
            let _ = renderer.end_frame();

            if frame >= 50 {
                let frac = client.cgame().snapshots.frame_interpolation;
                if client.cgame().snapshots.next_snap.is_some() && frac > 0.05 && frac < 0.95 {
                    intermediate_fracs.push(frac);
                }
                if let Some(origin) = client.cgame().snapshots.interpolated_entity_origin(1) {
                    remote_xs_in_steady_state.push(origin[0]);
                }
            }
        }

        assert!(
            intermediate_fracs.len() >= 15,
            "CL_AdjustTimeDelta must maintain a 1-snapshot interpolation buffer yielding intermediate frame_interpolation values, got {} samples: {intermediate_fracs:?}",
            intermediate_fracs.len()
        );
        assert!(
            remote_xs_in_steady_state.windows(2).all(|w| w[1] > w[0]),
            "remote player X must interpolate strictly monotonically on every 16ms frame (no 20 Hz stair-stepping): {remote_xs_in_steady_state:?}"
        );
    }

    #[test]
    fn cl_maxpackets_paces_outgoing_packets_while_preserving_all_usercmds_with_packetdup() {
        let (_server_sock, mut client, _renderer) = bind_dummy_client();
        client.set_net_cvars(super::MpNetCvars {
            max_packets: 20,
            packet_dup: 1,
            time_nudge_ms: 0,
            error_decay_ms: 100,
            prediction_mode: super::PredictionMode::Enabled,
        });
        assert_eq!(client.max_packets, 20);
        assert_eq!(client.packet_dup, 1);
        assert_eq!(client.cgame().error_decay_ms, 100);
        assert_eq!(
            client.cgame().prediction_mode,
            super::PredictionMode::Enabled
        );

        let push_forward = |c: &mut MpWorldClient, now: i32| {
            let _ = c.advance_server_time(now);
            let _ = c.push_local_usercmd(
                UserCmd {
                    forward_move: 127,
                    ..UserCmd::default()
                },
                now,
            );
        };

        // Push 4 local UserCmds spaced 16ms apart and verify all 4 are buffered in CMD_BACKUP history.
        client.update_server_time_anchor(10_000, 1_000);
        for i in 0..4_i32 {
            push_forward(&mut client, 1_000 + i * 16);
        }
        assert_eq!(
            client.usercmd_history().len(),
            4,
            "all 4 generated commands must be retained in CMD_BACKUP ring buffer"
        );
        assert_eq!(
            client.collect_outgoing_usercmds().len(),
            4,
            "first outgoing packet must carry all 4 accumulated commands"
        );

        // Simulate first packet sent at cmd_number = 4, then push 2 more commands.
        client.out_packet_cmd_numbers.push_back(client.cmd_number);
        for i in 4..6_i32 {
            push_forward(&mut client, 1_000 + i * 16);
        }
        assert_eq!(
            client.collect_outgoing_usercmds().len(),
            6,
            "cl_packetdup=1 must include previous packet commands alongside new commands"
        );

        // After a second packet watermark is recorded, third packet carries cmds > watermark 1 (5, 6, 7).
        client.out_packet_cmd_numbers.push_back(client.cmd_number);
        push_forward(&mut client, 1_000 + 6 * 16);
        assert_eq!(
            client.collect_outgoing_usercmds().len(),
            3,
            "with cl_packetdup=1, third packet carries cmds since packet 1 watermark (5, 6, 7)"
        );

        // Verify clamping bounds on set_net_cvars.
        client.set_net_cvars(super::MpNetCvars {
            max_packets: 5,
            packet_dup: 99,
            time_nudge_ms: -100,
            error_decay_ms: -5,
            prediction_mode: super::PredictionMode::Disabled,
        });
        assert_eq!(client.max_packets, 15, "cl_maxpackets clamps to >= 15");
        assert_eq!(client.packet_dup, 5, "cl_packetdup clamps to <= 5");
        assert_eq!(client.time_nudge_ms, -30, "cl_timeNudge clamps to >= -30");
        assert_eq!(
            client.cgame().error_decay_ms,
            0,
            "cg_errordecay clamps to >= 0"
        );
        assert_eq!(
            client.cgame().prediction_mode,
            super::PredictionMode::Disabled,
            "cg_nopredict propagated to CgRuntime"
        );
    }

    #[test]
    fn push_local_usercmd_never_overwrites_executed_cmd_on_same_timestamp() {
        let (_server_sock, mut client, _renderer) = bind_dummy_client();
        client.update_server_time_anchor(10_000, 1_000);

        // First command at server_time = 10_008 releases jump (`up_move = 0`).
        let first = client.push_local_usercmd(
            UserCmd {
                forward_move: 127,
                up_move: 0,
                angles: [0, 100, 0],
                ..UserCmd::default()
            },
            1_008,
        );
        assert_eq!(first.server_time, 10_008);

        // Simulate a stalled clock (same `now_ms = 1_008`) with a brief jump tap (`up_move = 127`)
        // and rotated yaw: the first recorded entry MUST stay intact (never overwritten or
        // duplicated at 0ms delta), while the rising jump edge latches cleanly for the next 8ms tick.
        let second = client.push_local_usercmd(
            UserCmd {
                forward_move: 127,
                up_move: 127,
                angles: [0, 200, 0],
                ..UserCmd::default()
            },
            1_008,
        );
        assert_eq!(second.server_time, 10_008);
        assert_eq!(client.usercmd_history().len(), 1);
        assert_eq!(
            client.usercmd_history()[0].up_move,
            0,
            "first recorded command at timestamp 10_008 must not be overwritten"
        );

        // Release jump on a sub-8ms frame (`1_010`) and rotate yaw further: live angles update,
        // `cmd_history` stays untouched, and the brief jump tap stays latched.
        let third = client.push_local_usercmd(
            UserCmd {
                forward_move: 127,
                up_move: 0,
                angles: [0, 300, 0],
                ..UserCmd::default()
            },
            1_010,
        );
        assert_eq!(third.server_time, 10_010);
        assert_eq!(client.usercmd_history().len(), 1);
        assert_eq!(client.usercmd_history()[0].up_move, 0);

        // On the next 8ms physics tick (`1_016`), the latched jump tap is delivered once, and on
        // the following 8ms tick (`1_024`) jump cleanly releases without double-jumping.
        let fourth = client.push_local_usercmd(
            UserCmd {
                forward_move: 127,
                up_move: 0,
                angles: [0, 350, 0],
                ..UserCmd::default()
            },
            1_016,
        );
        assert_eq!(fourth.server_time, 10_016);
        assert_eq!(client.usercmd_history().len(), 2);
        assert_eq!(client.usercmd_history()[1].up_move, 127);
        assert_eq!(client.usercmd_history()[1].angles[1], 350);

        let fifth = client.push_local_usercmd(
            UserCmd {
                forward_move: 127,
                up_move: 0,
                angles: [0, 400, 0],
                ..UserCmd::default()
            },
            1_024,
        );
        assert_eq!(fifth.server_time, 10_024);
        assert_eq!(client.usercmd_history().len(), 3);
        assert_eq!(client.usercmd_history()[2].up_move, 0);
    }

    #[test]
    fn live_c_ioq3ded_smooth_prediction_and_mouse_look_if_configured() {
        let Ok(addr_str) = std::env::var("IOQ3_LIVE_C_DED_ADDR") else {
            return;
        };
        let server_addr: SocketAddr = addr_str.parse().expect("parse IOQ3_LIVE_C_DED_ADDR");
        let paks = Arc::new(PakSet::open(Path::new(DEFAULT_BASEDIR)).expect("open PakSet"));
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("load q3dm1 ClipMap");
        let mut renderer = Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480)
            .expect("create Q3Renderer");

        let start = Instant::now();
        let now_ms = || i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX);
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo {
                name: "SmoothPredTest".to_owned(),
                model: "sarge".to_owned(),
                ..ClientUserInfo::default()
            },
            BindScope::LoopbackOnly,
            now_ms(),
        )
        .expect("connect to C ioq3ded");
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        client.set_net_cvars(super::MpNetCvars {
            max_packets: 60,
            packet_dup: 1,
            time_nudge_ms: 0,
            error_decay_ms: 100,
            prediction_mode: super::PredictionMode::Enabled,
        });

        let mut pred = real_pmove_predictor;
        let mut yaws = Vec::new();
        let mut positions = Vec::new();
        let mut interp_hits = 0_usize;

        for _ in 0..160 {
            let t = now_ms();
            let poll = client.poll_incoming(t);
            assert!(
                !poll.disconnected,
                "must stay connected to real C ioq3ded: {:?}",
                poll.events
            );
            if client.is_ready_to_render_world() {
                client.apply_mouse_look(-12, 0, 5.0, 0.022, 0.022, super::MpFreelook::Enabled);
                let _ = client.push_local_usercmd(
                    UserCmd {
                        angles: client.viewangles_shorts(),
                        forward_move: 127,
                        ..UserCmd::default()
                    },
                    t,
                );
                client.flush_outgoing_packet(t);
                renderer.begin_frame(StereoFrame::Center);
                let _ = client.render_world_predicted(t, &clip, &mut pred, &mut renderer);
                let _ = renderer.end_frame();
                if let Some(ps) = client.cgame().last_predicted_ps {
                    yaws.push(ps.viewangles[1]);
                    positions.push(ps.origin);
                }
                let frac = client.cgame().snapshots.frame_interpolation;
                if client.cgame().snapshots.next_snap.is_some() && frac > 0.01 && frac < 0.99 {
                    interp_hits += 1;
                }
            } else {
                if client.state() == NetSessionState::Active {
                    let _ = client.push_local_usercmd(UserCmd::default(), t);
                }
                client.flush_outgoing_packet(t);
            }
            thread::sleep(Duration::from_millis(16));
        }

        assert!(client.total_snapshots_received() >= 15);
        assert!(yaws.len() >= 50);
        let tail_yaws = &yaws[yaws.len() - 40..];
        let smooth_steps = tail_yaws
            .windows(2)
            .filter(|w| {
                let d = angle_delta_deg(w[1], w[0]);
                d > 0.8 && d < 2.0
            })
            .count();
        assert!(
            smooth_steps >= 35,
            "local mouse look must rotate smoothly every 16ms frame against C ioq3ded ({smooth_steps}/39; {tail_yaws:?})"
        );
        assert!(
            interp_hits >= 10,
            "CL_AdjustTimeDelta must open snapshot interpolation buffer against C ioq3ded ({interp_hits} hits)"
        );
        let path_moved = horizontal_path_length(&positions);
        assert!(
            path_moved > 20.0,
            "predicted movement must displace player ({path_moved:.1})"
        );
        client.disconnect();
    }

    fn horizontal_path_length(positions: &[[f32; 3]]) -> f32 {
        positions
            .windows(2)
            .map(|w| {
                ioq3_qcommon::q_math::vector_length(&[w[1][0] - w[0][0], w[1][1] - w[0][1], 0.0])
            })
            .sum()
    }

    #[test]
    fn adjust_time_delta_syncs_ten_hour_server_clock_and_stamps_usercmds() {
        let (_sock, mut client, _renderer) = bind_dummy_client();

        // Server has been running for 11+ hours (40_000_000 ms) while local client uptime is 500 ms.
        let server_time_10h = 40_000_000_i32;
        let client_uptime = 500_i32;
        client.update_server_time_anchor(server_time_10h, client_uptime);

        assert_eq!(
            client.server_time_ms(client_uptime),
            server_time_10h,
            "initial CL_AdjustTimeDelta must lock onto 40_000_000 ms server clock"
        );
        assert_eq!(
            client.server_time_ms(client_uptime + 50),
            server_time_10h + 50,
            "cl.serverTime advances monotonically with local clock"
        );

        // Passing an unsynced local uptime cmd (550 ms) is automatically re-stamped to ~40_000_050 ms
        // so g_active.c never clamps/drops it (`ucmd->serverTime < level.time - 1000`).
        let unsynced_cmd = UserCmd {
            server_time: client_uptime + 50,
            forward_move: 127,
            weapon: 2,
            ..UserCmd::default()
        };
        let prepared =
            client.record_and_select_packet_usercmds(client_uptime + 50, &[unsynced_cmd]);
        assert_eq!(prepared.len(), 1);
        assert_eq!(
            prepared[0].server_time,
            server_time_10h + 50,
            "outgoing usercmd must carry synced server time, not local uptime"
        );

        // Fast adjust (>100ms, <=500ms) halves the delta error when CL_SetCGameTime runs.
        client.update_server_time_anchor(server_time_10h + 300, client_uptime + 100);
        let _ = client.next_cmd_server_time_ms(client_uptime + 100);
        let fast_adjusted = client.server_time_ms(client_uptime + 100);
        assert_eq!(
            fast_adjusted,
            server_time_10h + 200,
            "200ms delta jump must halve via CL_AdjustTimeDelta fast adjust"
        );
    }

    fn complete_mock_handshake(
        server_sock: &UdpSocket,
        client: &mut MpWorldClient,
        proto_ver: i32,
        challenge: i32,
    ) -> SocketAddr {
        let (_, client_addr) = recv_with_timeout(server_sock, 500).expect("getchallenge");
        let ch_reply = if proto_ver == PROTOCOL_IOQ3_VERSION {
            build_oob(&format!(
                "challengeResponse {challenge} {} 71",
                client.session().challenge()
            ))
        } else {
            build_oob(&format!("challengeResponse {challenge}"))
        };
        server_sock
            .send_to(&ch_reply, client_addr)
            .expect("send ch");
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && client.state() != NetSessionState::Connecting {
            let _ = client.poll_network(1050, &[]);
            thread::sleep(Duration::from_millis(2));
        }
        let _ = recv_with_timeout(server_sock, 500).expect("connect pkt");
        server_sock
            .send_to(
                &build_oob(&format!("connectResponse {challenge}")),
                client_addr,
            )
            .expect("send connectResponse");
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && client.state() != NetSessionState::Connected {
            let _ = client.poll_network(1100, &[]);
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(client.state(), NetSessionState::Connected);
        client_addr
    }

    fn send_sv_gamestate_and_cmds(
        server_sock: &UdpSocket,
        client_addr: SocketAddr,
        sv_client: &mut ioq3_server::sv_client::SvClient,
        sv_chan: &mut ioq3_qcommon::net::NetChan,
        challenge: i32,
        sv_compat: ProtocolCompat,
    ) {
        use ioq3_qcommon::net::NetSrc;
        use ioq3_server::sv_main::sv_netchan_encode;

        let mut gs_bytes = sv_client
            .write_gamestate_message(
                &[(0, "\\mapname\\q3dm1"), (1, "\\sv_serverid\\777")],
                &[],
                0,
                0x55aa_33cc_i32,
            )
            .expect("write gamestate");
        if sv_compat == ProtocolCompat::Legacy {
            sv_netchan_encode(&mut gs_bytes, challenge, sv_chan.outgoing_sequence, "");
        }
        let mut send_udp = |_sock: NetSrc, datagram: &[u8], _adr| {
            server_sock.send_to(datagram, client_addr).expect("send");
        };
        sv_chan
            .transmit(gs_bytes.len(), &gs_bytes, 1120, &mut send_udp)
            .expect("tx gamestate");
        while sv_chan.unsent_fragments {
            sv_chan.transmit_next_fragment(1120, &mut send_udp);
        }

        let _ = sv_client
            .add_server_command("print \"Player joined the battle\n\"")
            .expect("add print");
        let _ = sv_client
            .add_server_command("cs 544 \"n\\Sarge\\t\\0\\model\\sarge\"")
            .expect("add cs");
        assert_eq!(
            sv_client
                .add_server_command("chat \"Sarge\x19: gl hf %100!\"")
                .expect("add chat"),
            3
        );

        let mut snap_ps = PlayerState {
            command_time: 40_000_000,
            client_num: 0,
            weapon: 2,
            ..PlayerState::default()
        };
        snap_ps.stats[STAT_HEALTH] = 125;
        snap_ps.stats[super::STAT_WEAPONS] = (1 << 1) | (1 << 2);
        snap_ps.ammo[2] = 100;

        let mut snap_msg = Msg::new(MAX_MSGLEN);
        snap_msg.bitstream();
        snap_msg.write_long(0);
        sv_client.write_server_commands_to_msg(&mut snap_msg);
        snap_msg.write_byte(SVC_SNAPSHOT);
        snap_msg.write_long(40_000_000);
        snap_msg.write_byte(0);
        snap_msg.write_byte(0);
        snap_msg.write_byte(1);
        snap_msg.write_data(&[0xff]);
        snap_msg.write_delta_playerstate(None, &snap_ps);
        snap_msg
            .write_bits(ENTITYNUM_NONE, GENTITYNUM_BITS)
            .expect("ENTITYNUM_NONE");
        snap_msg.write_byte(SVC_EOF);
        let snap_len = usize::try_from(snap_msg.cursize()).expect("snap len");
        let mut snap_bytes = snap_msg.data()[..snap_len].to_vec();
        if sv_compat == ProtocolCompat::Legacy {
            sv_netchan_encode(&mut snap_bytes, challenge, sv_chan.outgoing_sequence, "");
        }
        sv_chan
            .transmit(snap_bytes.len(), &snap_bytes, 1150, &mut send_udp)
            .expect("tx snap");
    }

    fn decode_and_verify_client_move(
        server_sock: &UdpSocket,
        sv_chan: &mut ioq3_qcommon::net::NetChan,
        sv_client: &mut ioq3_server::sv_client::SvClient,
        challenge: i32,
        sv_compat: ProtocolCompat,
    ) {
        use ioq3_server::sv_main::sv_netchan_decode;

        let (raw_client_pkt, _) =
            recv_with_timeout(server_sock, 500).expect("receive client CLC_MOVE packet");
        let mut recv_msg = Msg::from_packet(&raw_client_pkt, MAX_MSGLEN);
        assert!(sv_chan.process(&mut recv_msg));
        let rc = usize::try_from(recv_msg.readcount()).expect("rc");
        let cs = usize::try_from(recv_msg.cursize()).expect("cs");
        let mut body = recv_msg.data()[rc..cs].to_vec();
        if sv_compat == ProtocolCompat::Legacy {
            let mut hdr = Msg::from_bytes(&body);
            hdr.begin_reading();
            let (s_id, m_ack, r_ack) = (hdr.read_long(), hdr.read_long(), hdr.read_long());
            let ack_cmd_text = sv_client
                .reliable_commands
                .get(usize::try_from(r_ack & 63).expect("slot"))
                .map_or("", String::as_str)
                .to_owned();
            sv_netchan_decode(&mut body, challenge, s_id, m_ack, &ack_cmd_text);
        }
        let outcome = sv_client
            .parse_client_message(&body)
            .expect("authentic SV_UserMove must decode client CLC_MOVE cleanly");
        assert_eq!(outcome.server_id, 777);
        assert_eq!(outcome.reliable_acknowledge, 3);
        assert_eq!(outcome.usercmds.len(), 1);
        let decoded = outcome.usercmds[0];
        assert_eq!(
            (
                decoded.forward_move,
                decoded.right_move,
                decoded.up_move,
                decoded.buttons,
                decoded.angles,
                decoded.weapon,
                decoded.server_time
            ),
            (127, -64, 127, 1, [1200, 49152, 0], 2, 40_000_050)
        );
    }

    fn verify_clc_move_roundtrip_for_protocol(proto_ver: i32, sv_compat: ProtocolCompat) {
        use ioq3_qcommon::net::{NetChan, NetSrc};
        use ioq3_qcommon::net_ip::socket_addr_to_net_adr;
        use ioq3_server::sv_client::{ConnectParams, SvClient};

        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind mock server");
        let server_addr = server_sock.local_addr().expect("server addr");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1000,
        )
        .expect("connect");
        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);

        let challenge = 0x2468_1357_i32;
        let client_addr = complete_mock_handshake(&server_sock, &mut client, proto_ver, challenge);

        let mut sv_client = SvClient::new();
        sv_client.connect(ConnectParams {
            addr: socket_addr_to_net_adr(client_addr),
            qport: i32::from(client.session().qport()),
            challenge,
            userinfo: &ClientUserInfo::default().format_userinfo(),
            time_ms: 40_000_000,
            compat: sv_compat,
        });
        let mut sv_chan = NetChan::new();
        sv_chan.setup(
            NetSrc::Server,
            socket_addr_to_net_adr(client_addr),
            i32::from(client.session().qport()),
            challenge,
            sv_compat == ProtocolCompat::Legacy,
        );
        if let Some((raw, _)) = recv_with_timeout(&server_sock, 200) {
            let mut m = Msg::from_packet(&raw, MAX_MSGLEN);
            let _ = sv_chan.process(&mut m);
        }

        send_sv_gamestate_and_cmds(
            &server_sock,
            client_addr,
            &mut sv_client,
            &mut sv_chan,
            challenge,
            sv_compat,
        );

        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline && !client.is_ready_to_render_world() {
            let _ = client.poll_network(1200, &[]);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(client.is_ready_to_render_world());
        assert_eq!(client.selected_wp_id(), 2);
        assert_eq!(client.session().server_command_sequence(), 3);

        while let Some((raw, _)) = recv_with_timeout(&server_sock, 20) {
            let mut m = Msg::from_packet(&raw, MAX_MSGLEN);
            let _ = sv_chan.process(&mut m);
        }

        let expected_cmd = UserCmd {
            server_time: 40_000_050,
            angles: [1200, 49152, 0],
            buttons: 1,
            weapon: 0,
            forward_move: 127,
            right_move: -64,
            up_move: 127,
        };
        let _ = client.poll_network(1250, &[expected_cmd]);
        decode_and_verify_client_move(
            &server_sock,
            &mut sv_chan,
            &mut sv_client,
            challenge,
            sv_compat,
        );
    }

    #[test]
    fn clc_move_after_server_reliable_commands_decodes_identically_via_sv_client() {
        verify_clc_move_roundtrip_for_protocol(PROTOCOL_LEGACY_VERSION, ProtocolCompat::Legacy);
        verify_clc_move_roundtrip_for_protocol(PROTOCOL_IOQ3_VERSION, ProtocolCompat::Modern);
    }

    #[test]
    fn authoritative_weapon_sync_and_pm_dead_respawn_state_handling() {
        let (_sock, mut client, _renderer) = bind_dummy_client();
        let gs = build_gamestate_payload(0, 0, &[(0, "\\mapname\\q3dm1")], 0, 111);
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1000, &mut events);

        // 1. Pre-spawn SNAPFLAG_NOT_ACTIVE snapshot must NOT mark client ready to render.
        let mut not_active_msg = Msg::new(MAX_MSGLEN);
        not_active_msg.bitstream();
        not_active_msg.write_long(0);
        not_active_msg.write_byte(SVC_SNAPSHOT);
        not_active_msg.write_long(2000);
        not_active_msg.write_byte(0);
        not_active_msg.write_byte(super::SNAPFLAG_NOT_ACTIVE);
        not_active_msg.write_byte(1);
        not_active_msg.write_data(&[0xff]);
        not_active_msg.write_delta_playerstate(None, &PlayerState::default());
        not_active_msg
            .write_bits(ENTITYNUM_NONE, GENTITYNUM_BITS)
            .expect("eof ent");
        not_active_msg.write_byte(SVC_EOF);
        let na_len = usize::try_from(not_active_msg.cursize()).expect("len");
        let _ =
            client.ingest_server_payload(2, &not_active_msg.data()[..na_len], 1020, &mut events);
        assert!(
            !client.is_ready_to_render_world(),
            "SNAPFLAG_NOT_ACTIVE snapshot must not mark world ready"
        );

        // 2. Active spawn snapshot with Railgun (7) + Gauntlet (1) (e.g., Instagib server).
        let mut spawn_ps = PlayerState {
            command_time: 2050,
            pm_type: 0, // PM_NORMAL
            weapon: 7,  // WP_RAILGUN
            ..PlayerState::default()
        };
        spawn_ps.stats[STAT_HEALTH] = 125;
        spawn_ps.stats[super::STAT_WEAPONS] = (1 << 1) | (1 << 7);
        spawn_ps.ammo[1] = -1;
        spawn_ps.ammo[7] = 999;
        spawn_ps.persistant[super::PERS_SPAWN_COUNT] = 1;
        let snap1 = build_uncompressed_snapshot_payload(0, 2050, &spawn_ps, &[], &[]);
        let _ = client.ingest_server_payload(3, &snap1, 1050, &mut events);
        assert_eq!(
            client.selected_wp_id(),
            7,
            "must adopt server spawn weapon WP_RAILGUN"
        );
        assert!(!client.is_local_player_dead());
        assert!(!client.is_local_player_spectator());

        // Switching to unowned weapon (WP_ROCKET_LAUNCHER = 5) is rejected; Gauntlet (1) allowed.
        assert!(
            !client.select_wp_id(5, 1060),
            "cannot select unowned weapon"
        );
        assert!(client.select_wp_id(1, 1060), "can select owned Gauntlet");
        assert_eq!(client.selected_wp_id(), 1);
        assert_eq!(
            client.cycle_owned_wp_id(super::MpWeaponCycleDir::Next, 1070),
            7,
            "cycling jumps to owned Railgun"
        );

        // 3. Player dies (`PM_DEAD`, health = 0, ps.weapon = 0).
        let mut dead_ps = spawn_ps;
        dead_ps.pm_type = super::PM_DEAD;
        dead_ps.stats[STAT_HEALTH] = 0;
        dead_ps.weapon = 0;
        let snap2 = build_uncompressed_snapshot_payload(0, 2200, &dead_ps, &[], &[]);
        let _ = client.ingest_server_payload(4, &snap2, 1200, &mut events);
        assert!(
            client.is_local_player_dead(),
            "PM_DEAD snapshot must report is_local_player_dead() == true"
        );

        // 4. Player respawns (`PERS_SPAWN_COUNT` increments to 2, server gives WP_MACHINEGUN = 2).
        let mut respawn_ps = PlayerState {
            command_time: 4000,
            pm_type: 0,
            weapon: 2, // WP_MACHINEGUN
            ..PlayerState::default()
        };
        respawn_ps.stats[STAT_HEALTH] = 125;
        respawn_ps.stats[super::STAT_WEAPONS] = (1 << 1) | (1 << 2);
        respawn_ps.ammo[1] = -1;
        respawn_ps.ammo[2] = 100;
        respawn_ps.persistant[super::PERS_SPAWN_COUNT] = 2;
        let snap3 = build_uncompressed_snapshot_payload(0, 4000, &respawn_ps, &[], &[]);
        let _ = client.ingest_server_payload(5, &snap3, 3000, &mut events);
        assert!(!client.is_local_player_dead());
        assert_eq!(
            client.selected_wp_id(),
            2,
            "respawn must re-sync selected_wp_id to server spawn weapon"
        );

        // 5. Spectator is NOT considered dead.
        let mut spec_ps = PlayerState {
            pm_type: 0,
            ..PlayerState::default()
        };
        spec_ps.persistant[super::PERS_TEAM] = super::TEAM_SPECTATOR;
        spec_ps.stats[STAT_HEALTH] = 0;
        let snap4 = build_uncompressed_snapshot_payload(0, 4100, &spec_ps, &[], &[]);
        let _ = client.ingest_server_payload(6, &snap4, 3100, &mut events);
        assert!(client.is_local_player_spectator());
        assert!(!client.is_local_player_dead());
    }

    fn run_localhost_move_xor_check(
        paks: &Arc<PakSet>,
        clip: &ClipMap,
        compat: ProtocolCompat,
        proto: i32,
    ) {
        let local = LocalServer::spawn_from_pak_set(
            "q3dm1",
            paks,
            LocalServerConfig {
                protocol: proto,
                protocol_compat: compat,
                max_clients: 8,
                ..LocalServerConfig::default()
            },
        )
        .expect("spawn server");
        let mut server = DedicatedServerRunner::bind_with_local_server(
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
            local,
        )
        .expect("bind server");
        let server_addr = server.local_addr().expect("addr");
        let mut renderer =
            Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(paks), 640, 480).expect("renderer");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1000,
        )
        .expect("connect");
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        let mut pred = noop_predictor;

        let mut now_ms = 1000_i32;
        let mut initial_origin = None;
        let mut post_chat_origin = None;
        let mut latest_origin = None;

        for tick in 0..100 {
            now_ms += 50;
            let _ = server.poll_and_step(now_ms, 50);
            thread::sleep(Duration::from_millis(2));
            let cmd = UserCmd {
                server_time: client.next_cmd_server_time_ms(now_ms),
                forward_move: 127,
                right_move: 64,
                weapon: client.selected_wp_id(),
                ..UserCmd::default()
            };
            let cmds = if client.state() == NetSessionState::Active {
                vec![cmd]
            } else {
                Vec::new()
            };
            renderer.begin_frame(StereoFrame::Center);
            let _ = client.poll_and_render(now_ms, &cmds, clip, &mut pred, &mut renderer);
            let _ = renderer.end_frame();
            if let Some(ps) = client.current_player_state().copied() {
                if initial_origin.is_none() && client.is_ready_to_render_world() {
                    initial_origin = Some(ps.origin);
                    assert!(ps.weapon > 0 && client.selected_wp_id() > 0);
                }
                latest_origin = Some(ps.origin);
                if tick == 30 && post_chat_origin.is_none() {
                    client.send_reliable_command("say movement check after server cmd");
                    post_chat_origin = Some(ps.origin);
                }
            }
        }

        let start = initial_origin.expect("initial spawn origin");
        let after_chat = post_chat_origin.expect("origin at chat time");
        let end = latest_origin.expect("final origin");
        let dist_total = ((end[0] - start[0]).powi(2) + (end[1] - start[1]).powi(2)).sqrt();
        let dist_after =
            ((end[0] - after_chat[0]).powi(2) + (end[1] - after_chat[1]).powi(2)).sqrt();
        assert!(dist_total > 20.0 && dist_after > 20.0);
        assert_eq!(client.pending_reliable_count(), 0);
        client.disconnect();
    }

    #[test]
    fn live_localhost_movement_weapon_xor_sync_and_packetdup_both_protocols() {
        let basedir = Path::new(DEFAULT_BASEDIR);
        let Ok(paks) = PakSet::open(basedir) else {
            return;
        };
        let paks = Arc::new(paks);
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("load ClipMap");
        run_localhost_move_xor_check(
            &paks,
            &clip,
            ProtocolCompat::Legacy,
            PROTOCOL_LEGACY_VERSION,
        );
        run_localhost_move_xor_check(&paks, &clip, ProtocolCompat::Modern, PROTOCOL_IOQ3_VERSION);
    }

    fn drive_c_ioq3ded_kill_and_respawn(
        client: &mut MpWorldClient,
        start_wall: Instant,
        initial_spawn_count: i32,
    ) {
        let now_i32 = || i32::try_from(start_wall.elapsed().as_millis() & 0x7fff_ffff).unwrap_or(0);
        client.send_reliable_command("kill");
        let kill_deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < kill_deadline && !client.is_local_player_dead() {
            let t = now_i32();
            let cmd = UserCmd {
                server_time: client.next_cmd_server_time_ms(t),
                weapon: client.selected_wp_id(),
                ..UserCmd::default()
            };
            let _ = client.poll_network(t, &[cmd]);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            client.is_local_player_dead(),
            "real C ioq3ded must transition player to PM_DEAD after kill command"
        );

        let respawn_deadline = Instant::now() + Duration::from_secs(5);
        let dead_since = Instant::now();
        while Instant::now() < respawn_deadline {
            let t = now_i32();
            let press_respawn = dead_since.elapsed() >= Duration::from_millis(1900);
            let cmd = UserCmd {
                server_time: client.next_cmd_server_time_ms(t),
                buttons: i32::from(press_respawn),
                weapon: client.selected_wp_id(),
                ..UserCmd::default()
            };
            let _ = client.poll_network(t, &[cmd]);
            if press_respawn && !client.is_local_player_dead() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let respawned_ps = *client.current_player_state().expect("respawned ps");
        assert!(
            !client.is_local_player_dead(),
            "BUTTON_ATTACK while PM_DEAD must respawn player on real C ioq3ded"
        );
        assert!(respawned_ps.stats[STAT_HEALTH] > 0 && respawned_ps.weapon > 0);
        assert!(respawned_ps.persistant[super::PERS_SPAWN_COUNT] > initial_spawn_count);
    }

    #[test]
    fn live_c_ioq3ded_spawn_move_xor_kill_and_respawn_when_configured() {
        let Ok(addr) = std::env::var("IOQ3_LIVE_C_SERVER") else {
            return;
        };
        let basedir = Path::new(DEFAULT_BASEDIR);
        let Ok(paks) = PakSet::open(basedir) else {
            return;
        };
        let paks = Arc::new(paks);
        let bsp_bytes = paks.load_bsp("q3dm1").expect("load q3dm1.bsp");
        let clip = ClipMap::load(&bsp_bytes).expect("load ClipMap");
        let mut renderer =
            Q3Renderer::from_pak_set(MockGl::new(), Arc::clone(&paks), 640, 480).expect("renderer");

        let start_wall = Instant::now();
        let now_i32 = || i32::try_from(start_wall.elapsed().as_millis() & 0x7fff_ffff).unwrap_or(0);
        let session = UdpClientSession::connect(
            &addr,
            ClientUserInfo {
                name: "RustVerifyBot".to_owned(),
                model: "sarge".to_owned(),
                ..ClientUserInfo::default()
            },
            now_i32(),
        )
        .expect("connect to live C ioq3ded");
        let mut client = MpWorldClient::new(session, MpWorldConfig::default(), &mut renderer);
        let mut pred = noop_predictor;

        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline && !client.is_ready_to_render_world() {
            let t = now_i32();
            let cmds = if client.state() == NetSessionState::Active {
                vec![UserCmd {
                    server_time: client.next_cmd_server_time_ms(t),
                    weapon: client.selected_wp_id(),
                    ..UserCmd::default()
                }]
            } else {
                Vec::new()
            };
            let _ = client.poll_network(t, &cmds);
            thread::sleep(Duration::from_millis(16));
        }
        assert!(client.is_ready_to_render_world());
        let spawn_ps = *client.current_player_state().expect("spawn ps");
        assert!(spawn_ps.weapon > 0 && spawn_ps.stats[STAT_HEALTH] > 0);
        let spawn_origin = spawn_ps.origin;
        let initial_spawn_count = spawn_ps.persistant[super::PERS_SPAWN_COUNT];

        client.send_reliable_command("say rust client live test");
        let move_end = Instant::now() + Duration::from_millis(900);
        while Instant::now() < move_end {
            let t = now_i32();
            let cmd = UserCmd {
                server_time: client.next_cmd_server_time_ms(t),
                forward_move: 127,
                weapon: client.selected_wp_id(),
                ..UserCmd::default()
            };
            renderer.begin_frame(StereoFrame::Center);
            let _ = client.poll_and_render(t, &[cmd], &clip, &mut pred, &mut renderer);
            let _ = renderer.end_frame();
            thread::sleep(Duration::from_millis(16));
        }
        let moved_ps = *client.current_player_state().expect("moved ps");
        let moved_dist = ((moved_ps.origin[0] - spawn_origin[0]).powi(2)
            + (moved_ps.origin[1] - spawn_origin[1]).powi(2))
        .sqrt();
        assert!(moved_dist > 30.0 && moved_ps.weapon > 0);

        drive_c_ioq3ded_kill_and_respawn(&mut client, start_wall, initial_spawn_count);
        client.disconnect();
    }

    #[test]
    fn set_zoom_smoothly_transitions_fov_to_zoomfov_and_back() {
        use super::{CS_SERVERINFO, MpZoomState};

        let server_sock = UdpSocket::bind("127.0.0.1:0").expect("bind dummy server");
        let server_addr = server_sock.local_addr().expect("dummy addr");
        let session = UdpClientSession::connect_addr(
            server_addr,
            ClientUserInfo::default(),
            BindScope::LoopbackOnly,
            1_000,
        )
        .expect("connect");

        let mut renderer = Q3Renderer::headless(MockGl::new(), 640, 480);
        let cfg = MpWorldConfig {
            screen_width: 640,
            screen_height: 480,
            fov: 90.0,
            ..MpWorldConfig::default()
        };
        let mut client = MpWorldClient::new(session, cfg, &mut renderer);
        let clip = ClipMap::default();
        let mut pred = noop_predictor;

        // Seed an active cgame snapshot so draw_active_frame evaluates calc_view_values.
        let mut gs = ioq3_cgame::cg_public::CgameGameState::default();
        let _ = gs.set_configstring(CS_SERVERINFO, r"\mapname\q3dm1\g_gametype\0");
        client.cgame.ingest_gamestate(&gs);

        let mut ps = PlayerState::default();
        ps.stats[STAT_HEALTH] = 100;
        ps.viewheight = 26;
        client
            .cgame
            .ingest_parsed_snapshot(ioq3_cgame::cg_public::CgameSnapshot {
                server_time: 1_000,
                ps,
                ..ioq3_cgame::cg_public::CgameSnapshot::default()
            });
        // Feed a future snapshot at t=2_000 so snapshot timeline advances cleanly through 1000..=1600.
        client
            .cgame
            .ingest_parsed_snapshot(ioq3_cgame::cg_public::CgameSnapshot {
                server_time: 2_000,
                ps,
                ..ioq3_cgame::cg_public::CgameSnapshot::default()
            });
        // Seed `CL_FirstSnapshot` server clock delta (now_ms 1000 -> server_time 1000).
        client.update_server_time_anchor(1_000, 1_000);
        client.latest_server_time = Some(2_000);

        let mut render_fov = |cl: &mut MpWorldClient, t: i32, r: &mut Q3Renderer<MockGl>| -> f32 {
            r.begin_frame(StereoFrame::Center);
            let _ = cl.render_world(t, &[], &clip, &mut pred, r);
            let _ = r.end_frame();
            cl.cgame
                .last_refdef
                .as_ref()
                .expect("render_world must populate last_refdef")
                .fov_x
        };

        // Baseline unzoomed FOV on 4:3 (640x480) = 90.0 degrees.
        client.set_zoom(MpZoomState::Normal, 22.5, 1_000);
        let base_fov = render_fov(&mut client, 1_000, &mut renderer);
        assert!(
            (base_fov - 90.0).abs() < 0.1,
            "baseline FOV should be ~90.0 deg, got {base_fov}"
        );

        // Press +zoom at t = 1000 ms (cg_zoomfov = 22.5).
        client.set_zoom(MpZoomState::Zoomed, 22.5, 1_000);

        // Mid-transition at t = 1075 ms (half of ZOOM_TIME = 150 ms):
        // holding +zoom must not restart the zoom timer.
        client.set_zoom(MpZoomState::Zoomed, 22.5, 1_075);
        let mid_in_fov = render_fov(&mut client, 1_075, &mut renderer);
        assert!(
            mid_in_fov < base_fov - 10.0 && mid_in_fov > 22.5 + 10.0,
            "mid zoom-in FOV at +75ms must interpolate smoothly between 90 and 22.5, got {mid_in_fov}"
        );

        // Fully zoomed at t = 1200 ms (>= 150 ms elapsed).
        client.set_zoom(MpZoomState::Zoomed, 22.5, 1_200);
        let full_zoom_fov = render_fov(&mut client, 1_200, &mut renderer);
        assert!(
            (full_zoom_fov - 22.5).abs() < 0.1,
            "fully zoomed FOV should reach cg_zoomfov (22.5), got {full_zoom_fov}"
        );
        assert!(
            client.cgame.view.zoom_sensitivity < 0.5,
            "zoomed mouse sensitivity should scale down, got {}",
            client.cgame.view.zoom_sensitivity
        );

        // Release -zoom at t = 1200 ms.
        client.set_zoom(MpZoomState::Normal, 22.5, 1_200);

        // Mid zoom-out at t = 1275 ms (+75 ms after release).
        client.set_zoom(MpZoomState::Normal, 22.5, 1_275);
        let mid_out_fov = render_fov(&mut client, 1_275, &mut renderer);
        assert!(
            mid_out_fov > full_zoom_fov + 10.0 && mid_out_fov < base_fov - 10.0,
            "mid zoom-out FOV at +75ms must interpolate smoothly back toward 90, got {mid_out_fov}"
        );

        // Fully unzoomed at t = 1400 ms (>= 150 ms elapsed).
        client.set_zoom(MpZoomState::Normal, 22.5, 1_400);
        let restored_fov = render_fov(&mut client, 1_400, &mut renderer);
        assert!(
            (restored_fov - 90.0).abs() < 0.1,
            "restored FOV after -zoom should return to ~90.0 deg, got {restored_fov}"
        );
        assert!(
            (client.cgame.view.zoom_sensitivity - 1.0).abs() < 1.0e-5,
            "unzoomed mouse sensitivity should return to 1.0, got {}",
            client.cgame.view.zoom_sensitivity
        );
    }

    #[test]
    fn obituary_snapshot_attacker_emits_mp_event_and_frag_center_print() {
        use ioq3_cgame::cg_obituary::OBITUARY_EVENT_ID;
        use ioq3_cgame::cg_snapshot::{CS_PLAYERS, ET_EVENTS};
        use ioq3_game::bg_public::{MOD_RAILGUN, PERS_RANK, PM_NORMAL};

        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let p0 = i32::try_from(CS_PLAYERS).expect("CS_PLAYERS fits i32");
        let gs = build_gamestate_payload(
            0,
            0,
            &[
                (0, "\\mapname\\q3dm17\\g_gametype\\0\\fraglimit\\20"),
                (p0, "n\\Kernel64\\t\\0\\model\\sarge"),
                (p0 + 1, "n\\Orbb\\t\\0\\model\\orbb"),
            ],
            0,
            0x4242,
        );
        let mut init_events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1_000, &mut init_events);

        let mut ps = PlayerState {
            client_num: 0,
            command_time: 2_000,
            pm_type: PM_NORMAL,
            ..PlayerState::default()
        };
        ps.stats[STAT_HEALTH] = 100;
        ps.persistant[PERS_SCORE] = 5;
        ps.persistant[PERS_RANK] = 0;

        let obit_ent = EntityState {
            number: 70,
            e_type: ET_EVENTS + OBITUARY_EVENT_ID,
            other_entity_num: 1,
            other_entity_num2: 0,
            event_parm: MOD_RAILGUN,
            ..EntityState::default()
        };
        let snap_bytes = build_uncompressed_snapshot_payload(0, 2_000, &ps, &[obit_ent], &[]);
        let mut ingest_events = Vec::new();
        assert_eq!(
            client.ingest_server_payload(2, &snap_bytes, 2_000, &mut ingest_events),
            1,
            "uncompressed obituary snapshot must decode cleanly"
        );

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        let summary = client.render_world_predicted(2_000, &clip, &mut pred, &mut renderer);
        assert_eq!(
            summary.events,
            vec![MpFrameEvent::Obituary(
                "Orbb^7 was railed by Kernel64^7".to_owned()
            )],
            "render_world_predicted must drain EV_OBITUARY into MpFrameEvent::Obituary"
        );
        assert_eq!(
            client
                .cgame()
                .active_center_print
                .as_ref()
                .map(|b| b.text.as_str()),
            Some("You fragged Orbb^7\n^41st^7 place with 5"),
            "local attacker must receive 2-line FFA frag center print"
        );
        assert_eq!(
            client.killer_name(),
            None,
            "local attacker was not killed so killer_name stays None"
        );
    }

    #[test]
    fn obituary_snapshot_victim_sets_killer_name_without_frag_banner() {
        use ioq3_cgame::cg_obituary::OBITUARY_EVENT_ID;
        use ioq3_cgame::cg_snapshot::{CS_PLAYERS, ET_EVENTS};
        use ioq3_game::bg_public::{MOD_RAILGUN, PM_NORMAL};

        let (_sock, mut client, mut renderer) = bind_dummy_client();
        let p0 = i32::try_from(CS_PLAYERS).expect("CS_PLAYERS fits i32");
        let gs = build_gamestate_payload(
            0,
            0,
            &[
                (0, "\\mapname\\q3dm17\\g_gametype\\0\\fraglimit\\20"),
                (p0, "n\\Kernel64\\t\\0\\model\\sarge"),
                (p0 + 1, "n\\Orbb\\t\\0\\model\\orbb"),
            ],
            1,
            0x4242,
        );
        let mut events = Vec::new();
        let _ = client.ingest_server_payload(1, &gs, 1_000, &mut events);

        let mut dead_ps = PlayerState {
            client_num: 1,
            command_time: 3_000,
            pm_type: super::PM_DEAD,
            ..PlayerState::default()
        };
        dead_ps.stats[STAT_HEALTH] = 0;

        let obit_ent = EntityState {
            number: 71,
            e_type: ET_EVENTS + OBITUARY_EVENT_ID,
            other_entity_num: 1,
            other_entity_num2: 0,
            event_parm: MOD_RAILGUN,
            ..EntityState::default()
        };
        let snap_bytes = build_uncompressed_snapshot_payload(0, 3_000, &dead_ps, &[obit_ent], &[]);
        events.clear();
        let _ = client.ingest_server_payload(2, &snap_bytes, 3_000, &mut events);

        let clip = ClipMap::default();
        let mut pred = noop_predictor;
        let summary = client.render_world(3_000, &[], &clip, &mut pred, &mut renderer);
        assert_eq!(
            summary.events,
            vec![MpFrameEvent::Obituary(
                "Orbb^7 was railed by Kernel64^7".to_owned()
            )],
            "victim client must still emit obituary notification line"
        );
        assert_eq!(
            client.killer_name(),
            Some("Kernel64^7"),
            "victim client must record attacker display name in killer_name()"
        );
        assert_eq!(
            client.cgame().active_center_print,
            None,
            "victim must never see 'You fragged' center print"
        );
        assert!(
            client.is_local_player_dead(),
            "victim PM_DEAD snapshot marks local player dead"
        );

        // Respawn snapshot clears killer_name automatically.
        let mut alive_ps = PlayerState {
            client_num: 1,
            command_time: 5_000,
            pm_type: PM_NORMAL,
            ..PlayerState::default()
        };
        alive_ps.stats[STAT_HEALTH] = 125;
        let respawn_bytes = build_uncompressed_snapshot_payload(0, 5_000, &alive_ps, &[], &[]);
        let _ = client.ingest_server_payload(3, &respawn_bytes, 5_000, &mut events);
        let _ = client.render_world(5_000, &[], &clip, &mut pred, &mut renderer);
        assert_eq!(
            client.killer_name(),
            None,
            "respawning to PM_NORMAL must clear killer_name()"
        );
    }
}
