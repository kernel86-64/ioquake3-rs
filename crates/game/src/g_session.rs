//! Client session persistence, singleplayer arena podium & postgame command
//! formatting, and miscellaneous map entities ported from
//! `code/game/g_session.c`, `code/game/g_arenas.c`, and `code/game/g_misc.c`.

use std::f64::consts::PI;
use std::fmt::{self, Write as _};
use std::num::ParseIntError;

use ioq3_qcommon::q_math::{
    angle_vectors, cross_product, perpendicular_vector, q_crandom, vectoangles, vector_ma,
    vector_normalize, vector_subtract,
};

use crate::bg_pmove::ENTITYNUM_WORLD;
use crate::bg_public::{
    GT_TEAM, GT_TOURNAMENT, MAX_CLIENTS, WP_GRENADE_LAUNCHER, WP_PLASMAGUN, WP_ROCKET_LAUNCHER,
};
use crate::g_missile::{fire_grenade, fire_plasma, fire_rocket};
use crate::g_spawn::{SpawnVars, spawn_float, spawn_int, spawn_string, spawn_vector};
use crate::g_team::{ClientSession, pick_team};
use crate::g_utils::{GEntity, set_movedir};

pub use crate::g_team::{SpectatorState, Team};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maximum number of client session slots managed by [`SessionStore`] (`MAX_CLIENTS`).
pub const MAX_SESSION_CLIENTS: usize = 64;

/// Cvar name used to persist the active gametype across level reloads (`"session"`).
pub const SESSION_GAMETYPE_CVAR: &str = "session";

/// Default forward distance from the intermission camera to the victory podium
/// (`g_podiumDist`, default `"80"` in `code/game/g_main.c`).
pub const DEFAULT_PODIUM_DIST: f32 = 80.0;

/// Default vertical drop below the intermission camera to the victory podium
/// (`g_podiumDrop`, default `"70"` in `code/game/g_main.c`).
pub const DEFAULT_PODIUM_DROP: f32 = 70.0;

/// First-place model offset relative to the podium basis (`offsetFirst` in `g_arenas.c`).
pub const PODIUM_OFFSET_FIRST: [f32; 3] = [0.0, 0.0, 74.0];

/// Second-place model offset relative to the podium basis (`offsetSecond` in `g_arenas.c`).
pub const PODIUM_OFFSET_SECOND: [f32; 3] = [-10.0, 60.0, 54.0];

/// Third-place model offset relative to the podium basis (`offsetThird` in `g_arenas.c`).
pub const PODIUM_OFFSET_THIRD: [f32; 3] = [-19.0, -60.0, 45.0];

/// Celebration gesture duration in milliseconds (`TIMER_GESTURE = 34 * 66 + 50`).
pub const PODIUM_GESTURE_TIMER_MS: i32 = 34 * 66 + 50;

/// Maximum command string length for `UpdateTournamentInfo` (`MAX_STRING_CHARS`).
pub const MAX_POSTGAME_COMMAND_LEN: usize = 1024;

/// Default directional deviance in degrees for `shooter_*` entities (`1.0`).
pub const SHOOTER_DEFAULT_RANDOM_DEGREES: f32 = 1.0;

/// `misc_portal_camera` spawnflag: slow roll rotation (`slowrotate`).
pub const PORTAL_CAMERA_SLOW_ROTATE: i32 = 1;

/// `misc_portal_camera` spawnflag: fast roll rotation (`fastrotate`).
pub const PORTAL_CAMERA_FAST_ROTATE: i32 = 2;

/// `misc_portal_camera` spawnflag: disable sinusoidal camera sway (`noswing`).
pub const PORTAL_CAMERA_NO_SWING: i32 = 4;

/// Portal camera roll speed for `slowrotate` (`s.frame = 25`).
pub const PORTAL_ROLL_SPEED_SLOW: f32 = 25.0;

/// Portal camera roll speed for `fastrotate` (`s.frame = 75`).
pub const PORTAL_ROLL_SPEED_FAST: f32 = 75.0;

const PODIUM_OFFSETS: [[f32; 3]; 3] = [
    PODIUM_OFFSET_FIRST,
    PODIUM_OFFSET_SECOND,
    PODIUM_OFFSET_THIRD,
];

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C InitShooter evaluates sin(M_PI * degrees / 180) in double then stores to float"
)]
fn degrees_to_spread_sin(degrees: f32) -> f32 {
    (PI * f64::from(degrees) / 180.0).sin() as f32
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C converts wait seconds to integer millisecond cooldowns via truncation"
)]
fn seconds_to_ms(seconds: f32) -> i32 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    let ms = f64::from(seconds) * 1000.0;
    if ms >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        ms as i32
    }
}

fn normalize_zero_vec(mut v: [f32; 3]) -> [f32; 3] {
    for component in &mut v {
        if *component == 0.0 {
            *component = 0.0;
        }
    }
    v
}

fn parse_entity_angles(vars: &SpawnVars) -> [f32; 3] {
    let (angles, has_angles) = spawn_vector(vars, "angles", "0 0 0");
    if has_angles {
        return angles;
    }
    let (yaw, has_angle) = spawn_float(vars, "angle", "0");
    if has_angle {
        return [0.0, yaw, 0.0];
    }
    [0.0, 0.0, 0.0]
}

// ---------------------------------------------------------------------------
// 1. Client Session Persistence (`code/game/g_session.c`)
// ---------------------------------------------------------------------------

/// Error returned when parsing or storing client session data fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionError {
    /// Expected exactly 7 whitespace-delimited integer fields.
    InvalidFieldCount {
        /// Number of whitespace-delimited fields encountered.
        found: usize,
    },
    /// A session field could not be parsed as a 32-bit signed integer.
    InvalidInteger {
        /// Name of the field that failed to parse.
        field: &'static str,
        /// Raw token text that failed to parse.
        value: String,
        /// Underlying integer parse error.
        source: ParseIntError,
    },
    /// `session_team` integer discriminant was outside `0..=3`.
    InvalidTeam(i32),
    /// `spectator_state` integer discriminant was outside `0..=3`.
    InvalidSpectatorState(i32),
    /// Client slot index exceeded `0..MAX_SESSION_CLIENTS`.
    ClientSlotOutOfRange {
        /// Requested client slot index.
        client_num: usize,
        /// Maximum supported client slots (`MAX_SESSION_CLIENTS`).
        max_clients: usize,
    },
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFieldCount { found } => {
                write!(f, "expected 7 session fields, found {found}")
            }
            Self::InvalidInteger {
                field,
                value,
                source,
            } => {
                write!(
                    f,
                    "invalid integer for session field `{field}` ({value:?}): {source}"
                )
            }
            Self::InvalidTeam(raw) => write!(f, "invalid session team discriminant: {raw}"),
            Self::InvalidSpectatorState(raw) => {
                write!(f, "invalid spectator state discriminant: {raw}")
            }
            Self::ClientSlotOutOfRange {
                client_num,
                max_clients,
            } => {
                write!(
                    f,
                    "client slot {client_num} out of range (max {max_clients})"
                )
            }
        }
    }
}

impl std::error::Error for SessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidInteger { source, .. } => Some(source),
            Self::InvalidFieldCount { .. }
            | Self::InvalidTeam(_)
            | Self::InvalidSpectatorState(_)
            | Self::ClientSlotOutOfRange { .. } => None,
        }
    }
}

/// Persistent per-client session data (`clientSession_t` in `code/game/g_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ClientSessionData {
    /// Team affiliation (`sessionTeam`).
    pub session_team: Team,
    /// Spectator queue ordering (`spectatorNum`).
    pub spectator_num: i32,
    /// Spectator camera/mode state (`spectatorState`).
    pub spectator_state: SpectatorState,
    /// Followed client slot in chasecam mode (`spectatorClient`).
    pub spectator_client: i32,
    /// Tournament wins (`wins`).
    pub wins: i32,
    /// Tournament losses (`losses`).
    pub losses: i32,
    /// Whether this client is a team leader (`teamLeader`).
    pub team_leader: bool,
}

impl From<ClientSession> for ClientSessionData {
    fn from(s: ClientSession) -> Self {
        Self {
            session_team: s.session_team,
            spectator_num: s.spectator_num,
            spectator_state: s.spectator_state,
            spectator_client: s.spectator_client,
            wins: s.wins,
            losses: s.losses,
            team_leader: s.team_leader,
        }
    }
}

impl From<ClientSessionData> for ClientSession {
    fn from(s: ClientSessionData) -> Self {
        Self {
            session_team: s.session_team,
            spectator_num: s.spectator_num,
            spectator_state: s.spectator_state,
            spectator_client: s.spectator_client,
            wins: s.wins,
            losses: s.losses,
            team_leader: s.team_leader,
        }
    }
}

/// Whether a client is connecting for the first time or reconnecting across a
/// level reload (`firstTime` parameter in `ClientConnect`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConnectionMode {
    /// Initial connection to the server (`firstTime == qtrue`).
    #[default]
    FirstTime,
    /// Reconnection across a map load or tournament restart (`firstTime == qfalse`).
    Reconnect,
}

/// Requested initial team preference (`"teampref"` userinfo key or `g_localTeamPref`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamPreference {
    /// No explicit preference was provided.
    #[default]
    None,
    /// Prefer the red team (`"r"` / `"red"`).
    Red,
    /// Prefer the blue team (`"b"` / `"blue"`).
    Blue,
    /// Prefer joining as a willing spectator (`"s"` / `"spectator"`).
    Spectator,
    /// Automatically join an active team / free slot (`"auto"` / `"f"` / `"free"`).
    Auto,
}

impl TeamPreference {
    /// Parses a Q3A `"teampref"` userinfo value into a [`TeamPreference`].
    #[must_use]
    pub fn from_userinfo_value(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            Self::None
        } else if trimmed.eq_ignore_ascii_case("r") || trimmed.eq_ignore_ascii_case("red") {
            Self::Red
        } else if trimmed.eq_ignore_ascii_case("b") || trimmed.eq_ignore_ascii_case("blue") {
            Self::Blue
        } else if trimmed.starts_with(['s', 'S']) {
            Self::Spectator
        } else if trimmed.eq_ignore_ascii_case("auto")
            || trimmed.eq_ignore_ascii_case("f")
            || trimmed.eq_ignore_ascii_case("free")
        {
            Self::Auto
        } else {
            Self::None
        }
    }
}

/// Whether a connecting client is a human player or a server-controlled bot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ClientKind {
    /// Human network/local player (`SVF_BOT` unset).
    #[default]
    Human,
    /// AI bot (`SVF_BOT` set).
    Bot,
}

/// Outcome of checking persisted world session gametype against the active gametype.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionResetOutcome {
    /// Persisted gametype matched the active gametype; existing sessions were kept.
    Preserved,
    /// Gametype changed since the last session; all 64 client slots were cleared.
    Cleared,
}

/// Returns the cvar name `"session<client_num>"` (`"session0"`..`"session63"`)
/// matching `G_WriteClientSessionData` and `G_ReadSessionData`.
#[must_use]
pub fn session_cvar_name(client_num: usize) -> String {
    format!("session{client_num}")
}

/// `G_WriteClientSessionData`: serializes a [`ClientSessionData`] to the exact
/// Q3A whitespace-delimited 7-integer format `"%i %i %i %i %i %i %i"`.
#[must_use]
pub fn serialize_client_session(session: &ClientSessionData) -> String {
    format!(
        "{} {} {} {} {} {} {}",
        session.session_team.to_i32(),
        session.spectator_num,
        session.spectator_state.to_i32(),
        session.spectator_client,
        session.wins,
        session.losses,
        i32::from(session.team_leader),
    )
}

fn parse_field_i32(token: &str, field: &'static str) -> Result<i32, SessionError> {
    token
        .parse::<i32>()
        .map_err(|source| SessionError::InvalidInteger {
            field,
            value: token.to_owned(),
            source,
        })
}

/// `G_ReadSessionData`: parses a whitespace-delimited 7-integer Q3A session cvar
/// string into [`ClientSessionData`].
///
/// # Errors
///
/// Returns [`SessionError`] when the input does not have exactly 7 whitespace-delimited
/// tokens, when any token cannot be parsed as `i32`, or when `session_team` or
/// `spectator_state` is outside `0..=3`.
pub fn parse_client_session(raw: &str) -> Result<ClientSessionData, SessionError> {
    let parts: Vec<&str> = raw.split_ascii_whitespace().collect();
    if parts.len() != 7 {
        return Err(SessionError::InvalidFieldCount { found: parts.len() });
    }

    let raw_team = parse_field_i32(parts[0], "session_team")?;
    let session_team = Team::from_i32(raw_team).ok_or(SessionError::InvalidTeam(raw_team))?;

    let spectator_num = parse_field_i32(parts[1], "spectator_num")?;

    let raw_spec_state = parse_field_i32(parts[2], "spectator_state")?;
    let spectator_state = SpectatorState::from_i32(raw_spec_state)
        .ok_or(SessionError::InvalidSpectatorState(raw_spec_state))?;

    let spectator_client = parse_field_i32(parts[3], "spectator_client")?;
    let wins = parse_field_i32(parts[4], "wins")?;
    let losses = parse_field_i32(parts[5], "losses")?;
    let raw_leader = parse_field_i32(parts[6], "team_leader")?;

    Ok(ClientSessionData {
        session_team,
        spectator_num,
        spectator_state,
        spectator_client,
        wins,
        losses,
        team_leader: raw_leader != 0,
    })
}

#[derive(Clone, Copy, Default)]
struct SessionContext {
    non_spectator_count: usize,
    max_game_clients: usize,
    red_count: usize,
    blue_count: usize,
}

fn init_session_with_context(
    gametype: i32,
    connection: ConnectionMode,
    team_preference: TeamPreference,
    client_kind: ClientKind,
    ctx: SessionContext,
) -> ClientSessionData {
    let _ = connection;
    let mut sess = ClientSessionData {
        session_team: Team::Spectator,
        spectator_num: 0,
        spectator_state: SpectatorState::Free,
        spectator_client: 0,
        wins: 0,
        losses: 0,
        team_leader: false,
    };

    if gametype >= GT_TEAM {
        // In Q3A team games, humans without a preference spawn as spectators.
        // Bots and clients with an explicit preference or auto-join are placed via SetTeam.
        let resolved = match team_preference {
            TeamPreference::Red => Team::Red,
            TeamPreference::Blue => Team::Blue,
            TeamPreference::Spectator => Team::Spectator,
            TeamPreference::Auto => pick_team(ctx.red_count, ctx.blue_count, 0, 0),
            TeamPreference::None => match client_kind {
                ClientKind::Bot => pick_team(ctx.red_count, ctx.blue_count, 0, 0),
                ClientKind::Human => Team::Spectator,
            },
        };
        sess.session_team = resolved;
        sess.spectator_state = if resolved == Team::Spectator {
            SpectatorState::Free
        } else {
            SpectatorState::Not
        };
    } else if team_preference == TeamPreference::Spectator {
        // Willing spectator in FFA / Single Player / Tournament.
        sess.session_team = Team::Spectator;
        sess.spectator_state = SpectatorState::Free;
    } else if gametype == GT_TOURNAMENT {
        sess.session_team = if ctx.non_spectator_count >= 2 {
            Team::Spectator
        } else {
            Team::Free
        };
        sess.spectator_state = SpectatorState::Free;
    } else {
        // GT_FFA, GT_SINGLE_PLAYER, and fallback
        sess.session_team =
            if ctx.max_game_clients > 0 && ctx.non_spectator_count >= ctx.max_game_clients {
                Team::Spectator
            } else {
                Team::Free
            };
        sess.spectator_state = SpectatorState::Free;
    }

    sess
}

/// `G_InitSessionData`: computes initial [`ClientSessionData`] for a client
/// given the active `gametype`, [`ConnectionMode`], [`TeamPreference`], and
/// [`ClientKind`].
#[must_use]
pub fn init_client_session_data(
    gametype: i32,
    connection: ConnectionMode,
    team_preference: TeamPreference,
    client_kind: ClientKind,
) -> ClientSessionData {
    init_session_with_context(
        gametype,
        connection,
        team_preference,
        client_kind,
        SessionContext::default(),
    )
}

/// Manages persistent session slots for all 64 Quake III Arena clients along
/// with the `session` (`session_gametype`) cvar mismatch reset behavior
/// (`G_InitWorldSession`, `G_WriteSessionData`, `G_ReadSessionData`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStore {
    gametype: i32,
    new_session: bool,
    max_game_clients: usize,
    next_spectator_num: i32,
    slots: [Option<ClientSessionData>; MAX_SESSION_CLIENTS],
}

impl SessionStore {
    /// Creates an empty [`SessionStore`] initialized for `gametype`.
    #[must_use]
    pub const fn new(gametype: i32) -> Self {
        Self {
            gametype,
            new_session: false,
            max_game_clients: 0,
            next_spectator_num: 1,
            slots: [None; MAX_SESSION_CLIENTS],
        }
    }

    /// Creates an empty [`SessionStore`] with an explicit `g_maxGameClients` cap
    /// (`0` means unlimited).
    #[must_use]
    pub const fn with_max_game_clients(gametype: i32, max_game_clients: usize) -> Self {
        Self {
            gametype,
            new_session: false,
            max_game_clients,
            next_spectator_num: 1,
            slots: [None; MAX_SESSION_CLIENTS],
        }
    }

    /// Returns the store's currently active gametype (`GT_*`).
    #[must_use]
    pub const fn gametype(&self) -> i32 {
        self.gametype
    }

    /// Returns `true` if the most recent world session init cleared prior sessions
    /// (`level.newSession`).
    #[must_use]
    pub const fn is_new_session(&self) -> bool {
        self.new_session
    }

    /// Returns the persisted session for `client_num`, if occupied and in range.
    #[must_use]
    pub fn get(&self, client_num: usize) -> Option<&ClientSessionData> {
        self.slots.get(client_num).and_then(Option::as_ref)
    }

    /// Returns a mutable reference to the persisted session for `client_num`, if occupied.
    #[must_use]
    pub fn get_mut(&mut self, client_num: usize) -> Option<&mut ClientSessionData> {
        self.slots.get_mut(client_num).and_then(Option::as_mut)
    }

    /// Stores `data` into `client_num` (`0..64`).
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ClientSlotOutOfRange`] if `client_num >= MAX_SESSION_CLIENTS`.
    pub fn set(&mut self, client_num: usize, data: ClientSessionData) -> Result<(), SessionError> {
        let Some(slot) = self.slots.get_mut(client_num) else {
            return Err(SessionError::ClientSlotOutOfRange {
                client_num,
                max_clients: MAX_SESSION_CLIENTS,
            });
        };
        *slot = Some(data);
        Ok(())
    }

    /// Clears a single client slot (`0..64`).
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ClientSlotOutOfRange`] if `client_num >= MAX_SESSION_CLIENTS`.
    pub fn clear_slot(&mut self, client_num: usize) -> Result<(), SessionError> {
        let Some(slot) = self.slots.get_mut(client_num) else {
            return Err(SessionError::ClientSlotOutOfRange {
                client_num,
                max_clients: MAX_SESSION_CLIENTS,
            });
        };
        *slot = None;
        Ok(())
    }

    /// Clears all 64 client session slots.
    pub fn clear_all(&mut self) {
        self.slots = [None; MAX_SESSION_CLIENTS];
        self.next_spectator_num = 1;
    }

    /// Returns the number of occupied client session slots.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// Returns the number of active non-spectator clients (`level.numNonSpectatorClients`).
    #[must_use]
    pub fn non_spectator_count(&self) -> usize {
        self.slots
            .iter()
            .flatten()
            .filter(|sess| sess.session_team != Team::Spectator)
            .count()
    }

    /// Returns the number of clients currently assigned to `team`.
    #[must_use]
    pub fn team_count(&self, team: Team) -> usize {
        self.slots
            .iter()
            .flatten()
            .filter(|sess| sess.session_team == team)
            .count()
    }

    /// `G_InitWorldSession`: compares the persisted `"session"` (`session_gametype`)
    /// cvar string against `new_gametype`. If they differ, clears all 64 slots and
    /// marks `new_session = true`.
    pub fn init_world_session(
        &mut self,
        saved_gametype_cvar: &str,
        new_gametype: i32,
    ) -> SessionResetOutcome {
        let saved_gt = saved_gametype_cvar.trim().parse::<i32>().unwrap_or(0);
        self.gametype = new_gametype;
        if saved_gt == new_gametype {
            self.new_session = false;
            SessionResetOutcome::Preserved
        } else {
            self.clear_all();
            self.new_session = true;
            SessionResetOutcome::Cleared
        }
    }

    /// Switches the store to `new_gametype`, clearing all 64 client session slots
    /// if the gametype changed.
    pub fn apply_gametype(&mut self, new_gametype: i32) -> SessionResetOutcome {
        if self.gametype == new_gametype {
            self.new_session = false;
            SessionResetOutcome::Preserved
        } else {
            self.gametype = new_gametype;
            self.clear_all();
            self.new_session = true;
            SessionResetOutcome::Cleared
        }
    }

    /// Handles a client connection (`ClientConnect` + `G_InitSessionData` / `G_ReadSessionData`):
    /// preserves the existing session on [`ConnectionMode::Reconnect`] when the
    /// gametype did not change, or initializes a fresh session using current
    /// tournament/team player counts.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ClientSlotOutOfRange`] if `client_num >= MAX_SESSION_CLIENTS`.
    pub fn connect_client(
        &mut self,
        client_num: usize,
        connection: ConnectionMode,
        team_preference: TeamPreference,
        client_kind: ClientKind,
    ) -> Result<ClientSessionData, SessionError> {
        if client_num >= MAX_SESSION_CLIENTS {
            return Err(SessionError::ClientSlotOutOfRange {
                client_num,
                max_clients: MAX_SESSION_CLIENTS,
            });
        }

        if connection == ConnectionMode::Reconnect
            && !self.new_session
            && let Some(existing) = self.slots[client_num]
        {
            return Ok(existing);
        }

        // Exclude this client's old slot when computing existing player counts.
        let prev = self.slots[client_num].take();
        let ctx = SessionContext {
            non_spectator_count: self.non_spectator_count(),
            max_game_clients: self.max_game_clients,
            red_count: self.team_count(Team::Red),
            blue_count: self.team_count(Team::Blue),
        };
        let _ = prev;

        let mut sess =
            init_session_with_context(self.gametype, connection, team_preference, client_kind, ctx);

        if self.gametype == GT_TOURNAMENT && sess.session_team == Team::Spectator {
            sess.spectator_num = self.next_spectator_num;
            self.next_spectator_num = self.next_spectator_num.saturating_add(1);
        }

        self.slots[client_num] = Some(sess);
        Ok(sess)
    }

    /// `G_WriteSessionData`: returns all cvars to persist (`"session"` gametype cvar
    /// plus `"session<N>"` for every occupied client slot).
    #[must_use]
    pub fn write_all_cvars(&self) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(self.active_count() + 1);
        out.push((SESSION_GAMETYPE_CVAR.to_owned(), self.gametype.to_string()));
        for (client_num, slot) in self.slots.iter().enumerate() {
            if let Some(data) = slot {
                out.push((
                    session_cvar_name(client_num),
                    serialize_client_session(data),
                ));
            }
        }
        out
    }

    /// Loads persisted session cvars from `get_cvar` after verifying `"session"`
    /// (`session_gametype`) against `new_gametype`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError`] if any non-empty `"session<N>"` cvar string is malformed.
    pub fn load_from_cvars<F>(
        &mut self,
        mut get_cvar: F,
        new_gametype: i32,
    ) -> Result<SessionResetOutcome, SessionError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let saved_gt = get_cvar(SESSION_GAMETYPE_CVAR).unwrap_or_default();
        let outcome = self.init_world_session(&saved_gt, new_gametype);
        if outcome == SessionResetOutcome::Cleared {
            return Ok(outcome);
        }

        let max_slots = usize::try_from(MAX_CLIENTS).unwrap_or(MAX_SESSION_CLIENTS);
        for (client_num, slot) in self
            .slots
            .iter_mut()
            .enumerate()
            .take(max_slots.min(MAX_SESSION_CLIENTS))
        {
            let name = session_cvar_name(client_num);
            if let Some(raw) = get_cvar(&name)
                && !raw.trim().is_empty()
            {
                let parsed = parse_client_session(&raw)?;
                *slot = Some(parsed);
            }
        }

        Ok(outcome)
    }
}

// ---------------------------------------------------------------------------
// 2. Singleplayer Arena Podium & Tournament Info (`code/game/g_arenas.c`)
// ---------------------------------------------------------------------------

/// Competitor record used for victory podium layout and `postgame` command formatting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PodiumCompetitor {
    /// Client slot index (`0..64`).
    pub client_num: usize,
    /// Player display name (`pers.netname`).
    pub name: String,
    /// Player character model name (e.g. `"sarge"`, `"visor"`).
    pub model: String,
    /// Final score (`ps.persistant[PERS_SCORE]`).
    pub score: i32,
    /// Zero-based rank (`ps.persistant[PERS_RANK]`, optionally with `RANK_TIED_FLAG`).
    pub rank: i32,
}

/// Computed world placement and orientation for a single player model on the
/// singleplayer victory podium (`SpawnModelOnVictoryPad`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodiumPlacement {
    /// 1-based podium rank (`1` = first, `2` = second, `3` = third).
    pub rank: u8,
    /// Client slot index (`0..64`).
    pub client_num: usize,
    /// Player display name.
    pub name: String,
    /// Player character model name.
    pub model: String,
    /// Final match score.
    pub score: i32,
    /// World origin of the placed podium model.
    pub origin: [f32; 3],
    /// World Euler angles `[pitch, yaw, roll]` facing the intermission camera.
    pub angles: [f32; 3],
}

/// Whether the player earned the Perfect award (`PERS_RANK == 0 && PERS_KILLED == 0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PerfectAward {
    /// Player did not earn the Perfect award (`0` in `"postgame ..."`).
    #[default]
    None,
    /// Player finished first with zero deaths (`1` in `"postgame ..."`).
    Earned,
}

impl PerfectAward {
    /// Returns the Q3A integer representation (`0` or `1`).
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Earned => 1,
        }
    }
}

/// Computes the victory podium base origin from the intermission camera origin,
/// view angles, forward distance (`g_podiumDist`), and vertical drop (`g_podiumDrop`)
/// (`SpawnPodium` / `PodiumPlacementThink`).
#[must_use]
pub fn compute_podium_origin(
    intermission_origin: [f32; 3],
    intermission_angles: [f32; 3],
    podium_dist: f32,
    podium_drop: f32,
) -> [f32; 3] {
    let (forward, _, _) = angle_vectors(&intermission_angles);
    let mut origin = vector_ma(&intermission_origin, podium_dist, &forward);
    origin[2] -= podium_drop;
    normalize_zero_vec(origin)
}

/// Computes the victory podium placements using custom `g_podiumDist` and
/// `g_podiumDrop` distances (`SpawnModelsOnVictoryPads` / `SpawnModelOnVictoryPad`).
#[must_use]
pub fn compute_podium_layout_with_params(
    intermission_origin: [f32; 3],
    intermission_angles: [f32; 3],
    podium_dist: f32,
    podium_drop: f32,
    top_three: &[PodiumCompetitor],
) -> Vec<PodiumPlacement> {
    let podium_origin = compute_podium_origin(
        intermission_origin,
        intermission_angles,
        podium_dist,
        podium_drop,
    );

    let to_camera = vector_subtract(&intermission_origin, &podium_origin);
    let mut facing_angles = vectoangles(&to_camera);
    facing_angles[0] = 0.0; // PITCH = 0
    facing_angles[2] = 0.0; // ROLL = 0
    facing_angles = normalize_zero_vec(facing_angles);

    let (forward, right, up) = angle_vectors(&facing_angles);

    let mut placements = Vec::with_capacity(top_three.len().min(3));
    for (idx, competitor) in top_three.iter().take(3).enumerate() {
        let offset = PODIUM_OFFSETS[idx];
        let mut model_origin = vector_ma(&podium_origin, offset[0], &forward);
        model_origin = vector_ma(&model_origin, offset[1], &right);
        model_origin = vector_ma(&model_origin, offset[2], &up);
        model_origin = normalize_zero_vec(model_origin);

        let rank = u8::try_from(idx + 1).unwrap_or(3);
        placements.push(PodiumPlacement {
            rank,
            client_num: competitor.client_num,
            name: competitor.name.clone(),
            model: competitor.model.clone(),
            score: competitor.score,
            origin: model_origin,
            angles: facing_angles,
        });
    }

    placements
}

/// `SpawnModelsOnVictoryPads`: computes world origins and facing angles for up
/// to 3 podium competitors using the default Q3A `g_podiumDist` (`80`) and
/// `g_podiumDrop` (`70`) offsets (`offsetFirst`, `offsetSecond`, `offsetThird`).
#[must_use]
pub fn compute_podium_layout(
    intermission_origin: [f32; 3],
    intermission_angles: [f32; 3],
    top_three: &[PodiumCompetitor],
) -> Vec<PodiumPlacement> {
    compute_podium_layout_with_params(
        intermission_origin,
        intermission_angles,
        DEFAULT_PODIUM_DIST,
        DEFAULT_PODIUM_DROP,
        top_three,
    )
}

/// `UpdateTournamentInfo`: formats the exact base Q3A `"postgame ..."` console
/// command string consumed by `UI_SPPostgameMenu_f`.
///
/// Wire format (base Q3A):
/// `postgame <num_clients> <player_client> <accuracy> <impressive> <excellent> <gauntlet> <score> <perfect> [<client> <rank> <score> ...]`
///
/// If `winner_client` is not present in `scores` (spectator case in `UpdateTournamentInfo`),
/// the 6 award/score header fields are emitted as zeros, matching C.
#[must_use]
#[expect(
    clippy::too_many_arguments,
    reason = "matches exact UpdateTournamentInfo award fields specified by module API"
)]
pub fn format_postgame_command(
    gametype: i32,
    map_name: &str,
    winner_client: usize,
    scores: &[PodiumCompetitor],
    accuracy: i32,
    impressive: i32,
    excellent: i32,
    gauntlet: i32,
    perfect: PerfectAward,
) -> String {
    let _ = (gametype, map_name);
    let num_clients = scores.len();

    let mut msg = match scores.iter().find(|c| c.client_num == winner_client) {
        Some(player) => format!(
            "postgame {num_clients} {winner_client} {accuracy} {impressive} {excellent} {gauntlet} {} {}",
            player.score,
            perfect.as_i32(),
        ),
        None => format!("postgame {num_clients} {winner_client} 0 0 0 0 0 0"),
    };

    let mut chunk = String::with_capacity(32);
    for entry in scores {
        chunk.clear();
        let _ = write!(
            chunk,
            " {} {} {}",
            entry.client_num, entry.rank, entry.score
        );
        if msg.len() + chunk.len() >= MAX_POSTGAME_COMMAND_LEN {
            break;
        }
        msg.push_str(&chunk);
    }

    msg
}

// ---------------------------------------------------------------------------
// 3. Misc Map Entities (`code/game/g_misc.c`)
// ---------------------------------------------------------------------------

/// Projectile kind launched by a `shooter_*` map entity (`code/game/g_misc.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MiscShooterKind {
    /// `shooter_rocket` (`WP_ROCKET_LAUNCHER`).
    Rocket,
    /// `shooter_plasma` (`WP_PLASMAGUN`).
    Plasma,
    /// `shooter_grenade` (`WP_GRENADE_LAUNCHER`).
    Grenade,
}

impl MiscShooterKind {
    /// Resolves a Q3A entity classname (`"shooter_rocket"`, `"shooter_plasma"`,
    /// `"shooter_grenade"`) case-insensitively.
    #[must_use]
    pub fn from_classname(classname: &str) -> Option<Self> {
        if classname.eq_ignore_ascii_case("shooter_rocket") {
            Some(Self::Rocket)
        } else if classname.eq_ignore_ascii_case("shooter_plasma") {
            Some(Self::Plasma)
        } else if classname.eq_ignore_ascii_case("shooter_grenade") {
            Some(Self::Grenade)
        } else {
            None
        }
    }

    /// Returns the Q3A entity classname for this shooter kind.
    #[must_use]
    pub const fn classname(self) -> &'static str {
        match self {
            Self::Rocket => "shooter_rocket",
            Self::Plasma => "shooter_plasma",
            Self::Grenade => "shooter_grenade",
        }
    }

    /// Returns the corresponding `WP_*` weapon identifier.
    #[must_use]
    pub const fn weapon_id(self) -> usize {
        match self {
            Self::Rocket => WP_ROCKET_LAUNCHER,
            Self::Plasma => WP_PLASMAGUN,
            Self::Grenade => WP_GRENADE_LAUNCHER,
        }
    }
}

/// Spawned `shooter_rocket`, `shooter_plasma`, or `shooter_grenade` map entity
/// (`InitShooter` / `Use_Shooter` in `code/game/g_misc.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiscShooter {
    /// Projectile type fired by this shooter.
    pub kind: MiscShooterKind,
    /// World origin where projectiles spawn.
    pub origin: [f32; 3],
    /// Normalized aim direction (`movedir` or direction to target).
    pub aim_dir: [f32; 3],
    /// Sine of deviance angle (`sin(pi * random_degrees / 180)`).
    pub random_spread: f32,
    /// Earliest server timestamp (ms) at which this shooter may fire again.
    pub next_fire_ms: i32,
    /// Minimum cooldown between shots in milliseconds (`wait * 1000`).
    pub wait_ms: i32,
}

impl MiscShooter {
    /// `Use_Shooter`: fires a projectile if `now_ms >= self.next_fire_ms`,
    /// applying random spread around `aim_dir` using `rng_seed` and advancing
    /// `next_fire_ms` by `wait_ms`.
    #[must_use]
    pub fn fire_misc_shooter(&mut self, now_ms: i32, rng_seed: &mut i32) -> Option<GEntity> {
        if now_ms < self.next_fire_ms {
            return None;
        }
        self.next_fire_ms = now_ms.saturating_add(self.wait_ms);

        let mut dir = self.aim_dir;
        if vector_normalize(&mut dir) == 0.0 {
            dir = [1.0, 0.0, 0.0];
        }

        let up = perpendicular_vector(&dir);
        let right = cross_product(&up, &dir);

        let deg_up = q_crandom(rng_seed) * self.random_spread;
        dir = vector_ma(&dir, deg_up, &up);

        let deg_right = q_crandom(rng_seed) * self.random_spread;
        dir = vector_ma(&dir, deg_right, &right);

        let _ = vector_normalize(&mut dir);

        let missile = match self.kind {
            MiscShooterKind::Rocket => fire_rocket(ENTITYNUM_WORLD, self.origin, dir, now_ms),
            MiscShooterKind::Plasma => fire_plasma(ENTITYNUM_WORLD, self.origin, dir, now_ms),
            MiscShooterKind::Grenade => fire_grenade(ENTITYNUM_WORLD, self.origin, dir, now_ms),
        };
        Some(missile)
    }
}

/// `InitShooter`: parses a `shooter_rocket`, `shooter_plasma`, or
/// `shooter_grenade` [`SpawnVars`] block into a [`MiscShooter`].
///
/// Returns `None` if `classname` is not one of the three Q3A shooter entities.
#[must_use]
pub fn spawn_misc_shooter(vars: &SpawnVars) -> Option<MiscShooter> {
    let (classname, _) = spawn_string(vars, "classname", "");
    let kind = MiscShooterKind::from_classname(classname)?;

    let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
    let mut angles = parse_entity_angles(vars);
    let aim_dir = normalize_zero_vec(set_movedir(&mut angles));

    let (raw_random, _) = spawn_float(vars, "random", "0");
    let random_degrees = if raw_random == 0.0 {
        SHOOTER_DEFAULT_RANDOM_DEGREES
    } else {
        raw_random
    };
    let random_spread = degrees_to_spread_sin(random_degrees);

    let (wait_secs, _) = spawn_float(vars, "wait", "0");
    let wait_ms = seconds_to_ms(wait_secs);

    Some(MiscShooter {
        kind,
        origin,
        aim_dir,
        random_spread,
        next_fire_ms: 0,
        wait_ms,
    })
}

/// Resolved portal or mirror surface configuration linking `misc_portal_surface`
/// to `misc_portal_camera` (`SP_misc_portal_surface`, `SP_misc_portal_camera`,
/// and `locateCamera` in `code/game/g_misc.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PortalSurfaceSpec {
    /// World origin of the `misc_portal_surface` entity (`s.origin`).
    pub origin: [f32; 3],
    /// World origin of the remote `misc_portal_camera`, or equal to `origin` for mirrors (`s.origin2`).
    pub camera_origin: [f32; 3],
    /// Camera orientation `[pitch, yaw, roll]` derived from the camera's target or angles plus `roll`.
    pub camera_angles: [f32; 3],
    /// Roll rotation speed in degrees/sec (`0.0`, `25.0` for `slowrotate`, or `75.0` for `fastrotate`).
    pub roll_speed: f32,
    /// Whether sinusoidal camera sway is enabled (`spawnflags & 4 == 0` on a remote camera).
    pub sway_enabled: bool,
}

impl PortalSurfaceSpec {
    /// Returns `true` when this portal surface acts as a mirror (`camera_origin == origin`).
    #[must_use]
    pub fn is_mirror(&self) -> bool {
        #[expect(
            clippy::float_cmp,
            reason = "mirror portals copy origin directly into camera_origin"
        )]
        {
            self.origin == self.camera_origin
        }
    }
}

fn find_spawn_by_targetname<'a>(
    entities: &'a [SpawnVars],
    targetname: &str,
) -> Option<&'a SpawnVars> {
    if targetname.is_empty() {
        return None;
    }
    entities.iter().find(|ent| {
        let (name, present) = spawn_string(ent, "targetname", "");
        present && name.eq_ignore_ascii_case(targetname)
    })
}

/// Resolves all `misc_portal_surface` entities in a parsed entity lump, linking
/// targeted surfaces to their `misc_portal_camera` (and optional camera target)
/// and resolving untargeted surfaces as mirrors.
///
/// Surfaces with a non-empty `target` whose target entity does not exist are
/// omitted, matching `locateCamera` calling `G_FreeEntity`.
#[must_use]
pub fn resolve_portal_surfaces(entities: &[SpawnVars]) -> Vec<PortalSurfaceSpec> {
    let mut specs = Vec::new();

    for ent in entities {
        let (classname, _) = spawn_string(ent, "classname", "");
        if !classname.eq_ignore_ascii_case("misc_portal_surface") {
            continue;
        }

        let (origin, _) = spawn_vector(ent, "origin", "0 0 0");
        let (target, _) = spawn_string(ent, "target", "");

        if target.is_empty() {
            // Untargeted portal surface renders a mirror view (`origin2 = origin`).
            specs.push(PortalSurfaceSpec {
                origin,
                camera_origin: origin,
                camera_angles: [0.0, 0.0, 0.0],
                roll_speed: 0.0,
                sway_enabled: false,
            });
            continue;
        }

        let Some(camera) = find_spawn_by_targetname(entities, target) else {
            // Missing target camera -> entity is freed in C `locateCamera`.
            continue;
        };

        let (camera_origin, _) = spawn_vector(camera, "origin", "0 0 0");
        let (spawnflags, _) = spawn_int(camera, "spawnflags", "0");
        let (roll, _) = spawn_float(camera, "roll", "0");

        let roll_speed = if (spawnflags & PORTAL_CAMERA_SLOW_ROTATE) != 0 {
            PORTAL_ROLL_SPEED_SLOW
        } else if (spawnflags & PORTAL_CAMERA_FAST_ROTATE) != 0 {
            PORTAL_ROLL_SPEED_FAST
        } else {
            0.0
        };
        let sway_enabled = (spawnflags & PORTAL_CAMERA_NO_SWING) == 0;

        let (cam_target, _) = spawn_string(camera, "target", "");
        let dir = if let Some(look_at) = find_spawn_by_targetname(entities, cam_target) {
            let (target_origin, _) = spawn_vector(look_at, "origin", "0 0 0");
            let mut d = vector_subtract(&target_origin, &camera_origin);
            let _ = vector_normalize(&mut d);
            d
        } else {
            let mut cam_angles = parse_entity_angles(camera);
            set_movedir(&mut cam_angles)
        };

        let mut camera_angles = vectoangles(&dir);
        camera_angles[2] = roll;
        camera_angles = normalize_zero_vec(camera_angles);

        specs.push(PortalSurfaceSpec {
            origin,
            camera_origin,
            camera_angles,
            roll_speed,
            sway_enabled,
        });
    }

    specs
}

/// Resolved `misc_teleporter_dest` map anchor (`SP_misc_teleporter_dest` in `code/game/g_misc.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeleporterDest {
    /// Target name matched by `trigger_teleport` / `target_teleporter`.
    pub targetname: String,
    /// Destination world origin.
    pub origin: [f32; 3],
    /// Destination exit Euler angles `[pitch, yaw, roll]`.
    pub angles: [f32; 3],
}

/// Extracts all `misc_teleporter_dest` entities from a parsed entity lump.
#[must_use]
pub fn resolve_teleporter_dests(entities: &[SpawnVars]) -> Vec<TeleporterDest> {
    let mut dests = Vec::new();

    for ent in entities {
        let (classname, _) = spawn_string(ent, "classname", "");
        if !classname.eq_ignore_ascii_case("misc_teleporter_dest") {
            continue;
        }

        let (targetname, _) = spawn_string(ent, "targetname", "");
        let (origin, _) = spawn_vector(ent, "origin", "0 0 0");
        let angles = normalize_zero_vec(parse_entity_angles(ent));

        dests.push(TeleporterDest {
            targetname: targetname.to_owned(),
            origin,
            angles,
        });
    }

    dests
}
