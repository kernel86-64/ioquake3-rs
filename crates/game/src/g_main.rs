//! Match rules, scoreboard ranking, exit conditions, intermission camera,
//! voting, warmup countdown, and level frame loop ported from
//! `code/game/g_main.c`.

use std::collections::BTreeSet;
use std::fmt;

use ioq3_qcommon::q_math::{VEC3_ORIGIN, vectoangles, vector_length, vector_subtract};

use crate::bg_public::{
    ET_MOVER, GT_CTF, GT_FFA, GT_SINGLE_PLAYER, GT_TEAM, GT_TOURNAMENT, TEAM_BLUE, TEAM_FREE,
    TEAM_RED, TEAM_SPECTATOR, VOTE_TIME,
};
use crate::g_mover::run_mover_step;
use crate::g_utils::{GEntity, find_by_targetname, pick_target};

/// Bit flag OR'd into a player's rank when tied with another player
/// (`RANK_TIED_FLAG = 0x4000`).
pub const RANK_TIED_FLAG: i32 = crate::bg_public::RANK_TIED_FLAG;
/// Sentinel score placed in `CS_SCORES1`/`CS_SCORES2` when no client occupies
/// that slot (`SCORE_NOT_PRESENT = -9999`).
pub const SCORE_NOT_PRESENT: i32 = crate::bg_public::SCORE_NOT_PRESENT;
/// Vote duration in milliseconds (`VOTE_TIME = 30000`).
pub const VOTE_TIME_MS: i32 = VOTE_TIME;
/// Delay in milliseconds between a vote passing and its command executing
/// (`level.voteExecuteTime = level.time + 3000`).
pub const VOTE_EXECUTE_DELAY_MS: i32 = 3_000;
/// Delay in milliseconds between qualifying for exit and moving players to the
/// intermission camera (`INTERMISSION_DELAY_TIME = 1000`).
pub const INTERMISSION_DELAY_TIME_MS: i32 = 1_000;
/// Single-player intermission delay in milliseconds
/// (`SP_INTERMISSION_DELAY_TIME = 5000`).
pub const SP_INTERMISSION_DELAY_TIME_MS: i32 = 5_000;
/// Minimum time in milliseconds spent in intermission before exiting
/// (`CheckIntermissionExit` 5-second floor).
pub const INTERMISSION_MIN_WAIT_MS: i32 = 5_000;
/// Maximum time in milliseconds after the first ready signal before forcing
/// level exit (`CheckIntermissionExit` 10-second timeout).
pub const INTERMISSION_READY_TIMEOUT_MS: i32 = 10_000;
/// Extra offset added to `warmupTime` when issuing `map_restart 0`
/// (`CheckTournament`).
pub const WARMUP_RESTART_FUDGE_MS: i32 = 10_000;
/// Milliseconds per minute used for `timelimit` comparisons.
pub const MS_PER_MINUTE: i32 = 60_000;
/// Upper bound on `timelimit` minutes before `timelimit * 60000` overflows
/// `i32` (`INT_MAX / 60000` in `CheckExitRules`).
pub const MAX_TIMELIMIT_MINUTES: i32 = i32::MAX / MS_PER_MINUTE;
/// Vertical offset applied when falling back to a player spawn point
/// (`SelectRandomFurthestSpawnPoint` adds `+9`).
pub const SPAWN_Z_OFFSET: f32 = 9.0;
/// Default `fraglimit` cvar value from `gameCvarTable`.
pub const DEFAULT_FRAG_LIMIT: i32 = 20;
/// Default `capturelimit` cvar value from `gameCvarTable`.
pub const DEFAULT_CAPTURE_LIMIT: i32 = 8;
/// Default `g_warmup` cvar value in seconds from `gameCvarTable`.
pub const DEFAULT_WARMUP_SECONDS: i32 = 20;

const FL_NO_HUMANS: i32 = 0x0000_4000;

/// Match gametype (`gametype_t` from `code/game/bg_public.h`).
#[repr(i32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GameType {
    /// Free For All (`GT_FFA = 0`).
    #[default]
    Ffa = GT_FFA,
    /// 1v1 Tournament (`GT_TOURNAMENT = 1`).
    Tournament = GT_TOURNAMENT,
    /// Single-player arena (`GT_SINGLE_PLAYER = 2`).
    SinglePlayer = GT_SINGLE_PLAYER,
    /// Team Deathmatch (`GT_TEAM = 3`).
    Team = GT_TEAM,
    /// Capture the Flag (`GT_CTF = 4`).
    Ctf = GT_CTF,
}

/// Error returned when converting an out-of-range integer to [`GameType`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidGameTypeError {
    /// Unrecognized `g_gametype` integer value.
    pub value: i32,
}

impl fmt::Display for InvalidGameTypeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid gametype value: {}", self.value)
    }
}

impl std::error::Error for InvalidGameTypeError {}

impl GameType {
    /// Converts this [`GameType`] to its wire `GT_*` integer discriminant.
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::Ffa => GT_FFA,
            Self::Tournament => GT_TOURNAMENT,
            Self::SinglePlayer => GT_SINGLE_PLAYER,
            Self::Team => GT_TEAM,
            Self::Ctf => GT_CTF,
        }
    }

    /// Converts a `GT_*` integer discriminant into a [`GameType`].
    pub const fn from_i32(value: i32) -> Option<Self> {
        match value {
            GT_FFA => Some(Self::Ffa),
            GT_TOURNAMENT => Some(Self::Tournament),
            GT_SINGLE_PLAYER => Some(Self::SinglePlayer),
            GT_TEAM => Some(Self::Team),
            GT_CTF => Some(Self::Ctf),
            _ => None,
        }
    }

    /// Returns `true` for team-based gametypes (`g_gametype >= GT_TEAM`).
    pub const fn is_team_game(self) -> bool {
        matches!(self, Self::Team | Self::Ctf)
    }

    /// Returns `true` for capture-the-flag gametypes (`g_gametype >= GT_CTF`).
    pub const fn is_ctf(self) -> bool {
        matches!(self, Self::Ctf)
    }
}

impl From<GameType> for i32 {
    fn from(value: GameType) -> Self {
        value.as_i32()
    }
}

impl TryFrom<i32> for GameType {
    type Error = InvalidGameTypeError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_i32(value).ok_or(InvalidGameTypeError { value })
    }
}

/// Configured match rules and limits (`g_fraglimit`, `g_timelimit`,
/// `g_capturelimit`, `g_warmup`, `g_gametype`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchLimits {
    /// Score target for FFA/Tournament/TDM (`fraglimit`; `<= 0` disables).
    pub frag_limit: i32,
    /// Match time limit in minutes (`timelimit`; `<= 0` or overflow disables).
    pub time_limit_minutes: i32,
    /// Capture target for CTF (`capturelimit`; `<= 0` disables).
    pub capture_limit: i32,
    /// Warmup countdown duration in seconds (`g_warmup`).
    pub warmup_seconds: i32,
    /// Active match gametype (`g_gametype`).
    pub gametype: GameType,
}

impl Default for MatchLimits {
    fn default() -> Self {
        Self {
            frag_limit: DEFAULT_FRAG_LIMIT,
            time_limit_minutes: 0,
            capture_limit: DEFAULT_CAPTURE_LIMIT,
            warmup_seconds: DEFAULT_WARMUP_SECONDS,
            gametype: GameType::Ffa,
        }
    }
}

impl MatchLimits {
    /// Returns `time_limit_minutes` clamped to `0` when out of C's valid range
    /// (`< 0` or `> INT_MAX / 60000`).
    pub const fn sanitized_time_limit_minutes(&self) -> i32 {
        if self.time_limit_minutes <= 0 || self.time_limit_minutes > MAX_TIMELIMIT_MINUTES {
            0
        } else {
            self.time_limit_minutes
        }
    }

    /// Returns `frag_limit` clamped to `0` when negative.
    pub const fn sanitized_frag_limit(&self) -> i32 {
        if self.frag_limit <= 0 {
            0
        } else {
            self.frag_limit
        }
    }

    /// Returns `capture_limit` clamped to `0` when negative.
    pub const fn sanitized_capture_limit(&self) -> i32 {
        if self.capture_limit <= 0 {
            0
        } else {
            self.capture_limit
        }
    }
}

/// Per-client scoreboard and ranking snapshot corresponding to the fields
/// consulted by `CalculateRanks`, `SortRanks`, and `CheckExitRules`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerScoreRow {
    /// Client slot index (`0..MAX_CLIENTS`).
    pub client_num: i32,
    /// Whether this client is connected (`pers.connected == CON_CONNECTED`).
    pub connected: bool,
    /// Session team (`TEAM_FREE`, `TEAM_RED`, `TEAM_BLUE`, `TEAM_SPECTATOR`).
    pub team: i32,
    /// Player score (`ps.persistant[PERS_SCORE]`).
    pub score: i32,
    /// Player latency in milliseconds (`ps.ping`).
    pub ping: i32,
    /// Level timestamp when the client entered the match (`pers.enterTime`).
    pub enter_time: i32,
    /// Whether this client is a bot (`r.svFlags & SVF_BOT`).
    pub is_bot: bool,
    /// Computed 0-based rank (`ps.persistant[PERS_RANK]`), OR'd with
    /// [`RANK_TIED_FLAG`] (`0x4000`) when tied.
    pub rank: i32,
}

impl PlayerScoreRow {
    /// Returns `true` if the client is connected and not a spectator.
    pub const fn is_playing(&self) -> bool {
        self.connected && self.team != TEAM_SPECTATOR
    }
}

/// Aggregate scoreboard summary produced by [`calculate_ranks`] mirroring
/// `level_locals_t` client counts, auto-follow slots, and sorted client list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RankSummary {
    /// Total connected clients (`level.numConnectedClients`).
    pub num_connected_clients: usize,
    /// Connected non-spectator clients (`level.numNonSpectatorClients`).
    pub num_non_spectator_clients: usize,
    /// Connected actively playing clients (`level.numPlayingClients`).
    pub num_playing_clients: usize,
    /// Connected playing human clients eligible to vote (`level.numVotingClients`).
    pub num_voting_clients: usize,
    /// Connected playing human clients per team (`[red, blue]`) eligible for
    /// team votes (`level.numteamVotingClients`).
    pub num_team_voting_clients: [usize; 2],
    /// First connected playing client (`client_num`) in slot order for
    /// spectator `follow1` mode (`level.follow1`).
    pub follow1: Option<i32>,
    /// Second connected playing client (`client_num`) in slot order for
    /// spectator `follow2` mode (`level.follow2`).
    pub follow2: Option<i32>,
    /// Connected client numbers sorted by rank: active players first
    /// (descending score, ascending `enter_time`, ascending `client_num`),
    /// followed by spectators (`level.sortedClients`).
    pub sorted_clients: Vec<i32>,
    /// Primary scoreboard headline score (`CS_SCORES1`), or
    /// [`SCORE_NOT_PRESENT`] when no connected client exists.
    pub score_first: i32,
    /// Secondary scoreboard headline score (`CS_SCORES2`), or
    /// [`SCORE_NOT_PRESENT`] when fewer than two connected clients exist.
    pub score_second: i32,
}

fn compare_player_rows(a: &PlayerScoreRow, b: &PlayerScoreRow) -> std::cmp::Ordering {
    let a_spec = a.team == TEAM_SPECTATOR;
    let b_spec = b.team == TEAM_SPECTATOR;
    if a_spec != b_spec {
        return a_spec.cmp(&b_spec);
    }
    if a_spec {
        return a
            .enter_time
            .cmp(&b.enter_time)
            .then_with(|| a.client_num.cmp(&b.client_num));
    }
    b.score
        .cmp(&a.score)
        .then_with(|| a.enter_time.cmp(&b.enter_time))
        .then_with(|| a.client_num.cmp(&b.client_num))
}

/// `CalculateRanks` (individual / FFA mode): sorts connected clients descending
/// by `score` then ascending by `enter_time` (with spectators placed after
/// playing clients), writes 0-based `rank` values with [`RANK_TIED_FLAG`]
/// (`0x4000`) on tied scores, and returns the aggregate [`RankSummary`].
pub fn calculate_ranks(players: &mut [PlayerScoreRow]) -> RankSummary {
    calculate_ranks_for_gametype(players, GameType::Ffa, 0, 0)
}

/// `CalculateRanks` with explicit [`GameType`] and team scores.
///
/// - For team games (`Team`, `Ctf`), every connected client receives team rank
///   `0` (red leads), `1` (blue leads), or `2` (tied), and `score_first` /
///   `score_second` reflect `red_score` and `blue_score`.
/// - For non-team games, playing clients receive 0-based individual ranks with
///   [`RANK_TIED_FLAG`] on ties (and on a sole player in `SinglePlayer`,
///   matching C `CalculateRanks`).
pub fn calculate_ranks_for_gametype(
    players: &mut [PlayerScoreRow],
    gametype: GameType,
    red_score: i32,
    blue_score: i32,
) -> RankSummary {
    let mut summary = RankSummary {
        score_first: SCORE_NOT_PRESENT,
        score_second: SCORE_NOT_PRESENT,
        ..RankSummary::default()
    };

    let mut active_indices: Vec<usize> = Vec::with_capacity(players.len());

    for (idx, player) in players.iter_mut().enumerate() {
        player.rank = 0;
        if !player.connected {
            continue;
        }
        active_indices.push(idx);
        summary.num_connected_clients += 1;

        if player.team != TEAM_SPECTATOR {
            summary.num_non_spectator_clients += 1;
            summary.num_playing_clients += 1;
            if !player.is_bot {
                summary.num_voting_clients += 1;
                if player.team == TEAM_RED {
                    summary.num_team_voting_clients[0] += 1;
                } else if player.team == TEAM_BLUE {
                    summary.num_team_voting_clients[1] += 1;
                }
            }
            if summary.follow1.is_none() {
                summary.follow1 = Some(player.client_num);
            } else if summary.follow2.is_none() {
                summary.follow2 = Some(player.client_num);
            }
        }
    }

    active_indices.sort_by(|&a, &b| compare_player_rows(&players[a], &players[b]));

    if gametype.is_team_game() {
        let team_rank = match red_score.cmp(&blue_score) {
            std::cmp::Ordering::Equal => 2,
            std::cmp::Ordering::Greater => 0,
            std::cmp::Ordering::Less => 1,
        };
        for &row_idx in &active_indices {
            players[row_idx].rank = team_rank;
        }
        summary.score_first = red_score;
        summary.score_second = blue_score;
    } else {
        let mut rank = 0_i32;
        let mut prev_score = 0_i32;
        for (pos, &row_idx) in active_indices
            .iter()
            .take(summary.num_playing_clients)
            .enumerate()
        {
            let new_score = players[row_idx].score;
            if pos == 0 || new_score != prev_score {
                rank = i32::try_from(pos).unwrap_or(i32::MAX);
                players[row_idx].rank = rank;
            } else {
                let prev_row_idx = active_indices[pos - 1];
                players[prev_row_idx].rank = rank | RANK_TIED_FLAG;
                players[row_idx].rank = rank | RANK_TIED_FLAG;
            }
            prev_score = new_score;
            if gametype == GameType::SinglePlayer && summary.num_playing_clients == 1 {
                players[row_idx].rank = rank | RANK_TIED_FLAG;
            }
        }

        if let Some(&first_idx) = active_indices.first() {
            summary.score_first = players[first_idx].score;
        }
        if let Some(&second_idx) = active_indices.get(1) {
            summary.score_second = players[second_idx].score;
        }
    }

    summary.sorted_clients = active_indices
        .iter()
        .map(|&idx| players[idx].client_num)
        .collect();

    summary
}

/// `ScoreIsTied`: returns `true` if at least two playing clients are present
/// and the leading score is tied.
pub fn score_is_tied(
    gametype: GameType,
    players: &[PlayerScoreRow],
    red_score: i32,
    blue_score: i32,
) -> bool {
    let mut playing_count = 0_usize;
    let mut top1: Option<i32> = None;
    let mut top2: Option<i32> = None;

    for player in players {
        if !player.is_playing() {
            continue;
        }
        playing_count += 1;
        if top1.is_none_or(|best| player.score >= best) {
            top2 = top1;
            top1 = Some(player.score);
        } else if top2.is_none_or(|second| player.score > second) {
            top2 = Some(player.score);
        }
    }

    if playing_count < 2 {
        return false;
    }

    if gametype.is_team_game() {
        return red_score == blue_score;
    }

    top1 == top2
}

/// Reason a match reached an exit condition in [`check_exit_rules`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// Elapsed match time reached `timelimit`.
    TimeLimit,
    /// A player (FFA/Tournament) or team (TDM) reached `fraglimit`.
    FragLimit,
    /// Red or blue team reached `capturelimit` in CTF.
    CaptureLimit,
}

impl ExitReason {
    /// Returns the log string emitted to `LogExit` in `code/game/g_main.c`.
    pub const fn log_message(self) -> &'static str {
        match self {
            Self::TimeLimit => "Timelimit hit.",
            Self::FragLimit => "Fraglimit hit.",
            Self::CaptureLimit => "Capturelimit hit.",
        }
    }
}

/// Match exit evaluation returned by [`check_exit_rules`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitDecision {
    /// No limit has been reached; continue the match.
    Continue,
    /// A match-ending limit was reached while leading scores are tied; hold in
    /// sudden-death overtime until the tie is broken.
    SuddenDeathOvertime,
    /// A match-ending limit was reached with a clear leader; begin exit.
    ExitMatch {
        /// Which match limit ended the game.
        reason: ExitReason,
    },
}

fn evaluate_limit_trigger(
    limits: &MatchLimits,
    level_time_ms: i32,
    start_time_ms: i32,
    players: &[PlayerScoreRow],
    red_score: i32,
    blue_score: i32,
    check_timelimit: TimelimitCheck,
) -> Option<ExitReason> {
    if check_timelimit == TimelimitCheck::Active {
        let time_limit_min = limits.sanitized_time_limit_minutes();
        if time_limit_min > 0 {
            let elapsed_ms = level_time_ms.saturating_sub(start_time_ms);
            if elapsed_ms >= time_limit_min * MS_PER_MINUTE {
                return Some(ExitReason::TimeLimit);
            }
        }
    }

    let frag_limit = limits.sanitized_frag_limit();
    if !limits.gametype.is_ctf() && frag_limit > 0 {
        if limits.gametype.is_team_game() {
            if red_score >= frag_limit || blue_score >= frag_limit {
                return Some(ExitReason::FragLimit);
            }
        } else if players
            .iter()
            .any(|p| p.connected && p.team == TEAM_FREE && p.score >= frag_limit)
        {
            return Some(ExitReason::FragLimit);
        }
    }

    let capture_limit = limits.sanitized_capture_limit();
    if limits.gametype.is_ctf()
        && capture_limit > 0
        && (red_score >= capture_limit || blue_score >= capture_limit)
    {
        return Some(ExitReason::CaptureLimit);
    }

    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimelimitCheck {
    Active,
    SuppressedDuringWarmup,
}

/// `CheckExitRules` + `ScoreIsTied`: evaluates `timelimit`, `fraglimit`, and
/// `capturelimit` against the current match state.
///
/// When any match limit is met:
/// - Returns [`ExitDecision::SuddenDeathOvertime`] if [`score_is_tied`] is
///   `true`, matching C's sudden-death hold (`if (ScoreIsTied()) return;`).
/// - Otherwise returns [`ExitDecision::ExitMatch`] with the triggering
///   [`ExitReason`].
///
/// When no limit has been reached, returns [`ExitDecision::Continue`].
pub fn check_exit_rules(
    limits: &MatchLimits,
    level_time_ms: i32,
    start_time_ms: i32,
    players: &[PlayerScoreRow],
    red_score: i32,
    blue_score: i32,
) -> ExitDecision {
    check_exit_rules_internal(
        limits,
        level_time_ms,
        start_time_ms,
        players,
        red_score,
        blue_score,
        TimelimitCheck::Active,
    )
}

fn check_exit_rules_internal(
    limits: &MatchLimits,
    level_time_ms: i32,
    start_time_ms: i32,
    players: &[PlayerScoreRow],
    red_score: i32,
    blue_score: i32,
    check_timelimit: TimelimitCheck,
) -> ExitDecision {
    let Some(reason) = evaluate_limit_trigger(
        limits,
        level_time_ms,
        start_time_ms,
        players,
        red_score,
        blue_score,
        check_timelimit,
    ) else {
        return ExitDecision::Continue;
    };

    if score_is_tied(limits.gametype, players, red_score, blue_score) {
        ExitDecision::SuddenDeathOvertime
    } else {
        ExitDecision::ExitMatch { reason }
    }
}

/// Intermission camera position and orientation (`level.intermission_origin`
/// and `level.intermission_angle`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IntermissionPose {
    /// World-space camera origin.
    pub origin: [f32; 3],
    /// Camera Euler view angles `[pitch, yaw, roll]` in degrees.
    pub angles: [f32; 3],
}

fn is_nonzero_vec3(v: [f32; 3]) -> bool {
    v.iter().any(|&c| c != 0.0)
}

fn entity_origin(ent: &GEntity) -> [f32; 3] {
    if is_nonzero_vec3(ent.s.origin) {
        ent.s.origin
    } else {
        ent.origin
    }
}

fn entity_angles(ent: &GEntity) -> [f32; 3] {
    if is_nonzero_vec3(ent.s.angles) {
        ent.s.angles
    } else {
        ent.angles
    }
}

fn is_spawn_point_entity(ent: &GEntity) -> bool {
    ent.inuse
        && (ent.classname.eq_ignore_ascii_case("info_player_deathmatch")
            || ent.classname.eq_ignore_ascii_case("info_player_start"))
}

fn select_fallback_spawn_pose(entities: &[GEntity]) -> IntermissionPose {
    let mut best_human_spot: Option<(f32, &GEntity)> = None;
    let mut first_any_spot: Option<&GEntity> = None;

    for ent in entities {
        if !is_spawn_point_entity(ent) {
            continue;
        }
        if first_any_spot.is_none() {
            first_any_spot = Some(ent);
        }
        if ent.flags & FL_NO_HUMANS != 0 {
            continue;
        }
        let origin = entity_origin(ent);
        let delta = vector_subtract(&origin, &VEC3_ORIGIN);
        let dist = vector_length(&delta);
        if best_human_spot.is_none_or(|(best_dist, _)| dist > best_dist) {
            best_human_spot = Some((dist, ent));
        }
    }

    let chosen = best_human_spot.map(|(_, ent)| ent).or(first_any_spot);
    let Some(spot) = chosen else {
        return IntermissionPose::default();
    };

    let mut origin = entity_origin(spot);
    origin[2] += SPAWN_Z_OFFSET;
    IntermissionPose {
        origin,
        angles: entity_angles(spot),
    }
}

/// `FindIntermissionPoint`: locates the first active `info_player_intermission`
/// entity and aims its view angles at its `target` entity (if present).
///
/// Falls back to a player spawn point (`info_player_deathmatch` /
/// `info_player_start`, with `origin[2] += 9.0` matching `SelectSpawnPoint`)
/// if the map has no `info_player_intermission`, or [`IntermissionPose::default`]
/// if no spawn points exist.
pub fn find_intermission_point(entities: &[GEntity]) -> IntermissionPose {
    let intermission = entities.iter().find(|ent| {
        ent.inuse
            && ent
                .classname
                .eq_ignore_ascii_case("info_player_intermission")
    });

    let Some(ent) = intermission else {
        return select_fallback_spawn_pose(entities);
    };

    let origin = entity_origin(ent);
    let mut angles = entity_angles(ent);

    if !ent.target.is_empty()
        && let Some(target_idx) = find_by_targetname(entities, &ent.target, 0)
    {
        let target_origin = entity_origin(&entities[target_idx]);
        let dir = vector_subtract(&target_origin, &origin);
        angles = vectoangles(&dir);
    }

    IntermissionPose { origin, angles }
}

/// Seeded variant of [`find_intermission_point`] that uses `G_PickTarget`
/// (`pick_target`) when multiple entities share the intermission's `targetname`.
pub fn find_intermission_point_seeded(
    entities: &[GEntity],
    prng_seed: &mut i32,
) -> IntermissionPose {
    let intermission = entities.iter().find(|ent| {
        ent.inuse
            && ent
                .classname
                .eq_ignore_ascii_case("info_player_intermission")
    });

    let Some(ent) = intermission else {
        return select_fallback_spawn_pose(entities);
    };

    let origin = entity_origin(ent);
    let mut angles = entity_angles(ent);

    if !ent.target.is_empty()
        && let Some(target_idx) = pick_target(entities, &ent.target, prng_seed)
    {
        let target_origin = entity_origin(&entities[target_idx]);
        let dir = vector_subtract(&target_origin, &origin);
        angles = vectoangles(&dir);
    }

    IntermissionPose { origin, angles }
}

/// Ballot direction cast by a client in [`VoteState::cast_vote`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteChoice {
    /// Vote in favor (`yes` / `1`).
    Yes,
    /// Vote against (`no` / `0`).
    No,
}

/// Error returned by [`VoteState::start_vote`] and [`VoteState::cast_vote`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteError {
    /// Another vote is already in progress.
    VoteInProgress,
    /// No vote is currently active.
    NoVoteInProgress,
    /// The vote command string was empty or whitespace-only.
    EmptyCommand,
    /// This client has already voted in the current ballot.
    AlreadyVoted,
}

impl fmt::Display for VoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VoteInProgress => f.write_str("a vote is already in progress"),
            Self::NoVoteInProgress => f.write_str("no vote is in progress"),
            Self::EmptyCommand => f.write_str("vote command cannot be empty"),
            Self::AlreadyVoted => f.write_str("client has already voted"),
        }
    }
}

impl std::error::Error for VoteError {}

/// Outcome produced by [`VoteState::check_vote`] mirroring `CheckVote` in
/// `code/game/g_main.c`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoteOutcome {
    /// No active ballot and no pending command ready to execute.
    Idle,
    /// Ballot is still open and awaiting a majority or 30-second timeout.
    InProgress,
    /// Ballot passed by strict majority (`voteYes > numVotingClients / 2`);
    /// execution is deferred by [`VOTE_EXECUTE_DELAY_MS`] (3 seconds).
    Passed {
        /// Command scheduled to run.
        command: String,
        /// Server timestamp (ms) after which execution fires (`level.time + 3000`).
        execute_at_ms: i32,
    },
    /// Previously passed ballot's 3-second delay elapsed (`voteExecuteTime < level.time`).
    Execute {
        /// Console command string to execute.
        command: String,
    },
    /// Ballot failed by opposing votes (`voteNo >= numVotingClients / 2`).
    Failed,
    /// Ballot timed out after [`VOTE_TIME_MS`] (30 seconds).
    TimedOut,
}

/// Active vote tracking and `CheckVote` state machine ported from
/// `code/game/g_main.c` and `code/game/g_cmds.c`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoteState {
    vote_string: String,
    vote_time_ms: Option<i32>,
    vote_execute_time_ms: Option<i32>,
    pending_execute_command: Option<String>,
    vote_yes: usize,
    vote_no: usize,
    voters: BTreeSet<i32>,
}

impl VoteState {
    /// Creates an idle [`VoteState`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if a vote is currently open.
    pub const fn is_active(&self) -> bool {
        self.vote_time_ms.is_some()
    }

    /// Timestamp (ms) when the current vote started, if active.
    pub const fn vote_time_ms(&self) -> Option<i32> {
        self.vote_time_ms
    }

    /// Deferred execution timestamp (ms) for a passed vote, if pending.
    pub const fn execute_time_ms(&self) -> Option<i32> {
        self.vote_execute_time_ms
    }

    /// Current vote command string.
    pub fn vote_string(&self) -> &str {
        &self.vote_string
    }

    /// Number of `Yes` votes cast in the active ballot.
    pub const fn vote_yes(&self) -> usize {
        self.vote_yes
    }

    /// Number of `No` votes cast in the active ballot.
    pub const fn vote_no(&self) -> usize {
        self.vote_no
    }

    /// Returns `true` if `client_num` has already voted in the active ballot.
    pub fn has_voted(&self, client_num: i32) -> bool {
        self.voters.contains(&client_num)
    }

    /// Starts a new vote called by `caller_client_num` at `level_time_ms`.
    ///
    /// Matching `Cmd_CallVote_f`, the caller automatically casts a `Yes` vote
    /// and is recorded in the voter set to prevent duplicate voting.
    ///
    /// # Errors
    ///
    /// Returns [`VoteError::VoteInProgress`] if a vote is already active, or
    /// [`VoteError::EmptyCommand`] if `command` is blank.
    pub fn start_vote(
        &mut self,
        caller_client_num: i32,
        command: impl Into<String>,
        level_time_ms: i32,
    ) -> Result<(), VoteError> {
        if self.vote_time_ms.is_some() {
            return Err(VoteError::VoteInProgress);
        }
        let cmd = command.into();
        if cmd.trim().is_empty() {
            return Err(VoteError::EmptyCommand);
        }

        self.vote_string = cmd;
        self.vote_time_ms = Some(level_time_ms);
        self.vote_yes = 1;
        self.vote_no = 0;
        self.voters.clear();
        self.voters.insert(caller_client_num);
        Ok(())
    }

    /// Records a ballot from `client_num` (`Cmd_Vote_f`).
    ///
    /// # Errors
    ///
    /// Returns [`VoteError::NoVoteInProgress`] if no vote is active, or
    /// [`VoteError::AlreadyVoted`] if `client_num` already voted (including the
    /// caller who automatically voted `Yes`).
    pub fn cast_vote(&mut self, client_num: i32, choice: VoteChoice) -> Result<(), VoteError> {
        if self.vote_time_ms.is_none() {
            return Err(VoteError::NoVoteInProgress);
        }
        if !self.voters.insert(client_num) {
            return Err(VoteError::AlreadyVoted);
        }
        match choice {
            VoteChoice::Yes => self.vote_yes += 1,
            VoteChoice::No => self.vote_no += 1,
        }
        Ok(())
    }

    /// Advances the vote state machine for `level_time_ms` and
    /// `num_voting_clients`, matching `CheckVote` in `code/game/g_main.c`.
    ///
    /// - Executes a previously passed command once `execute_time_ms < level_time_ms`.
    /// - Expires an active vote when `level_time_ms - vote_time_ms >= VOTE_TIME_MS` (30s).
    /// - Passes when `vote_yes > num_voting_clients / 2` (scheduling execution
    ///   at `level_time_ms + 3000`).
    /// - Fails when `vote_no >= num_voting_clients / 2`.
    pub fn check_vote(&mut self, level_time_ms: i32, num_voting_clients: usize) -> VoteOutcome {
        if let Some(execute_at_ms) = self.vote_execute_time_ms
            && execute_at_ms < level_time_ms
        {
            self.vote_execute_time_ms = None;
            if let Some(command) = self.pending_execute_command.take() {
                return VoteOutcome::Execute { command };
            }
        }

        let Some(started_at_ms) = self.vote_time_ms else {
            return VoteOutcome::Idle;
        };

        if level_time_ms.saturating_sub(started_at_ms) >= VOTE_TIME_MS {
            self.vote_time_ms = None;
            self.voters.clear();
            return VoteOutcome::TimedOut;
        }

        let half = num_voting_clients / 2;
        if self.vote_yes > half {
            let execute_at_ms = level_time_ms.saturating_add(VOTE_EXECUTE_DELAY_MS);
            let command = self.vote_string.clone();
            self.vote_execute_time_ms = Some(execute_at_ms);
            self.pending_execute_command = Some(command.clone());
            self.vote_time_ms = None;
            self.voters.clear();
            return VoteOutcome::Passed {
                command,
                execute_at_ms,
            };
        }

        if self.vote_no >= half {
            self.vote_time_ms = None;
            self.voters.clear();
            return VoteOutcome::Failed;
        }

        VoteOutcome::InProgress
    }
}

/// Initial warmup configuration passed to [`WarmupState::for_match`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarmupMode {
    /// Warmup disabled (`g_doWarmup == 0`).
    Disabled,
    /// Warmup enabled (`g_doWarmup != 0`).
    Enabled,
    /// Map just restarted after warmup (`g_restarted != 0`).
    PostRestart,
}

/// Internal warmup phase mirroring `level.warmupTime` and `level.restarted`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WarmupPhase {
    /// Match is live (`level.warmupTime == 0`).
    #[default]
    Live,
    /// Waiting for minimum players (`level.warmupTime == -1`).
    WaitingForPlayers,
    /// Countdown active until `end_time_ms` (`level.warmupTime > 0`).
    Countdown {
        /// Server timestamp (ms) when countdown ends.
        end_time_ms: i32,
    },
    /// Countdown expired and `map_restart 0` was requested (`level.restarted`).
    RestartRequested,
}

/// Per-frame warmup step result from [`WarmupState::step_warmup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarmupStep {
    /// Match is live with no warmup active.
    Live,
    /// Waiting for required players before countdown can start.
    WaitingForPlayers,
    /// Warmup countdown is ticking down.
    CountingDown {
        /// Remaining milliseconds (`>= 0`).
        remaining_ms: i32,
        /// Server timestamp (ms) when warmup expires (`CS_WARMUP`).
        end_time_ms: i32,
    },
    /// Warmup elapsed; caller should issue `map_restart 0` and begin the match.
    StartMatch,
}

/// Warmup state machine mirroring `CheckTournament` in `code/game/g_main.c`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WarmupState {
    phase: WarmupPhase,
    warmup_time_ms: i32,
    restarted: bool,
}

impl WarmupState {
    /// Creates a live (no-warmup) [`WarmupState`] (`level.warmupTime == 0`).
    pub const fn live() -> Self {
        Self {
            phase: WarmupPhase::Live,
            warmup_time_ms: 0,
            restarted: false,
        }
    }

    /// Creates a [`WarmupState`] waiting for players (`level.warmupTime == -1`).
    pub const fn waiting() -> Self {
        Self {
            phase: WarmupPhase::WaitingForPlayers,
            warmup_time_ms: -1,
            restarted: false,
        }
    }

    /// Initializes warmup state from `SP_worldspawn` rules (`g_restarted`,
    /// `g_doWarmup`, `g_gametype`).
    pub const fn for_match(gametype: GameType, mode: WarmupMode) -> Self {
        if matches!(gametype, GameType::SinglePlayer) {
            return Self::live();
        }
        match mode {
            WarmupMode::Disabled | WarmupMode::PostRestart => Self::live(),
            WarmupMode::Enabled => Self::waiting(),
        }
    }

    /// Current warmup phase.
    pub const fn phase(&self) -> WarmupPhase {
        self.phase
    }

    /// Current `level.warmupTime` value (`0` live, `-1` waiting, `> 0` end
    /// timestamp in milliseconds).
    pub const fn warmup_time_ms(&self) -> i32 {
        self.warmup_time_ms
    }

    /// Returns `true` when warmup is currently active (`level.warmupTime != 0`
    /// and restart has not yet completed).
    pub const fn is_active(&self) -> bool {
        self.warmup_time_ms != 0
    }

    /// Returns `true` once `map_restart 0` has been triggered by warmup expiry.
    pub const fn is_restarted(&self) -> bool {
        self.restarted
    }

    /// Resets an active countdown back to `WaitingForPlayers`, mirroring a live
    /// `g_warmup` cvar modification in `CheckTournament`.
    pub fn reset_countdown(&mut self) {
        if !matches!(
            self.phase,
            WarmupPhase::Live | WarmupPhase::RestartRequested
        ) {
            self.phase = WarmupPhase::WaitingForPlayers;
            self.warmup_time_ms = -1;
        }
    }

    /// Marks the post-warmup `map_restart 0` complete so the match enters
    /// [`WarmupPhase::Live`].
    pub fn mark_restart_complete(&mut self) {
        self.phase = WarmupPhase::Live;
        self.warmup_time_ms = 0;
        self.restarted = false;
    }

    /// Advances warmup state by one frame, matching `CheckTournament` in
    /// `code/game/g_main.c`.
    ///
    /// - If zero playing clients are present, state is preserved (matching C's
    ///   3-frame grace window during `map_restart`).
    /// - `Tournament` requires exactly 2 playing clients; `Team`/`Ctf` require
    ///   at least 1 Red and 1 Blue player; `Ffa` requires at least 2 players.
    /// - When requirements are met, starts countdown using C's `-1` second
    ///   fudge (`level_time_ms + (warmup_seconds - 1) * 1000`), or transitions
    ///   directly to [`WarmupStep::Live`] if `warmup_seconds <= 1`.
    /// - When `level_time_ms > end_time_ms`, adds [`WARMUP_RESTART_FUDGE_MS`]
    ///   and returns [`WarmupStep::StartMatch`].
    pub fn step_warmup(
        &mut self,
        limits: &MatchLimits,
        level_time_ms: i32,
        players: &[PlayerScoreRow],
    ) -> WarmupStep {
        if self.restarted {
            return WarmupStep::StartMatch;
        }

        let mut num_playing = 0_usize;
        let mut red_count = 0_usize;
        let mut blue_count = 0_usize;
        for player in players {
            if !player.is_playing() {
                continue;
            }
            num_playing += 1;
            if player.team == TEAM_RED {
                red_count += 1;
            } else if player.team == TEAM_BLUE {
                blue_count += 1;
            }
        }

        // Preserve state while 0 playing clients are connected (map_restart grace).
        if num_playing == 0 {
            return self.current_step(level_time_ms);
        }

        if limits.gametype == GameType::SinglePlayer {
            self.phase = WarmupPhase::Live;
            self.warmup_time_ms = 0;
            return WarmupStep::Live;
        }

        if limits.gametype == GameType::Tournament {
            if num_playing != 2 {
                self.phase = WarmupPhase::WaitingForPlayers;
                self.warmup_time_ms = -1;
                return WarmupStep::WaitingForPlayers;
            }
            return self.advance_countdown(limits.warmup_seconds, level_time_ms);
        }

        if self.phase == WarmupPhase::Live {
            return WarmupStep::Live;
        }

        let not_enough = if limits.gametype.is_team_game() {
            red_count < 1 || blue_count < 1
        } else {
            num_playing < 2
        };

        if not_enough {
            self.phase = WarmupPhase::WaitingForPlayers;
            self.warmup_time_ms = -1;
            return WarmupStep::WaitingForPlayers;
        }

        self.advance_countdown(limits.warmup_seconds, level_time_ms)
    }

    fn current_step(&self, level_time_ms: i32) -> WarmupStep {
        match self.phase {
            WarmupPhase::Live => WarmupStep::Live,
            WarmupPhase::WaitingForPlayers => WarmupStep::WaitingForPlayers,
            WarmupPhase::Countdown { end_time_ms } => WarmupStep::CountingDown {
                remaining_ms: end_time_ms.saturating_sub(level_time_ms).max(0),
                end_time_ms,
            },
            WarmupPhase::RestartRequested => WarmupStep::StartMatch,
        }
    }

    fn advance_countdown(&mut self, warmup_seconds: i32, level_time_ms: i32) -> WarmupStep {
        match self.phase {
            WarmupPhase::Live => WarmupStep::Live,
            WarmupPhase::RestartRequested => WarmupStep::StartMatch,
            WarmupPhase::WaitingForPlayers => {
                if warmup_seconds > 1 {
                    let duration_ms = warmup_seconds.saturating_sub(1).saturating_mul(1000);
                    let end_time_ms = level_time_ms.saturating_add(duration_ms);
                    self.phase = WarmupPhase::Countdown { end_time_ms };
                    self.warmup_time_ms = end_time_ms;
                    WarmupStep::CountingDown {
                        remaining_ms: duration_ms,
                        end_time_ms,
                    }
                } else {
                    self.phase = WarmupPhase::Live;
                    self.warmup_time_ms = 0;
                    WarmupStep::Live
                }
            }
            WarmupPhase::Countdown { end_time_ms } => {
                if level_time_ms > end_time_ms {
                    self.warmup_time_ms = end_time_ms.saturating_add(WARMUP_RESTART_FUDGE_MS);
                    self.phase = WarmupPhase::RestartRequested;
                    self.restarted = true;
                    WarmupStep::StartMatch
                } else {
                    WarmupStep::CountingDown {
                        remaining_ms: end_time_ms.saturating_sub(level_time_ms),
                        end_time_ms,
                    }
                }
            }
        }
    }
}

/// Console command selected by `ExitLevel` when leaving intermission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextMapCommand {
    /// Tournament restart (`map_restart 0`).
    MapRestart,
    /// Map rotation step (`vstr d1`, with `nextmap` updated to `"vstr d2"`).
    VstrD1,
    /// Default nextmap execution (`vstr nextmap`).
    VstrNextmap,
}

impl NextMapCommand {
    /// Returns the console command string appended by `ExitLevel`.
    pub const fn as_command(self) -> &'static str {
        match self {
            Self::MapRestart => "map_restart 0\n",
            Self::VstrD1 => "vstr d1\n",
            Self::VstrNextmap => "vstr nextmap\n",
        }
    }
}

/// Computes the console command and optional `nextmap` cvar update performed by
/// `ExitLevel` (`code/game/g_main.c`).
pub fn exit_level_command(
    gametype: GameType,
    nextmap_cvar: &str,
    d1_cvar: &str,
) -> (NextMapCommand, Option<&'static str>) {
    if gametype == GameType::Tournament {
        return (NextMapCommand::MapRestart, None);
    }
    if nextmap_cvar.eq_ignore_ascii_case("map_restart 0") && !d1_cvar.is_empty() {
        (NextMapCommand::VstrD1, Some("vstr d2"))
    } else {
        (NextMapCommand::VstrNextmap, None)
    }
}

/// Per-client intermission ready status passed to [`check_intermission_exit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientReadyState {
    /// Client has not signalled ready to exit intermission.
    Waiting,
    /// Client has pressed ready (`client->readyToExit`).
    Ready,
}

/// Minimal client snapshot consulted by [`check_intermission_exit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntermissionClientStatus {
    /// Client slot index (`0..MAX_CLIENTS`).
    pub client_num: i32,
    /// Whether this client is connected.
    pub connected: bool,
    /// Whether this client is a bot (excluded from ready checks).
    pub is_bot: bool,
    /// Whether this client signalled ready to leave intermission.
    pub ready: ClientReadyState,
}

/// Result of [`check_intermission_exit`] (`CheckIntermissionExit` in
/// `code/game/g_main.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntermissionExitOutcome {
    /// Remain in intermission; `ready_mask` holds `STAT_CLIENTS_READY` bits.
    Stay {
        /// Bitmask of ready human clients with `client_num < 16`.
        ready_mask: i32,
    },
    /// Exit intermission and transition to the next level (`ExitLevel`).
    ExitLevel {
        /// Bitmask of ready human clients with `client_num < 16`.
        ready_mask: i32,
    },
}

/// Intermission progression state (`intermissionQueued`, `intermissiontime`,
/// `readyToExit`, `exitTime`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum IntermissionState {
    /// Match is running normally.
    #[default]
    Playing,
    /// Exit condition met; waiting [`INTERMISSION_DELAY_TIME_MS`] before moving
    /// players to the intermission camera.
    Queued {
        /// Timestamp (ms) when exit was logged (`level.intermissionQueued`).
        queued_at_ms: i32,
        /// Reason the match ended.
        reason: ExitReason,
    },
    /// Players are at the intermission scoreboard camera (`level.intermissiontime`).
    Active {
        /// Timestamp (ms) when `BeginIntermission` fired.
        started_at_ms: i32,
        /// Intermission camera pose from [`find_intermission_point`].
        pose: IntermissionPose,
        /// Timestamp (ms) when the first client signalled ready (`level.exitTime`).
        ready_exit_started_ms: Option<i32>,
    },
    /// `ExitLevel` was triggered.
    Exited,
}

/// `CheckIntermissionExit`: updates `STAT_CLIENTS_READY` mask and decides when
/// intermission may exit.
///
/// - Never exits in `SinglePlayer`.
/// - Holds for at least [`INTERMISSION_MIN_WAIT_MS`] (5 seconds).
/// - Exits immediately once all human players are ready, or
///   [`INTERMISSION_READY_TIMEOUT_MS`] (10 seconds) after the first human
///   player readies (or after 5 + 10 seconds on a bot-only server).
pub fn check_intermission_exit(
    state: &mut IntermissionState,
    gametype: GameType,
    level_time_ms: i32,
    clients: &[IntermissionClientStatus],
) -> IntermissionExitOutcome {
    let IntermissionState::Active {
        started_at_ms,
        ref mut ready_exit_started_ms,
        ..
    } = *state
    else {
        return IntermissionExitOutcome::Stay { ready_mask: 0 };
    };

    if gametype == GameType::SinglePlayer {
        return IntermissionExitOutcome::Stay { ready_mask: 0 };
    }

    let mut ready = 0_usize;
    let mut not_ready = 0_usize;
    let mut player_count = 0_usize;
    let mut ready_mask = 0_i32;

    for client in clients {
        if !client.connected || client.is_bot {
            continue;
        }
        player_count += 1;
        match client.ready {
            ClientReadyState::Ready => {
                ready += 1;
                if (0..16).contains(&client.client_num) {
                    ready_mask |= 1_i32 << client.client_num;
                }
            }
            ClientReadyState::Waiting => {
                not_ready += 1;
            }
        }
    }

    if level_time_ms < started_at_ms.saturating_add(INTERMISSION_MIN_WAIT_MS) {
        return IntermissionExitOutcome::Stay { ready_mask };
    }

    if player_count > 0 {
        if ready == 0 {
            *ready_exit_started_ms = None;
            return IntermissionExitOutcome::Stay { ready_mask };
        }
        if not_ready == 0 {
            *state = IntermissionState::Exited;
            return IntermissionExitOutcome::ExitLevel { ready_mask };
        }
    }

    let exit_start = *ready_exit_started_ms.get_or_insert(level_time_ms);
    if level_time_ms < exit_start.saturating_add(INTERMISSION_READY_TIMEOUT_MS) {
        return IntermissionExitOutcome::Stay { ready_mask };
    }

    *state = IntermissionState::Exited;
    IntermissionExitOutcome::ExitLevel { ready_mask }
}

/// Summary of events produced by a single [`LevelFrameState::run_frame`] tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameStepReport {
    /// `true` if the frame was skipped because `level.restarted` is set.
    pub skipped_due_to_restart: bool,
    /// Number of active `ET_MOVER` entities stepped during this frame.
    pub movers_stepped: usize,
    /// Updated scoreboard ranking summary.
    pub rank_summary: RankSummary,
    /// Result of `CheckTournament` warmup step.
    pub warmup_step: Option<WarmupStep>,
    /// Result of `CheckExitRules` if the match was still playing.
    pub exit_decision: Option<ExitDecision>,
    /// Camera pose if `BeginIntermission` triggered on this frame.
    pub began_intermission: Option<IntermissionPose>,
    /// Result of `CheckVote`.
    pub vote_outcome: Option<VoteOutcome>,
}

/// Top-level match loop state mirroring `level_locals_t` (`G_RunFrame` in
/// `code/game/g_main.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct LevelFrameState {
    /// Total frames executed (`level.framenum`).
    pub framenum: i32,
    /// Current server time in milliseconds (`level.time`).
    pub time_ms: i32,
    /// Previous frame timestamp in milliseconds (`level.previousTime`).
    pub previous_time_ms: i32,
    /// Level start timestamp in milliseconds (`level.startTime`).
    pub start_time_ms: i32,
    /// Active match rules and limits.
    pub limits: MatchLimits,
    /// Red team score (`level.teamScores[TEAM_RED]`).
    pub red_score: i32,
    /// Blue team score (`level.teamScores[TEAM_BLUE]`).
    pub blue_score: i32,
    /// Warmup state machine (`CheckTournament`).
    pub warmup: WarmupState,
    /// Active vote state machine (`CheckVote`).
    pub vote: VoteState,
    /// Intermission progression state.
    pub intermission: IntermissionState,
    /// Set once `map_restart 0` is queued (`level.restarted`).
    pub restarted: bool,
}

impl LevelFrameState {
    /// Creates a fresh [`LevelFrameState`] initialized at `start_time_ms`.
    pub fn new(start_time_ms: i32, limits: MatchLimits, warmup_mode: WarmupMode) -> Self {
        let warmup = WarmupState::for_match(limits.gametype, warmup_mode);
        Self {
            framenum: 0,
            time_ms: start_time_ms,
            previous_time_ms: start_time_ms,
            start_time_ms,
            limits,
            red_score: 0,
            blue_score: 0,
            warmup,
            vote: VoteState::new(),
            intermission: IntermissionState::Playing,
            restarted: false,
        }
    }

    /// `G_RunFrame`: advances world movers, recalculates ranks, steps warmup,
    /// checks exit rules / queued intermission transition, and advances voting.
    pub fn run_frame(
        &mut self,
        level_time_ms: i32,
        entities: &mut [GEntity],
        players: &mut [PlayerScoreRow],
    ) -> FrameStepReport {
        if self.restarted {
            return FrameStepReport {
                skipped_due_to_restart: true,
                ..FrameStepReport::default()
            };
        }

        self.framenum = self.framenum.saturating_add(1);
        self.previous_time_ms = self.time_ms;
        self.time_ms = level_time_ms;

        let mut movers_stepped = 0_usize;
        for ent in entities.iter_mut() {
            if !ent.inuse {
                continue;
            }
            if ent.s.e_type == ET_MOVER {
                run_mover_step(ent, level_time_ms);
                movers_stepped += 1;
            }
        }

        let rank_summary = calculate_ranks_for_gametype(
            players,
            self.limits.gametype,
            self.red_score,
            self.blue_score,
        );

        let warmup_step = self
            .warmup
            .step_warmup(&self.limits, level_time_ms, players);
        if warmup_step == WarmupStep::StartMatch {
            self.restarted = true;
        }

        let mut exit_decision = None;
        let mut began_intermission = None;

        match self.intermission {
            IntermissionState::Playing => {
                let timelimit_check = if self.warmup.is_active() {
                    TimelimitCheck::SuppressedDuringWarmup
                } else {
                    TimelimitCheck::Active
                };
                let decision = check_exit_rules_internal(
                    &self.limits,
                    level_time_ms,
                    self.start_time_ms,
                    players,
                    self.red_score,
                    self.blue_score,
                    timelimit_check,
                );
                if let ExitDecision::ExitMatch { reason } = decision {
                    self.intermission = IntermissionState::Queued {
                        queued_at_ms: level_time_ms,
                        reason,
                    };
                }
                exit_decision = Some(decision);
            }
            IntermissionState::Queued { queued_at_ms, .. } => {
                if level_time_ms.saturating_sub(queued_at_ms) >= INTERMISSION_DELAY_TIME_MS {
                    let pose = find_intermission_point(entities);
                    self.intermission = IntermissionState::Active {
                        started_at_ms: level_time_ms,
                        pose,
                        ready_exit_started_ms: None,
                    };
                    began_intermission = Some(pose);
                }
            }
            IntermissionState::Active { .. } | IntermissionState::Exited => {}
        }

        let vote_outcome = self
            .vote
            .check_vote(level_time_ms, rank_summary.num_voting_clients);

        FrameStepReport {
            skipped_due_to_restart: false,
            movers_stepped,
            rank_summary,
            warmup_step: Some(warmup_step),
            exit_decision,
            began_intermission,
            vote_outcome: Some(vote_outcome),
        }
    }
}
