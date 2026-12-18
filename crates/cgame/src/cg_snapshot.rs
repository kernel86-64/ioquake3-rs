//! Native Quake III Arena client-game snapshot pipeline, transition engine, and
//! server command parser (`code/cgame/cg_snapshot.c`, `code/cgame/cg_servercmds.c`).
//!
//! This module replaces the C cgame globals (`cg.snap`, `cg.nextSnap`,
//! `cg_entities[MAX_GENTITIES]`, `cgs.gameState`) with self-contained safe Rust
//! state machines:
//!
//! - [`CgSnapshot`] holds a server snapshot together with its associated reliable
//!   server command strings.
//! - [`SnapshotTimeline`] queues incoming snapshots, advances `snap` and
//!   `next_snap` so `snap.server_time <= time < next_snap.server_time`, computes
//!   `frame_interpolation`, suppresses interpolation across `EF_TELEPORT_BIT`
//!   discontinuities, and deduplicates per-entity events.
//! - [`parse_server_command`] decodes Quake III reliable server commands (`cs`,
//!   `scores`, `cp`, `print`, `chat`, `tchat`, `map_restart`, `loaddefered`).
//! - [`ConfigStringTable`] maintains the 1024-entry configstring table and emits
//!   structured [`ConfigStringChange`] and [`ConfigStringDiff`] notifications on
//!   updates.
//!
//! # Examples
//!
//! ```
//! use ioq3_cgame::cg_snapshot::{CgSnapshot, SnapshotTimeline, parse_server_command, ServerCmdEvent};
//!
//! let mut timeline = SnapshotTimeline::new();
//! timeline.push_snapshot(CgSnapshot { server_time: 1000, ..CgSnapshot::default() });
//! timeline.push_snapshot(CgSnapshot { server_time: 1100, ..CgSnapshot::default() });
//!
//! let step = timeline.process_snapshots(1025);
//! assert_eq!(step.transitioned_count, 1);
//! assert!((timeline.frame_interpolation - 0.25).abs() < 1e-6);
//!
//! assert_eq!(
//!     parse_server_command("cp \"You fragged Sarge\""),
//!     ServerCmdEvent::CenterPrint("You fragged Sarge".to_owned())
//! );
//! ```

use std::collections::VecDeque;

use ioq3_qcommon::cmd::CmdSystem;
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::player_state::{MAX_POWERUPS, PlayerState};
use ioq3_qcommon::q_shared::info_value_for_key;
use ioq3_renderer::types::MAX_MAP_AREA_BYTES;

use crate::cg_public::{CgameGameState, CgameSnapshot, MAX_CONFIGSTRINGS};
use crate::cl_parse::ParsedSnapshot;

// ---------------------------------------------------------------------------
// Constants (`code/qcommon/q_shared.h`, `code/game/bg_public.h`)
// ---------------------------------------------------------------------------

/// Snapshot was delayed by client rate limiting (`SNAPFLAG_RATE_DELAYED`).
pub const SNAPFLAG_RATE_DELAYED: i32 = 1;

/// Snapshot sent while the client is still connecting or a zombie (`SNAPFLAG_NOT_ACTIVE`).
pub const SNAPFLAG_NOT_ACTIVE: i32 = 2;

/// Toggled on every `map_restart` so snapshot transitions can suppress lerping (`SNAPFLAG_SERVERCOUNT`).
pub const SNAPFLAG_SERVERCOUNT: i32 = 4;

/// Maximum number of networked game entity slots (`MAX_GENTITIES`).
pub const MAX_GENTITIES: usize = 1024;

/// Maximum number of client slots in a match (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;

/// Maximum number of precached model configstrings (`MAX_MODELS`).
pub const MAX_MODELS: usize = 256;

/// Maximum number of precached sound configstrings (`MAX_SOUNDS`).
pub const MAX_SOUNDS: usize = 256;

/// Maximum number of teamplay location configstrings (`MAX_LOCATIONS`).
pub const MAX_LOCATIONS: usize = 64;

/// Entity flag indicating a dead player (`EF_DEAD`).
pub const EF_DEAD: i32 = 0x0000_0001;

/// Entity flag toggled whenever an entity abruptly teleports (`EF_TELEPORT_BIT`).
pub const EF_TELEPORT_BIT: i32 = 0x0000_0004;

/// Entity flag marking an event-only entity whose owner is in `other_entity_num` (`EF_PLAYER_EVENT`).
pub const EF_PLAYER_EVENT: i32 = 0x0000_0010;

/// First sequence-toggle bit masked into `EntityState::event` (`EV_EVENT_BIT1`).
pub const EV_EVENT_BIT1: i32 = 0x0000_0100;

/// Second sequence-toggle bit masked into `EntityState::event` (`EV_EVENT_BIT2`).
pub const EV_EVENT_BIT2: i32 = 0x0000_0200;

/// Combined mask of the two event sequence-toggle bits (`EV_EVENT_BITS`).
pub const EV_EVENT_BITS: i32 = EV_EVENT_BIT1 | EV_EVENT_BIT2;

/// Duration in milliseconds an entity's previous event remains suppressed across resets (`EVENT_VALID_MSEC`).
pub const EVENT_VALID_MSEC: i32 = 300;

/// Entity type for players (`ET_PLAYER`).
pub const ET_PLAYER: i32 = 1;

/// Entity type for non-rendered entities (`ET_INVISIBLE`).
pub const ET_INVISIBLE: i32 = 10;

/// Base entity type for freestanding event-only entities (`ET_EVENTS`).
pub const ET_EVENTS: i32 = 13;

/// Non-parametric trajectory interpolated linearly between snapshots (`TR_INTERPOLATE`).
pub const TR_INTERPOLATE: i32 = 1;

/// Spectator player movement type (`PM_SPECTATOR`).
pub const PM_SPECTATOR: i32 = 2;

/// Intermission player movement type (`PM_INTERMISSION`).
pub const PM_INTERMISSION: i32 = 5;

/// Health threshold at or below which a player is gibbed and invisible (`GIB_HEALTH`).
pub const GIB_HEALTH: i32 = -40;

/// Index of player health inside `PlayerState::stats` (`STAT_HEALTH`).
pub const STAT_HEALTH: usize = 0;

/// Sentinel score value when only one player is present (`SCORE_NOT_PRESENT`).
pub const SCORE_NOT_PRESENT: i32 = -9999;

/// Configstring index for server info cvars (`CS_SERVERINFO`).
pub const CS_SERVERINFO: usize = 0;

/// Configstring index for server-to-client system cvars (`CS_SYSTEMINFO`).
pub const CS_SYSTEMINFO: usize = 1;

/// Configstring index for background music tracks (`CS_MUSIC`).
pub const CS_MUSIC: usize = 2;

/// Configstring index for the map worldspawn message (`CS_MESSAGE`).
pub const CS_MESSAGE: usize = 3;

/// Configstring index for the server message of the day (`CS_MOTD`).
pub const CS_MOTD: usize = 4;

/// Configstring index for the match warmup end timestamp (`CS_WARMUP`).
pub const CS_WARMUP: usize = 5;

/// Configstring index for the leading or red-team score (`CS_SCORES1`).
pub const CS_SCORES1: usize = 6;

/// Configstring index for the runner-up or blue-team score (`CS_SCORES2`).
pub const CS_SCORES2: usize = 7;

/// Configstring index for active global vote start time (`CS_VOTE_TIME`).
pub const CS_VOTE_TIME: usize = 8;

/// Configstring index for active global vote display text (`CS_VOTE_STRING`).
pub const CS_VOTE_STRING: usize = 9;

/// Configstring index for global vote "yes" count (`CS_VOTE_YES`).
pub const CS_VOTE_YES: usize = 10;

/// Configstring index for global vote "no" count (`CS_VOTE_NO`).
pub const CS_VOTE_NO: usize = 11;

/// Configstring base index for per-team vote start times (`CS_TEAMVOTE_TIME`).
pub const CS_TEAMVOTE_TIME: usize = 12;

/// Configstring base index for per-team vote text (`CS_TEAMVOTE_STRING`).
pub const CS_TEAMVOTE_STRING: usize = 14;

/// Configstring base index for per-team vote "yes" counts (`CS_TEAMVOTE_YES`).
pub const CS_TEAMVOTE_YES: usize = 16;

/// Configstring base index for per-team vote "no" counts (`CS_TEAMVOTE_NO`).
pub const CS_TEAMVOTE_NO: usize = 18;

/// Configstring index for the game version identifier (`CS_GAME_VERSION`).
pub const CS_GAME_VERSION: usize = 20;

/// Configstring index for the current level start timestamp in milliseconds (`CS_LEVEL_START_TIME`).
pub const CS_LEVEL_START_TIME: usize = 21;

/// Configstring index indicating intermission has started (`CS_INTERMISSION`).
pub const CS_INTERMISSION: usize = 22;

/// Configstring index for CTF flag status bytes (`CS_FLAGSTATUS`).
pub const CS_FLAGSTATUS: usize = 23;

/// Configstring index for dynamic shader remap directives (`CS_SHADERSTATE`).
pub const CS_SHADERSTATE: usize = 24;

/// Configstring index for bot metadata (`CS_BOTINFO`).
pub const CS_BOTINFO: usize = 25;

/// Configstring index for present item bit-characters (`CS_ITEMS`).
pub const CS_ITEMS: usize = 27;

/// Configstring base index for registered model paths (`CS_MODELS`).
pub const CS_MODELS: usize = 32;

/// Configstring base index for registered sound paths (`CS_SOUNDS`).
pub const CS_SOUNDS: usize = CS_MODELS + MAX_MODELS;

/// Configstring base index for per-client info strings (`CS_PLAYERS`).
pub const CS_PLAYERS: usize = CS_SOUNDS + MAX_SOUNDS;

/// Configstring base index for teamplay location names (`CS_LOCATIONS`).
pub const CS_LOCATIONS: usize = CS_PLAYERS + MAX_CLIENTS;

/// Configstring base index for particle shader names (`CS_PARTICLES`).
pub const CS_PARTICLES: usize = CS_LOCATIONS + MAX_LOCATIONS;

/// Number of integer tokens encoded per player row in the `scores` server command.
const SCORE_FIELDS_PER_CLIENT: i32 = 14;

/// Escape byte inserted by the server into `chat` / `tchat` messages and stripped by cgame.
const CHAT_ESCAPE_CHAR: char = '\x19';

// ---------------------------------------------------------------------------
// Numeric conversion helpers
// ---------------------------------------------------------------------------

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "interpolation fraction is computed in f64 from exact i32 timestamps and clamped to 0.0..=1.0 before narrowing to f32"
)]
const fn f64_to_f32(value: f64) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "matches C implicit int-to-float conversion for movementDir in BG_PlayerStateToEntityState"
)]
const fn i32_to_f32(value: i32) -> f32 {
    value as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "matches C SnapVector truncation toward zero ((int)v)"
)]
fn snap_component(value: f32) -> f32 {
    i32_to_f32(value as i32)
}

/// C-compatible `atoi` over an ASCII byte slice (leading whitespace, optional sign, base-10 digits).
fn c_atoi_bytes(bytes: &[u8]) -> i32 {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = &bytes[..end];
    let mut i = 0_usize;
    while i < s.len() && i32::from(i8::from_ne_bytes([s[i]])) <= 32 {
        i += 1;
    }
    let mut sign = 1_i32;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        if s[i] == b'-' {
            sign = -1;
        }
        i += 1;
    }
    let mut value = 0_i32;
    while i < s.len() && s[i].is_ascii_digit() {
        value = value.wrapping_mul(10).wrapping_add(i32::from(s[i] - b'0'));
        i += 1;
    }
    value.wrapping_mul(sign)
}

/// C-compatible `atoi` over a string slice.
fn c_atoi_str(s: &str) -> i32 {
    c_atoi_bytes(s.as_bytes())
}

// ---------------------------------------------------------------------------
// 1. Snapshot Data Model (`CgSnapshot`)
// ---------------------------------------------------------------------------

/// Native client-game snapshot (`snapshot_t` in `code/cgame/cg_public.h`).
#[derive(Clone, Debug, PartialEq)]
pub struct CgSnapshot {
    /// Snapshot status bitmask (`SNAPFLAG_RATE_DELAYED`, `SNAPFLAG_NOT_ACTIVE`, `SNAPFLAG_SERVERCOUNT`).
    pub snap_flags: i32,
    /// Round-trip ping to the server in milliseconds.
    pub ping: i32,
    /// Authoritative server simulation timestamp in milliseconds.
    pub server_time: i32,
    /// Portal area visibility bitmask (`MAX_MAP_AREA_BYTES` = 32 bytes).
    pub areamask: [u8; MAX_MAP_AREA_BYTES],
    /// Local player state at `server_time`.
    pub ps: PlayerState,
    /// Active entity states included in this snapshot.
    pub entities: Vec<EntityState>,
    /// Reliable server command strings delivered with this snapshot.
    pub server_commands: Vec<String>,
}

impl Default for CgSnapshot {
    fn default() -> Self {
        Self {
            snap_flags: 0,
            ping: 0,
            server_time: 0,
            areamask: [0; MAX_MAP_AREA_BYTES],
            ps: PlayerState::default(),
            entities: Vec::new(),
            server_commands: Vec::new(),
        }
    }
}

impl CgSnapshot {
    /// Returns whether this snapshot represents an active world frame (without `SNAPFLAG_NOT_ACTIVE`).
    #[must_use]
    pub const fn is_active(&self) -> bool {
        (self.snap_flags & SNAPFLAG_NOT_ACTIVE) == 0
    }

    /// Build a [`CgSnapshot`] from a wire-decoded [`ParsedSnapshot`], ping, and reliable commands.
    #[must_use]
    pub fn from_parsed(parsed: &ParsedSnapshot, ping: i32, server_commands: Vec<String>) -> Self {
        Self {
            snap_flags: parsed.snap_flags,
            ping,
            server_time: parsed.server_time,
            areamask: parsed.areamask,
            ps: parsed.ps,
            entities: parsed.entities.clone(),
            server_commands,
        }
    }
}

impl From<CgameSnapshot> for CgSnapshot {
    fn from(snap: CgameSnapshot) -> Self {
        Self {
            snap_flags: snap.snap_flags,
            ping: snap.ping,
            server_time: snap.server_time,
            areamask: snap.areamask,
            ps: snap.ps,
            entities: snap.entities,
            server_commands: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Snapshot Queue & Transition State Machine (`SnapshotTimeline`)
// ---------------------------------------------------------------------------

/// Controls whether coordinates are truncated to integer grid points during
/// [`player_state_to_entity_state`] (`snap` flag in `BG_PlayerStateToEntityState`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum SnapRounding {
    /// Preserve exact floating-point coordinates (`qfalse`).
    #[default]
    Exact,
    /// Truncate origin and view-angle components toward zero (`qtrue` / `SnapVector`).
    SnapToInt,
}

/// Derive an [`EntityState`] from a [`PlayerState`] (`BG_PlayerStateToEntityState` in `bg_misc.c`).
pub fn player_state_to_entity_state(
    ps: &PlayerState,
    out: &mut EntityState,
    rounding: SnapRounding,
) {
    out.e_type = if ps.pm_type == PM_INTERMISSION
        || ps.pm_type == PM_SPECTATOR
        || ps.stats[STAT_HEALTH] <= GIB_HEALTH
    {
        ET_INVISIBLE
    } else {
        ET_PLAYER
    };

    out.number = ps.client_num;

    out.pos.tr_type = TR_INTERPOLATE;
    out.pos.tr_base = match rounding {
        SnapRounding::Exact => ps.origin,
        SnapRounding::SnapToInt => [
            snap_component(ps.origin[0]),
            snap_component(ps.origin[1]),
            snap_component(ps.origin[2]),
        ],
    };
    out.pos.tr_delta = ps.velocity;

    out.apos.tr_type = TR_INTERPOLATE;
    out.apos.tr_base = match rounding {
        SnapRounding::Exact => ps.viewangles,
        SnapRounding::SnapToInt => [
            snap_component(ps.viewangles[0]),
            snap_component(ps.viewangles[1]),
            snap_component(ps.viewangles[2]),
        ],
    };

    out.angles2[1] = i32_to_f32(ps.movement_dir);
    out.legs_anim = ps.legs_anim;
    out.torso_anim = ps.torso_anim;
    out.client_num = ps.client_num;

    out.e_flags = if ps.stats[STAT_HEALTH] <= 0 {
        ps.e_flags | EF_DEAD
    } else {
        ps.e_flags & !EF_DEAD
    };

    if ps.external_event != 0 {
        out.event = ps.external_event;
        out.event_parm = ps.external_event_parm;
    }

    out.weapon = ps.weapon;
    out.ground_entity_num = ps.ground_entity_num;

    let mut powerups = 0_i32;
    for (i, &timer) in ps.powerups.iter().enumerate().take(MAX_POWERUPS) {
        if timer != 0 {
            powerups |= 1 << i;
        }
    }
    out.powerups = powerups;

    out.loop_sound = ps.loop_sound;
    out.generic1 = ps.generic1;
}

/// Compute the snapshot interpolation fraction `(render_time_ms - snap_time_ms) / (next_snap_time_ms - snap_time_ms)`
/// clamped to `0.0..=1.0` (`CG_AddPacketEntities`).
///
/// Returns `0.0` whenever `next_snap_time_ms <= snap_time_ms`.
#[must_use]
pub fn compute_frame_interpolation(
    render_time_ms: i32,
    snap_time_ms: i32,
    next_snap_time_ms: i32,
) -> f32 {
    let delta = f64::from(next_snap_time_ms) - f64::from(snap_time_ms);
    if delta <= 0.0 {
        return 0.0;
    }
    let elapsed = f64::from(render_time_ms) - f64::from(snap_time_ms);
    f64_to_f32((elapsed / delta).clamp(0.0, 1.0))
}

/// Per-entity state maintained across snapshot transitions (`centity_t` in `cg_local.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackedEntity {
    /// Entity state from the active snapshot (`cg.snap`).
    pub current_state: EntityState,
    /// Entity state from the upcoming snapshot (`cg.nextSnap`), if present.
    pub next_state: EntityState,
    /// True when `next_state` is valid to interpolate towards from `current_state`.
    pub interpolate: bool,
    /// True when this entity is present in the active snapshot (`cg.snap`).
    pub current_valid: bool,
    /// Raw `event` word most recently dispatched, used to suppress duplicate firing.
    pub previous_event: i32,
    /// Server time at which missile/effect trails last stepped (`trailTime`).
    pub trail_time: i32,
    /// Server time of the most recent snapshot containing this entity (`snapShotTime`).
    pub snapshot_time: i32,
    /// Last reset or evaluated world origin (`lerpOrigin`).
    pub lerp_origin: [f32; 3],
    /// Last reset or evaluated world orientation angles (`lerpAngles`).
    pub lerp_angles: [f32; 3],
}

/// Events and commands emitted by a single [`SnapshotTimeline::process_snapshots`] call.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SnapshotStepEvents {
    /// Number of snapshot transitions performed during this step (including initial snapshot activation).
    pub transitioned_count: usize,
    /// Newly fired entity events as `(entity_num, event, event_parm)` with `EV_EVENT_BITS` masked off.
    pub new_events: Vec<(i32, i32, i32)>,
    /// Reliable server commands accumulated from each snapshot transitioned into during this step.
    pub server_commands: Vec<String>,
    /// True if the local player teleported (or the server restarted) across any transition in this step.
    pub teleported: bool,
}

/// Stateful Quake III snapshot queue and transition engine (`code/cgame/cg_snapshot.c`).
#[derive(Clone, Debug)]
pub struct SnapshotTimeline {
    /// Currently active snapshot (`cg.snap`), satisfying `snap.server_time <= time`.
    pub snap: Option<CgSnapshot>,
    /// Upcoming snapshot (`cg.nextSnap`), satisfying `time < next_snap.server_time` when present.
    pub next_snap: Option<CgSnapshot>,
    /// FIFO queue of received snapshots awaiting consumption.
    pub active_snapshots: VecDeque<CgSnapshot>,
    /// Sequence count of snapshots pushed into the timeline (`cg.latestSnapshotNum`).
    pub latest_snapshot_num: i32,
    /// Sequence count of snapshots popped and processed (`cgs.processedSnapshotNum`).
    pub processed_snapshot_num: i32,
    /// Current client render timestamp in milliseconds (`cg.time`).
    pub time: i32,
    /// Normalized interpolation factor in `0.0..=1.0` between `snap` and `next_snap` (`cg.frameInterpolation`).
    pub frame_interpolation: f32,
    /// True when the player cannot interpolate into `next_snap` due to teleport, follow change, or restart.
    pub next_frame_teleport: bool,
    /// True when the local player teleported across a transition during the most recent step.
    pub this_frame_teleport: bool,
    /// Tracked entity state slots indexed by entity number (`0..MAX_GENTITIES`).
    pub entity_slots: Vec<TrackedEntity>,
}

impl Default for SnapshotTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotTimeline {
    /// Create an empty snapshot timeline with `MAX_GENTITIES` (1024) zero-initialized entity slots.
    #[must_use]
    pub fn new() -> Self {
        Self {
            snap: None,
            next_snap: None,
            active_snapshots: VecDeque::new(),
            latest_snapshot_num: 0,
            processed_snapshot_num: 0,
            time: 0,
            frame_interpolation: 0.0,
            next_frame_teleport: false,
            this_frame_teleport: false,
            entity_slots: vec![TrackedEntity::default(); MAX_GENTITIES],
        }
    }

    /// Enqueue a newly arrived server snapshot (`cg.latestSnapshotNum++`).
    pub fn push_snapshot(&mut self, snap: CgSnapshot) {
        self.latest_snapshot_num = self.latest_snapshot_num.saturating_add(1);
        self.active_snapshots.push_back(snap);
    }

    /// Look up a tracked entity slot by entity number (`0..MAX_GENTITIES`).
    #[must_use]
    pub fn entity(&self, entity_num: usize) -> Option<&TrackedEntity> {
        self.entity_slots.get(entity_num)
    }

    /// Compute the interpolated world origin for `entity_num` using the current `frame_interpolation`.
    ///
    /// Returns `None` if `entity_num` is out of range or not currently valid. When interpolation is
    /// suppressed (for example after an `EF_TELEPORT_BIT` flip or when `next_snap` is absent),
    /// returns `current_state.pos.tr_base` without blending towards `next_state`.
    #[must_use]
    pub fn interpolated_entity_origin(&self, entity_num: usize) -> Option<[f32; 3]> {
        let cent = self.entity_slots.get(entity_num)?;
        if !cent.current_valid {
            return None;
        }
        let cur = cent.current_state.pos.tr_base;
        if cent.interpolate && self.next_snap.is_some() {
            let next = cent.next_state.pos.tr_base;
            let f = self.frame_interpolation;
            Some([
                cur[0] + f * (next[0] - cur[0]),
                cur[1] + f * (next[1] - cur[1]),
                cur[2] + f * (next[2] - cur[2]),
            ])
        } else {
            Some(cur)
        }
    }

    /// Compute the interpolated local player origin between `snap.ps` and `next_snap.ps`.
    ///
    /// Suppresses interpolation and returns `snap.ps.origin` whenever `next_frame_teleport` is
    /// set or `next_snap` is unavailable (`CG_InterpolatePlayerState`).
    #[must_use]
    pub fn interpolated_player_origin(&self) -> Option<[f32; 3]> {
        let snap = self.snap.as_ref()?;
        let cur = snap.ps.origin;
        if let Some(next_snap) = &self.next_snap
            && !self.next_frame_teleport
            && next_snap.server_time > snap.server_time
        {
            let next = next_snap.ps.origin;
            let f = self.frame_interpolation;
            return Some([
                cur[0] + f * (next[0] - cur[0]),
                cur[1] + f * (next[1] - cur[1]),
                cur[2] + f * (next[2] - cur[2]),
            ]);
        }
        Some(cur)
    }

    /// Advance the snapshot state machine to `render_time_ms` (`CG_ProcessSnapshots`).
    ///
    /// Populates `snap` and `next_snap` such that `snap.server_time <= self.time < next_snap.server_time`
    /// (when a future snapshot is available), updates `frame_interpolation`, and returns all
    /// transition counts, deduplicated entity events, server commands, and teleport status from
    /// this step.
    pub fn process_snapshots(&mut self, render_time_ms: i32) -> SnapshotStepEvents {
        self.time = render_time_ms;
        self.this_frame_teleport = false;
        let mut events = SnapshotStepEvents::default();

        // Acquire the very first active snapshot (`SNAPFLAG_NOT_ACTIVE` snapshots are skipped).
        while self.snap.is_none() {
            let Some(candidate) = self.read_next_snapshot() else {
                self.frame_interpolation = 0.0;
                return events;
            };
            if candidate.is_active() {
                self.set_initial_snapshot(candidate, &mut events);
            }
        }

        // Advance `snap` -> `next_snap` until `self.time` falls inside `[snap, next_snap)` or
        // the incoming snapshot queue is exhausted.
        loop {
            if self.next_snap.is_none() {
                let Some(next) = self.read_next_snapshot() else {
                    break;
                };
                self.set_next_snap(next);
            }

            let (Some(cur_snap), Some(next_snap)) = (&self.snap, &self.next_snap) else {
                break;
            };

            if next_snap.server_time < cur_snap.server_time {
                // Server time jumped backwards (e.g. map restart): step immediately into `next_snap`.
                self.next_frame_teleport = true;
                self.transition_snapshot(&mut events);
                continue;
            }

            let has_queued_time_reset = self
                .active_snapshots
                .iter()
                .any(|queued| queued.server_time < cur_snap.server_time);
            if self.time < cur_snap.server_time && !has_queued_time_reset {
                // Clamp render time forward to `snap.server_time` (e.g. right after `vid_restart`).
                self.time = cur_snap.server_time;
            }

            if self.time >= cur_snap.server_time && self.time < next_snap.server_time {
                break;
            }

            self.transition_snapshot(&mut events);
        }

        if let Some(cur_snap) = &self.snap {
            if self.time < cur_snap.server_time {
                self.time = cur_snap.server_time;
            }
            self.frame_interpolation = match &self.next_snap {
                Some(next_snap) => compute_frame_interpolation(
                    self.time,
                    cur_snap.server_time,
                    next_snap.server_time,
                ),
                None => 0.0,
            };
        } else {
            self.frame_interpolation = 0.0;
        }

        events
    }

    /// Pop the oldest queued snapshot (`CG_ReadNextSnapshot`).
    fn read_next_snapshot(&mut self) -> Option<CgSnapshot> {
        let snap = self.active_snapshots.pop_front()?;
        self.processed_snapshot_num = self.processed_snapshot_num.saturating_add(1);
        Some(snap)
    }

    /// Activate the very first snapshot (`CG_SetInitialSnapshot`).
    fn set_initial_snapshot(&mut self, snap: CgSnapshot, events: &mut SnapshotStepEvents) {
        let server_time = snap.server_time;
        let render_time = self.time.max(server_time);
        let ps_in_entities = snap
            .entities
            .iter()
            .any(|es| es.number == snap.ps.client_num);

        if !ps_in_entities
            && let Some(client_slot) = entity_slot_mut(&mut self.entity_slots, snap.ps.client_num)
        {
            player_state_to_entity_state(
                &snap.ps,
                &mut client_slot.current_state,
                SnapRounding::Exact,
            );
            client_slot.interpolate = false;
            client_slot.current_valid = true;
            client_slot.snapshot_time = server_time;
        }

        events
            .server_commands
            .extend(snap.server_commands.iter().cloned());

        for es in &snap.entities {
            if let Some(cent) = entity_slot_mut(&mut self.entity_slots, es.number) {
                cent.current_state = *es;
                cent.interpolate = false;
                cent.current_valid = true;

                reset_entity(cent, render_time, server_time);
                check_events(cent, &mut events.new_events);
                cent.snapshot_time = server_time;
            }
        }

        self.snap = Some(snap);
        self.next_frame_teleport = false;
        events.transitioned_count += 1;
    }

    /// Stage an incoming snapshot as `next_snap` and compute per-entity interpolation eligibility
    /// (`CG_SetNextSnap`).
    fn set_next_snap(&mut self, next: CgSnapshot) {
        let Some(cur_snap) = &self.snap else {
            return;
        };

        let ps_teleport = ((next.ps.e_flags ^ cur_snap.ps.e_flags) & EF_TELEPORT_BIT) != 0;
        let client_changed = next.ps.client_num != cur_snap.ps.client_num;
        let server_restarted =
            ((next.snap_flags ^ cur_snap.snap_flags) & SNAPFLAG_SERVERCOUNT) != 0;
        let time_backwards = next.server_time < cur_snap.server_time;

        self.next_frame_teleport =
            ps_teleport || client_changed || server_restarted || time_backwards;

        let next_ps_in_entities = next
            .entities
            .iter()
            .any(|es| es.number == next.ps.client_num);
        if !next_ps_in_entities
            && let Some(next_client_slot) =
                entity_slot_mut(&mut self.entity_slots, next.ps.client_num)
        {
            player_state_to_entity_state(
                &next.ps,
                &mut next_client_slot.next_state,
                SnapRounding::Exact,
            );
        }
        let cur_ps_in_entities = next
            .entities
            .iter()
            .any(|es| es.number == cur_snap.ps.client_num);
        if !cur_ps_in_entities
            && let Some(cur_client_slot) =
                entity_slot_mut(&mut self.entity_slots, cur_snap.ps.client_num)
        {
            cur_client_slot.interpolate = !self.next_frame_teleport;
        }

        for es in &next.entities {
            if let Some(cent) = entity_slot_mut(&mut self.entity_slots, es.number) {
                cent.next_state = *es;
                let teleport_mismatch =
                    ((cent.current_state.e_flags ^ es.e_flags) & EF_TELEPORT_BIT) != 0;
                cent.interpolate = cent.current_valid && !teleport_mismatch && !server_restarted;
            }
        }

        self.next_snap = Some(next);
    }

    /// Promote `next_snap` into `snap`, reset non-interpolated entities, and fire events
    /// (`CG_TransitionSnapshot` + `CG_TransitionEntity`).
    fn transition_snapshot(&mut self, events: &mut SnapshotStepEvents) {
        let Some(old_snap) = self.snap.take() else {
            return;
        };
        let Some(new_snap) = self.next_snap.take() else {
            self.snap = Some(old_snap);
            return;
        };

        // Execute reliable server commands before transitioning entities.
        events
            .server_commands
            .extend(new_snap.server_commands.iter().cloned());

        // Clear `current_valid` for entities belonging to the retiring snapshot.
        for es in &old_snap.entities {
            if let Some(cent) = entity_slot_mut(&mut self.entity_slots, es.number) {
                cent.current_valid = false;
            }
        }
        if let Some(old_client_slot) =
            entity_slot_mut(&mut self.entity_slots, old_snap.ps.client_num)
        {
            old_client_slot.current_valid = false;
        }

        let new_server_time = new_snap.server_time;
        let render_time = self.time;

        // Detect player-state teleport or server restart across the transition.
        let teleported = ((new_snap.ps.e_flags ^ old_snap.ps.e_flags) & EF_TELEPORT_BIT) != 0
            || new_snap.ps.client_num != old_snap.ps.client_num
            || ((new_snap.snap_flags ^ old_snap.snap_flags) & SNAPFLAG_SERVERCOUNT) != 0
            || new_snap.server_time < old_snap.server_time;
        if teleported {
            self.this_frame_teleport = true;
            events.teleported = true;
        }

        // Update local player entity slot when not explicitly overridden in `new_snap.entities`.
        let new_ps_in_entities = new_snap
            .entities
            .iter()
            .any(|es| es.number == new_snap.ps.client_num);
        if !new_ps_in_entities
            && let Some(client_slot) =
                entity_slot_mut(&mut self.entity_slots, new_snap.ps.client_num)
        {
            player_state_to_entity_state(
                &new_snap.ps,
                &mut client_slot.current_state,
                SnapRounding::Exact,
            );
            client_slot.interpolate = false;
            client_slot.current_valid = true;
            client_slot.snapshot_time = new_server_time;
        }

        // Transition every entity present in the new snapshot (`CG_TransitionEntity`).
        for es in &new_snap.entities {
            if let Some(cent) = entity_slot_mut(&mut self.entity_slots, es.number) {
                cent.current_state = cent.next_state;
                cent.current_valid = true;

                if !cent.interpolate {
                    reset_entity(cent, render_time, new_server_time);
                }

                // Clear until the next `set_next_snap` proves continuity.
                cent.interpolate = false;

                check_events(cent, &mut events.new_events);
                cent.snapshot_time = new_server_time;
            }
        }

        self.snap = Some(new_snap);
        self.next_frame_teleport = false;
        events.transitioned_count += 1;
    }
}

/// Bounds-checked lookup into `entity_slots`.
fn entity_slot_mut(slots: &mut [TrackedEntity], entity_num: i32) -> Option<&mut TrackedEntity> {
    let idx = usize::try_from(entity_num).ok()?;
    slots.get_mut(idx)
}

/// Port of `CG_ResetEntity`: clears stale `previous_event`, resets `trail_time`, and snaps lerp vectors.
fn reset_entity(cent: &mut TrackedEntity, render_time_ms: i32, snap_server_time: i32) {
    if cent.snapshot_time < render_time_ms.saturating_sub(EVENT_VALID_MSEC) {
        cent.previous_event = 0;
    }
    cent.trail_time = snap_server_time;
    cent.lerp_origin = cent.current_state.origin;
    cent.lerp_angles = cent.current_state.angles;
}

/// Port of `CG_CheckEvents`: deduplicates event-only and riding entity events via `previous_event`.
fn check_events(cent: &mut TrackedEntity, out_events: &mut Vec<(i32, i32, i32)>) {
    if cent.current_state.e_type > ET_EVENTS {
        if cent.previous_event != 0 {
            return;
        }
        if (cent.current_state.e_flags & EF_PLAYER_EVENT) != 0 {
            cent.current_state.number = cent.current_state.other_entity_num;
        }
        cent.previous_event = 1;
        cent.current_state.event = cent.current_state.e_type - ET_EVENTS;
    } else {
        if cent.current_state.event == cent.previous_event {
            return;
        }
        cent.previous_event = cent.current_state.event;
        if (cent.current_state.event & !EV_EVENT_BITS) == 0 {
            return;
        }
    }

    let event = cent.current_state.event & !EV_EVENT_BITS;
    if event != 0 {
        out_events.push((
            cent.current_state.number,
            event,
            cent.current_state.event_parm,
        ));
    }
}

// ---------------------------------------------------------------------------
// 3. Server Command Parser (`code/cgame/cg_servercmds.c`)
// ---------------------------------------------------------------------------

/// Destination channel for a chat command (`chat` vs `tchat`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ChatChannel {
    /// Global chat visible to all clients (`chat`).
    All,
    /// Team-only chat visible to teammates (`tchat`).
    Team,
}

/// One player row parsed from a `scores` reliable server command (`CG_ParseScores`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ParsedScoreRow {
    /// Client slot index (`0..MAX_CLIENTS`, clamped to `0` if out of range as in C).
    pub client: i32,
    /// Player score / frags.
    pub score: i32,
    /// Client round-trip ping in milliseconds.
    pub ping: i32,
    /// Connected match time in minutes.
    pub time: i32,
    /// Scoreboard bit flags (`scoreFlags`).
    pub score_flags: i32,
    /// Active powerup bitmask (`powerups`).
    pub powerups: i32,
    /// Weapon hit accuracy percentage.
    pub accuracy: i32,
    /// Impressive medal count.
    pub impressive_count: i32,
    /// Excellent medal count.
    pub excellent_count: i32,
    /// Gauntlet kill medal count (`guantletCount` in C).
    pub gauntlet_count: i32,
    /// Base/flag defense medal count.
    pub defend_count: i32,
    /// Flag assist medal count.
    pub assist_count: i32,
    /// Non-zero when the player has zero deaths (`perfect`).
    pub perfect: i32,
    /// CTF flag capture count.
    pub captures: i32,
}

/// Structured command decoded by [`parse_server_command`] (`CG_ServerCommand`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ServerCmdEvent {
    /// Configstring update (`cs <index> <value>`).
    ConfigString {
        /// Configstring index (`0..MAX_CONFIGSTRINGS`).
        index: usize,
        /// New string payload.
        value: String,
    },
    /// Scoreboard snapshot (`scores <num_scores> <score1> <score2> <rows...>`).
    Scores {
        /// Number of player rows (`0..=MAX_CLIENTS`).
        num_scores: usize,
        /// First / red team score (`cg.teamScores[0]`).
        score1: i32,
        /// Second / blue team score (`cg.teamScores[1]`).
        score2: i32,
        /// Parsed per-client scoreboard entries.
        rows: Vec<ParsedScoreRow>,
    },
    /// Center-screen announcement banner (`cp <msg>`).
    CenterPrint(String),
    /// Console / notify text message (`print <msg>`).
    Print(String),
    /// Global or team chat message (`chat <msg>` / `tchat <msg>`), with `\x19` stripped.
    Chat {
        /// Sanitized chat text with Quake III `\x19` escape markers removed.
        text: String,
        /// Chat channel (`ChatChannel::All` or `ChatChannel::Team`).
        team: ChatChannel,
    },
    /// Server map restart notification (`map_restart`).
    MapRestart,
    /// Request to load deferred player models (`loaddefered`).
    LoadDeferred,
    /// Unrecognized or malformed server command string.
    Unknown(String),
}

/// Remove the Quake III chat separator escape byte (`\x19`) (`CG_RemoveChatEscapeChar`).
#[must_use]
pub fn strip_chat_escape_chars(text: &str) -> String {
    text.chars().filter(|&ch| ch != CHAT_ESCAPE_CHAR).collect()
}

/// Parse one reliable server command string (`CG_ServerCommand` in `code/cgame/cg_servercmds.c`).
///
/// Uses Quake III's `Cmd_TokenizeString` tokenization semantics so quoted arguments
/// (including backslash-delimited info strings and strings containing spaces) match C.
#[must_use]
pub fn parse_server_command(cmd: &str) -> ServerCmdEvent {
    let mut tokenizer = CmdSystem::new();
    tokenizer.tokenize_string(Some(cmd.as_bytes()));
    if tokenizer.argc() <= 0 {
        return ServerCmdEvent::Unknown(cmd.to_owned());
    }

    let op_bytes = tokenizer.argv(0);
    let Ok(op) = std::str::from_utf8(op_bytes) else {
        return ServerCmdEvent::Unknown(cmd.to_owned());
    };

    match op {
        "cs" => parse_cs_command(&tokenizer, cmd),
        "scores" => parse_scores_command(&tokenizer),
        "cp" => ServerCmdEvent::CenterPrint(args_from_lossy(&tokenizer, 1)),
        "print" => ServerCmdEvent::Print(args_from_lossy(&tokenizer, 1)),
        "chat" => ServerCmdEvent::Chat {
            text: strip_chat_escape_chars(&args_from_lossy(&tokenizer, 1)),
            team: ChatChannel::All,
        },
        "tchat" => ServerCmdEvent::Chat {
            text: strip_chat_escape_chars(&args_from_lossy(&tokenizer, 1)),
            team: ChatChannel::Team,
        },
        "map_restart" => ServerCmdEvent::MapRestart,
        "loaddefered" => ServerCmdEvent::LoadDeferred,
        _ => ServerCmdEvent::Unknown(cmd.to_owned()),
    }
}

fn parse_cs_command(tokenizer: &CmdSystem, raw_cmd: &str) -> ServerCmdEvent {
    if tokenizer.argc() < 2 {
        return ServerCmdEvent::Unknown(raw_cmd.to_owned());
    }
    let Ok(index_str) = std::str::from_utf8(tokenizer.argv(1)) else {
        return ServerCmdEvent::Unknown(raw_cmd.to_owned());
    };
    let Ok(index) = index_str.parse::<usize>() else {
        return ServerCmdEvent::Unknown(raw_cmd.to_owned());
    };
    if index >= MAX_CONFIGSTRINGS {
        return ServerCmdEvent::Unknown(raw_cmd.to_owned());
    }
    let value = args_from_lossy(tokenizer, 2);
    ServerCmdEvent::ConfigString { index, value }
}

fn parse_scores_command(tokenizer: &CmdSystem) -> ServerCmdEvent {
    let max_clients_i32 = i32::try_from(MAX_CLIENTS).unwrap_or(64);
    let raw_num_scores = c_atoi_bytes(tokenizer.argv(1));
    let clamped_num = raw_num_scores.clamp(0, max_clients_i32);
    let num_scores = usize::try_from(clamped_num).unwrap_or(0);

    let score1 = c_atoi_bytes(tokenizer.argv(2));
    let score2 = c_atoi_bytes(tokenizer.argv(3));

    let mut rows = Vec::with_capacity(num_scores);
    for row_idx in 0..clamped_num {
        let base = row_idx
            .saturating_mul(SCORE_FIELDS_PER_CLIENT)
            .saturating_add(4);
        let raw_client = c_atoi_bytes(tokenizer.argv(base));
        let client = if (0..max_clients_i32).contains(&raw_client) {
            raw_client
        } else {
            0
        };

        rows.push(ParsedScoreRow {
            client,
            score: c_atoi_bytes(tokenizer.argv(base + 1)),
            ping: c_atoi_bytes(tokenizer.argv(base + 2)),
            time: c_atoi_bytes(tokenizer.argv(base + 3)),
            score_flags: c_atoi_bytes(tokenizer.argv(base + 4)),
            powerups: c_atoi_bytes(tokenizer.argv(base + 5)),
            accuracy: c_atoi_bytes(tokenizer.argv(base + 6)),
            impressive_count: c_atoi_bytes(tokenizer.argv(base + 7)),
            excellent_count: c_atoi_bytes(tokenizer.argv(base + 8)),
            gauntlet_count: c_atoi_bytes(tokenizer.argv(base + 9)),
            defend_count: c_atoi_bytes(tokenizer.argv(base + 10)),
            assist_count: c_atoi_bytes(tokenizer.argv(base + 11)),
            perfect: c_atoi_bytes(tokenizer.argv(base + 12)),
            captures: c_atoi_bytes(tokenizer.argv(base + 13)),
        });
    }

    ServerCmdEvent::Scores {
        num_scores,
        score1,
        score2,
        rows,
    }
}

fn args_from_lossy(tokenizer: &CmdSystem, start_arg: i32) -> String {
    let raw = tokenizer.args_from(start_arg);
    String::from_utf8_lossy(&raw).into_owned()
}

// ---------------------------------------------------------------------------
// 4. ConfigString Table & Diff Notifications (`CG_ConfigStringModified`)
// ---------------------------------------------------------------------------

/// Parsed serverinfo metadata extracted from `CS_SERVERINFO` (`CG_ParseServerinfo`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerInfo {
    /// Active match gametype (`g_gametype`).
    pub gametype: i32,
    /// Deathmatch option flags (`dmflags`).
    pub dmflags: i32,
    /// Teamplay option flags (`teamflags`).
    pub teamflags: i32,
    /// Match frag limit (`fraglimit`).
    pub fraglimit: i32,
    /// CTF capture limit (`capturelimit`).
    pub capturelimit: i32,
    /// Match time limit in minutes (`timelimit`).
    pub timelimit: i32,
    /// Maximum client count (`sv_maxclients`).
    pub max_clients: i32,
    /// Bare map name (`mapname`, e.g. `"q3dm1"`).
    pub map_name: String,
    /// Canonical BSP path (`maps/<mapname>.bsp`, empty if `map_name` is empty).
    pub map_path: String,
    /// Red team display name (`g_redTeam`).
    pub red_team: String,
    /// Blue team display name (`g_blueTeam`).
    pub blue_team: String,
}

/// Parse a Quake III `CS_SERVERINFO` backslash-delimited string into [`ServerInfo`].
#[must_use]
pub fn parse_server_info(info: &str) -> ServerInfo {
    let bytes = info.as_bytes();
    let get = |key: &[u8]| -> String {
        let raw = info_value_for_key(bytes, key).unwrap_or_default();
        String::from_utf8_lossy(&raw).into_owned()
    };

    let map_name = get(b"mapname");
    let map_path = if map_name.is_empty() {
        String::new()
    } else {
        format!("maps/{map_name}.bsp")
    };

    ServerInfo {
        gametype: c_atoi_str(&get(b"g_gametype")),
        dmflags: c_atoi_str(&get(b"dmflags")),
        teamflags: c_atoi_str(&get(b"teamflags")),
        fraglimit: c_atoi_str(&get(b"fraglimit")),
        capturelimit: c_atoi_str(&get(b"capturelimit")),
        timelimit: c_atoi_str(&get(b"timelimit")),
        max_clients: c_atoi_str(&get(b"sv_maxclients")),
        map_name,
        map_path,
        red_team: get(b"g_redTeam"),
        blue_team: get(b"g_blueTeam"),
    }
}

/// Semantic change notification emitted by [`ConfigStringTable::update`] (`CG_ConfigStringModified`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfigStringChange {
    /// Configstring index was outside `0..MAX_CONFIGSTRINGS`.
    OutOfRange {
        /// The invalid configstring index.
        index: usize,
    },
    /// Supplied value matched the existing configstring; no state changed.
    Unchanged {
        /// The unchanged configstring index.
        index: usize,
    },
    /// `CS_SERVERINFO` (0) changed.
    ServerInfo {
        /// Raw backslash-delimited info string.
        raw: String,
        /// Parsed serverinfo fields (`CG_ParseServerinfo`).
        parsed: ServerInfo,
    },
    /// `CS_SYSTEMINFO` (1) changed.
    SystemInfo(String),
    /// `CS_MUSIC` (2) changed.
    Music(String),
    /// `CS_WARMUP` (5) changed to the given warmup timestamp (`0` = no warmup).
    Warmup(i32),
    /// `CS_SCORES1` (6) changed to the given score value.
    Scores1(i32),
    /// `CS_SCORES2` (7) changed to the given score value.
    Scores2(i32),
    /// `CS_LEVEL_START_TIME` (21) changed to the given server timestamp in milliseconds.
    LevelStartTime(i32),
    /// `CS_INTERMISSION` (22) changed (`non-zero` means intermission started).
    Intermission(i32),
    /// `CS_FLAGSTATUS` (23) changed (`red_flag` / `blue_flag` parsed from ASCII digit bytes).
    FlagStatus {
        /// Red flag state (`0` = at base, `1` = taken, `2` = dropped; or 1FCTF flag state).
        red_flag: i32,
        /// Blue flag state (`0` = at base, `1` = taken, `2` = dropped).
        blue_flag: i32,
        /// Raw flag status string.
        raw: String,
    },
    /// `CS_SHADERSTATE` (24) changed.
    ShaderState(String),
    /// Model table slot (`CS_MODELS..CS_MODELS + MAX_MODELS`) changed.
    Model {
        /// Zero-based model index (`0..MAX_MODELS`).
        model_index: usize,
        /// Model asset path.
        path: String,
    },
    /// Sound table slot (`CS_SOUNDS..CS_SOUNDS + MAX_SOUNDS`) changed.
    Sound {
        /// Zero-based sound index (`0..MAX_SOUNDS`).
        sound_index: usize,
        /// Sound asset path.
        path: String,
    },
    /// Player info slot (`CS_PLAYERS..CS_PLAYERS + MAX_CLIENTS`) changed.
    PlayerInfo {
        /// Client slot (`0..MAX_CLIENTS`).
        client_num: usize,
        /// Backslash-delimited player info string (empty when disconnected).
        info: String,
    },
    /// Any other valid configstring index (`CS_MESSAGE`, `CS_MOTD`, `CS_VOTE_*`, `CS_ITEMS`, `CS_LOCATIONS..`, etc.).
    Other {
        /// Configstring index (`0..MAX_CONFIGSTRINGS`).
        index: usize,
        /// Updated string value.
        value: String,
    },
}

/// Record of a single configstring transition from `old_value` to `new_value`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigStringDiff {
    /// Configstring index (`0..MAX_CONFIGSTRINGS`).
    pub index: usize,
    /// Previous string value before the update.
    pub old_value: String,
    /// New string value after the update.
    pub new_value: String,
    /// Semantic classification of the change (`CG_ConfigStringModified`).
    pub change: ConfigStringChange,
}

/// Client-game 1024-entry configstring store with semantic change notifications.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigStringTable {
    entries: Vec<String>,
}

impl Default for ConfigStringTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigStringTable {
    /// Create a freshly initialized table with `MAX_CONFIGSTRINGS` (1024) empty entries.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: vec![String::new(); MAX_CONFIGSTRINGS],
        }
    }

    /// Populate a [`ConfigStringTable`] from a packed [`CgameGameState`].
    #[must_use]
    pub fn from_game_state(game_state: &CgameGameState) -> Self {
        let mut table = Self::new();
        for (index, slot) in table.entries.iter_mut().enumerate() {
            if let Some(value) = game_state.configstring(index)
                && !value.is_empty()
            {
                value.clone_into(slot);
            }
        }
        table
    }

    /// Convert this table back into a packed [`CgameGameState`].
    #[must_use]
    pub fn to_game_state(&self) -> CgameGameState {
        let mut game_state = CgameGameState::new();
        for (index, value) in self.entries.iter().enumerate() {
            if !value.is_empty() {
                let _ = game_state.set_configstring(index, value);
            }
        }
        game_state
    }

    /// Read the configstring at `index`, or `None` if `index >= MAX_CONFIGSTRINGS`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&str> {
        self.entries.get(index).map(String::as_str)
    }

    /// Parse the current `CS_SERVERINFO` entry into [`ServerInfo`].
    #[must_use]
    pub fn server_info(&self) -> ServerInfo {
        parse_server_info(self.get(CS_SERVERINFO).unwrap_or(""))
    }

    /// Update configstring `index` to `value`, returning its semantic [`ConfigStringChange`].
    pub fn update(&mut self, index: usize, value: impl Into<String>) -> ConfigStringChange {
        let new_value = value.into();
        let Some(slot) = self.entries.get_mut(index) else {
            return ConfigStringChange::OutOfRange { index };
        };
        if *slot == new_value {
            return ConfigStringChange::Unchanged { index };
        }
        slot.clone_from(&new_value);
        classify_configstring_change(index, new_value)
    }

    /// Update configstring `index` to `value`, returning a [`ConfigStringDiff`] when modified.
    ///
    /// Returns `None` if `index` is out of range or `value` equals the existing entry.
    pub fn update_with_diff(
        &mut self,
        index: usize,
        value: impl Into<String>,
    ) -> Option<ConfigStringDiff> {
        let new_value = value.into();
        let slot = self.entries.get_mut(index)?;
        if *slot == new_value {
            return None;
        }
        let old_value = std::mem::replace(slot, new_value.clone());
        let change = classify_configstring_change(index, new_value.clone());
        Some(ConfigStringDiff {
            index,
            old_value,
            new_value,
            change,
        })
    }

    /// Compute every configstring that differs between `self` (old) and `other` (new).
    #[must_use]
    pub fn diff(&self, other: &Self) -> Vec<ConfigStringDiff> {
        self.entries
            .iter()
            .zip(&other.entries)
            .enumerate()
            .filter_map(|(index, (old_val, new_val))| {
                if old_val == new_val {
                    None
                } else {
                    Some(ConfigStringDiff {
                        index,
                        old_value: old_val.clone(),
                        new_value: new_val.clone(),
                        change: classify_configstring_change(index, new_val.clone()),
                    })
                }
            })
            .collect()
    }

    /// Apply a [`ServerCmdEvent::ConfigString`] directly, returning `None` for other command kinds.
    pub fn apply_server_cmd(&mut self, event: &ServerCmdEvent) -> Option<ConfigStringChange> {
        if let ServerCmdEvent::ConfigString { index, value } = event {
            Some(self.update(*index, value.clone()))
        } else {
            None
        }
    }
}

fn classify_configstring_change(index: usize, value: String) -> ConfigStringChange {
    match index {
        CS_SERVERINFO => {
            let parsed = parse_server_info(&value);
            ConfigStringChange::ServerInfo { raw: value, parsed }
        }
        CS_SYSTEMINFO => ConfigStringChange::SystemInfo(value),
        CS_MUSIC => ConfigStringChange::Music(value),
        CS_WARMUP => ConfigStringChange::Warmup(c_atoi_str(&value)),
        CS_SCORES1 => ConfigStringChange::Scores1(c_atoi_str(&value)),
        CS_SCORES2 => ConfigStringChange::Scores2(c_atoi_str(&value)),
        CS_LEVEL_START_TIME => ConfigStringChange::LevelStartTime(c_atoi_str(&value)),
        CS_INTERMISSION => ConfigStringChange::Intermission(c_atoi_str(&value)),
        CS_FLAGSTATUS => {
            let bytes = value.as_bytes();
            let red_flag = bytes.first().map_or(0, |&b| i32::from(b) - i32::from(b'0'));
            let blue_flag = bytes.get(1).map_or(0, |&b| i32::from(b) - i32::from(b'0'));
            ConfigStringChange::FlagStatus {
                red_flag,
                blue_flag,
                raw: value,
            }
        }
        CS_SHADERSTATE => ConfigStringChange::ShaderState(value),
        idx if (CS_MODELS..CS_MODELS + MAX_MODELS).contains(&idx) => ConfigStringChange::Model {
            model_index: idx - CS_MODELS,
            path: value,
        },
        idx if (CS_SOUNDS..CS_SOUNDS + MAX_SOUNDS).contains(&idx) => ConfigStringChange::Sound {
            sound_index: idx - CS_SOUNDS,
            path: value,
        },
        idx if (CS_PLAYERS..CS_PLAYERS + MAX_CLIENTS).contains(&idx) => {
            ConfigStringChange::PlayerInfo {
                client_num: idx - CS_PLAYERS,
                info: value,
            }
        }
        _ => ConfigStringChange::Other { index, value },
    }
}
