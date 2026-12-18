//! Teamplay, Capture the Flag (CTF), team balancing, map location callouts,
//! and client session persistence ported from `code/game/g_team.c`,
//! `code/game/g_team.h`, `code/game/g_session.c`, and `PickTeam` in
//! `code/game/g_client.c`.

use std::fmt;
use std::num::ParseIntError;
use std::ops::{BitAnd, BitOr, BitOrAssign};

use ioq3_qcommon::cm_load::ClipMap;
use ioq3_qcommon::cm_test::{areas_connected, cluster_pvs};
use ioq3_qcommon::q_math::{q_rand, vector_length, vector_subtract};

use crate::bg_public::{
    EF_AWARD_DEFEND, GT_TEAM, GT_TOURNAMENT, GTS_BLUETEAM_SCORED, GTS_BLUETEAM_TOOK_LEAD,
    GTS_REDTEAM_SCORED, GTS_REDTEAM_TOOK_LEAD, GTS_TEAMS_ARE_TIED, PW_BLUEFLAG, PW_REDFLAG,
    TEAM_BLUE, TEAM_FREE, TEAM_MAXOVERLAY, TEAM_RED, TEAM_SPECTATOR,
};
use crate::g_spawn::{SpawnVars, spawn_float, spawn_int, spawn_string, spawn_vector};

// ---------------------------------------------------------------------------
// CTF scoring, timing, and radius constants (`code/game/g_team.h`)
// ---------------------------------------------------------------------------

/// Score bonus awarded to the player who captures the enemy flag (`CTF_CAPTURE_BONUS`).
pub const CTF_CAPTURE_BONUS: i32 = 5;
/// Score bonus awarded to teammates on capture in standard Q3A (`CTF_TEAM_BONUS`).
pub const CTF_TEAM_BONUS: i32 = 0;
/// Score bonus awarded for returning a dropped friendly flag (`CTF_RECOVERY_BONUS`).
pub const CTF_RECOVERY_BONUS: i32 = 1;
/// Score bonus awarded for picking up the enemy flag in standard Q3A (`CTF_FLAG_BONUS`).
pub const CTF_FLAG_BONUS: i32 = 0;
/// Score bonus awarded for fragging the enemy flag carrier (`CTF_FRAG_CARRIER_BONUS`).
pub const CTF_FRAG_CARRIER_BONUS: i32 = 2;
/// Milliseconds before a dropped flag automatically returns to base (`CTF_FLAG_RETURN_TIME`).
pub const CTF_FLAG_RETURN_TIME: i32 = 40_000;

/// Milliseconds window for danger-protect bonus after an enemy hurts the friendly carrier
/// (`CTF_CARRIER_DANGER_PROTECT_TIMEOUT`).
pub const CTF_CARRIER_DANGER_PROTECT_TIMEOUT: i32 = 8_000;
/// Milliseconds window for carrier protection tracking (`CTF_CARRIER_PROTECT_TIMEOUT`).
pub const CTF_CARRIER_PROTECT_TIMEOUT: i32 = 10_000;
/// Milliseconds window for base flag defense tracking (`CTF_FLAG_DEFENSE_TIMEOUT`).
pub const CTF_FLAG_DEFENSE_TIMEOUT: i32 = 10_000;
/// Milliseconds window after returning the flag during which a capture awards a return assist
/// (`CTF_RETURN_FLAG_ASSIST_TIMEOUT`).
pub const CTF_RETURN_FLAG_ASSIST_TIMEOUT: i32 = 10_000;
/// Milliseconds window after fragging the enemy carrier during which a capture awards a frag assist
/// (`CTF_FRAG_CARRIER_ASSIST_TIMEOUT`).
pub const CTF_FRAG_CARRIER_ASSIST_TIMEOUT: i32 = 10_000;

/// Radius (world units) around a defended flag for target/attacker defense bonuses
/// (`CTF_TARGET_PROTECT_RADIUS`).
pub const CTF_TARGET_PROTECT_RADIUS: f32 = 1000.0;
/// Radius (world units) around a friendly flag carrier for carrier protection bonuses
/// (`CTF_ATTACKER_PROTECT_RADIUS`).
pub const CTF_ATTACKER_PROTECT_RADIUS: f32 = 1000.0;

/// Score bonus for fragging an enemy who recently hurt the friendly flag carrier
/// (`CTF_CARRIER_DANGER_PROTECT_BONUS`).
pub const CTF_CARRIER_DANGER_PROTECT_BONUS: i32 = 2;
/// Score bonus for fragging an enemy near the friendly flag carrier
/// (`CTF_CARRIER_PROTECT_BONUS`).
pub const CTF_CARRIER_PROTECT_BONUS: i32 = 1;
/// Score bonus for fragging an enemy near the friendly base flag (`CTF_FLAG_DEFENSE_BONUS`).
pub const CTF_FLAG_DEFENSE_BONUS: i32 = 1;
/// Score bonus for returning the friendly flag shortly before a capture
/// (`CTF_RETURN_FLAG_ASSIST_BONUS`).
pub const CTF_RETURN_FLAG_ASSIST_BONUS: i32 = 1;
/// Score bonus for fragging the enemy flag carrier shortly before a capture
/// (`CTF_FRAG_CARRIER_ASSIST_BONUS`).
pub const CTF_FRAG_CARRIER_ASSIST_BONUS: i32 = 2;

/// Grappling hook projectile speed (`CTF_GRAPPLE_SPEED`).
pub const CTF_GRAPPLE_SPEED: f32 = 750.0;
/// Grappling hook pull speed (`CTF_GRAPPLE_PULL_SPEED`).
pub const CTF_GRAPPLE_PULL_SPEED: f32 = 750.0;
/// Overhead reward sprite display duration in milliseconds (`REWARD_SPRITE_TIME`).
pub const REWARD_SPRITE_TIME: i32 = 2_000;
/// Maximum team spawn points considered by `SelectRandomTeamSpawnPoint` (`MAX_TEAM_SPAWN_POINTS`).
pub const MAX_TEAM_SPAWN_POINTS: usize = 32;
/// Vertical lift applied to CTF spawn origins (`SelectCTFSpawnPoint`: `origin[2] += 9`).
pub const CTF_SPAWN_Z_OFFSET: f32 = 9.0;
/// Initial maximum squared distance in `Team_GetLocation` (`3 * 8192^2`).
pub const TEAM_LOCATION_MAX_DIST_SQ: f32 = 3.0 * 8192.0 * 8192.0;

// ---------------------------------------------------------------------------
// Teams (`team_t`, `OtherTeam`, `TeamName`, `TeamColorString`, `OnSameTeam`)
// ---------------------------------------------------------------------------

/// Player team affiliation (`team_t` in `bg_public.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum Team {
    /// Free-for-all / no team (`TEAM_FREE = 0`).
    #[default]
    Free = TEAM_FREE,
    /// Red team (`TEAM_RED = 1`).
    Red = TEAM_RED,
    /// Blue team (`TEAM_BLUE = 2`).
    Blue = TEAM_BLUE,
    /// Spectator (`TEAM_SPECTATOR = 3`).
    Spectator = TEAM_SPECTATOR,
}

impl Team {
    /// `OtherTeam`: swaps `Red` and `Blue`, returning `Free` and `Spectator` unchanged.
    #[must_use]
    pub const fn other_team(self) -> Self {
        match self {
            Self::Red => Self::Blue,
            Self::Blue => Self::Red,
            Self::Free => Self::Free,
            Self::Spectator => Self::Spectator,
        }
    }

    /// `TeamName`: uppercase team name (`"RED"`, `"BLUE"`, `"SPECTATOR"`, or `"FREE"`).
    #[must_use]
    pub const fn team_name(self) -> &'static str {
        match self {
            Self::Red => "RED",
            Self::Blue => "BLUE",
            Self::Spectator => "SPECTATOR",
            Self::Free => "FREE",
        }
    }

    /// `TeamColorString`: Quake 3 color escape string for the team.
    #[must_use]
    pub const fn color_string(self) -> &'static str {
        match self {
            Self::Red => "^1",
            Self::Blue => "^4",
            Self::Spectator => "^3",
            Self::Free => "^7",
        }
    }

    /// Converts a raw C `team_t` integer into a [`Team`], or `None` if out of range.
    #[must_use]
    pub const fn from_i32(value: i32) -> Option<Self> {
        match value {
            TEAM_FREE => Some(Self::Free),
            TEAM_RED => Some(Self::Red),
            TEAM_BLUE => Some(Self::Blue),
            TEAM_SPECTATOR => Some(Self::Spectator),
            _ => None,
        }
    }

    /// Converts this [`Team`] into its C `team_t` integer discriminant.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Free => TEAM_FREE,
            Self::Red => TEAM_RED,
            Self::Blue => TEAM_BLUE,
            Self::Spectator => TEAM_SPECTATOR,
        }
    }

    /// Returns `true` for active CTF/TDM playing teams (`Red` or `Blue`).
    #[must_use]
    pub const fn is_playing_team(self) -> bool {
        matches!(self, Self::Red | Self::Blue)
    }

    /// Powerup slot (`PW_REDFLAG` / `PW_BLUEFLAG`) for this team's flag, if any.
    #[must_use]
    pub const fn flag_powerup(self) -> Option<usize> {
        match self {
            Self::Red => Some(PW_REDFLAG),
            Self::Blue => Some(PW_BLUEFLAG),
            Self::Free | Self::Spectator => None,
        }
    }

    /// Map entity classname (`"team_CTF_redflag"` / `"team_CTF_blueflag"`) for this team's flag.
    #[must_use]
    pub const fn flag_classname(self) -> Option<&'static str> {
        match self {
            Self::Red => Some("team_CTF_redflag"),
            Self::Blue => Some("team_CTF_blueflag"),
            Self::Free | Self::Spectator => None,
        }
    }

    /// Resolves a CTF flag entity classname (`"team_CTF_redflag"` / `"team_CTF_blueflag"`)
    /// to its owning [`Team`] (`Pickup_Team`).
    #[must_use]
    pub fn from_flag_classname(classname: &str) -> Option<Self> {
        match classname {
            "team_CTF_redflag" => Some(Self::Red),
            "team_CTF_blueflag" => Some(Self::Blue),
            _ => None,
        }
    }
}

impl From<Team> for i32 {
    fn from(team: Team) -> Self {
        team.to_i32()
    }
}

impl TryFrom<i32> for Team {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_i32(value).ok_or(value)
    }
}

/// `OnSameTeam`: returns `true` when `gametype >= GT_TEAM` and both players belong
/// to the same team.
#[must_use]
pub const fn on_same_team(gametype: i32, first: Team, second: Team) -> bool {
    gametype >= GT_TEAM && first.to_i32() == second.to_i32()
}

// ---------------------------------------------------------------------------
// CTF flag state, assist bitflags, and TeamGameState
// ---------------------------------------------------------------------------

/// Status of a CTF team flag (`flagStatus_t` for `GT_CTF`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FlagStatus {
    /// Flag is sitting at its home base pedestal (`FLAG_ATBASE`).
    #[default]
    AtBase,
    /// Flag is being carried by an enemy player (`FLAG_TAKEN`).
    Taken,
    /// Flag was dropped in the world and awaits return or timeout (`FLAG_DROPPED`).
    Dropped,
}

impl FlagStatus {
    /// Single-character encoding used in `CS_FLAGSTATUS` (`ctfFlagStatusRemap`:
    /// `'0'` = at base, `'1'` = taken, `'2'` = dropped).
    #[must_use]
    pub const fn ctf_status_char(self) -> char {
        match self {
            Self::AtBase => '0',
            Self::Taken => '1',
            Self::Dropped => '2',
        }
    }

    /// Parses a single `CS_FLAGSTATUS` character (`'0'`, `'1'`, `'2'`) back into a [`FlagStatus`].
    #[must_use]
    pub const fn from_ctf_char(ch: char) -> Option<Self> {
        match ch {
            '0' => Some(Self::AtBase),
            '1' => Some(Self::Taken),
            '2' => Some(Self::Dropped),
            _ => None,
        }
    }

    /// Converts to the C `flagStatus_t` discriminant (`FLAG_ATBASE = 0`,
    /// `FLAG_TAKEN = 1`, `FLAG_DROPPED = 4`).
    #[must_use]
    pub const fn to_c_flag_status(self) -> i32 {
        match self {
            Self::AtBase => 0,
            Self::Taken => 1,
            Self::Dropped => 4,
        }
    }

    /// Converts from a C `flagStatus_t` discriminant (`0`, `1`, `4`).
    #[must_use]
    pub const fn from_c_flag_status(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::AtBase),
            1 => Some(Self::Taken),
            4 => Some(Self::Dropped),
            _ => None,
        }
    }
}

/// Whether a player is currently carrying the opposing team's flag.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FlagCarryState {
    /// Player is not carrying an enemy flag.
    #[default]
    NotCarrying,
    /// Player is carrying the enemy team's flag.
    CarryingEnemyFlag,
}

/// Bitmask of capture assist awards active when a flag capture occurs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CaptureAssistFlags(u32);

impl CaptureAssistFlags {
    /// No capture assist windows were active.
    pub const NONE: Self = Self(0);
    /// Friendly flag was returned within [`CTF_RETURN_FLAG_ASSIST_TIMEOUT`].
    pub const RETURN_FLAG: Self = Self(1 << 0);
    /// Enemy flag carrier was fragged within [`CTF_FRAG_CARRIER_ASSIST_TIMEOUT`].
    pub const FRAG_CARRIER: Self = Self(1 << 1);

    /// Returns the raw bitmask value.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if no assist flags are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Combines two sets of assist flags.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Total bonus points represented by the set assist flags.
    #[must_use]
    pub const fn total_assist_bonus(self) -> i32 {
        let mut total = 0;
        if self.contains(Self::RETURN_FLAG) {
            total += CTF_RETURN_FLAG_ASSIST_BONUS;
        }
        if self.contains(Self::FRAG_CARRIER) {
            total += CTF_FRAG_CARRIER_ASSIST_BONUS;
        }
        total
    }
}

impl BitOr for CaptureAssistFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for CaptureAssistFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for CaptureAssistFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

/// CTF match state combining `teamgame_t` (`g_team.c`), `level.teamScores`,
/// flag base/current positions, and `capturelimit`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamGameState {
    /// Current status of the red flag (`teamgame.redStatus`).
    pub red_status: FlagStatus,
    /// Current status of the blue flag (`teamgame.blueStatus`).
    pub blue_status: FlagStatus,
    /// Home base origin of the red flag (`team_CTF_redflag`).
    pub red_base_origin: [f32; 3],
    /// Home base origin of the blue flag (`team_CTF_blueflag`).
    pub blue_base_origin: [f32; 3],
    /// Current world position of the red flag (base or dropped position).
    pub red_flag_origin: [f32; 3],
    /// Current world position of the blue flag (base or dropped position).
    pub blue_flag_origin: [f32; 3],
    /// Timestamp (ms) when the red flag was last taken (`teamgame.redTakenTime`).
    pub red_taken_time: i32,
    /// Timestamp (ms) when the blue flag was last taken (`teamgame.blueTakenTime`).
    pub blue_taken_time: i32,
    /// Timestamp (ms) when the red flag was dropped, if currently [`FlagStatus::Dropped`].
    pub red_dropped_time: Option<i32>,
    /// Timestamp (ms) when the blue flag was dropped, if currently [`FlagStatus::Dropped`].
    pub blue_dropped_time: Option<i32>,
    /// Timestamp (ms) when the red flag was last returned to base.
    pub red_last_returned_time: Option<i32>,
    /// Timestamp (ms) when the blue flag was last returned to base.
    pub blue_last_returned_time: Option<i32>,
    /// Timestamp (ms) when a red player last fragged the blue flag carrier.
    pub red_last_fragged_carrier_time: Option<i32>,
    /// Timestamp (ms) when a blue player last fragged the red flag carrier.
    pub blue_last_fragged_carrier_time: Option<i32>,
    /// Timestamp (ms) of the most recent capture (`teamgame.last_flag_capture`).
    pub last_flag_capture_time: Option<i32>,
    /// Team that scored the most recent capture (`teamgame.last_capture_team`).
    pub last_capture_team: Option<Team>,
    /// Red team score (`level.teamScores[TEAM_RED]`).
    pub red_score: i32,
    /// Blue team score (`level.teamScores[TEAM_BLUE]`).
    pub blue_score: i32,
    /// Capture limit (`capturelimit`; `0` disables the limit).
    pub capture_limit: i32,
}

impl TeamGameState {
    /// Initializes a fresh CTF match (`Team_InitGame`) with both flags at their
    /// base origins and zeroed scores.
    #[must_use]
    pub fn new(red_base_origin: [f32; 3], blue_base_origin: [f32; 3], capture_limit: i32) -> Self {
        Self {
            red_status: FlagStatus::AtBase,
            blue_status: FlagStatus::AtBase,
            red_base_origin,
            blue_base_origin,
            red_flag_origin: red_base_origin,
            blue_flag_origin: blue_base_origin,
            capture_limit,
            ..Self::default()
        }
    }

    /// Returns the flag status for `Red` or `Blue` (`None` for `Free` / `Spectator`).
    #[must_use]
    pub const fn flag_status(&self, team: Team) -> Option<FlagStatus> {
        match team {
            Team::Red => Some(self.red_status),
            Team::Blue => Some(self.blue_status),
            Team::Free | Team::Spectator => None,
        }
    }

    /// `Team_SetFlagStatus`: updates the flag status for `team`, returning `true`
    /// if the status changed.
    pub fn set_flag_status(&mut self, team: Team, status: FlagStatus) -> bool {
        match team {
            Team::Red if self.red_status != status => {
                self.red_status = status;
                true
            }
            Team::Blue if self.blue_status != status => {
                self.blue_status = status;
                true
            }
            _ => false,
        }
    }

    /// Returns the current world origin of `team`'s flag.
    #[must_use]
    pub const fn flag_origin(&self, team: Team) -> Option<[f32; 3]> {
        match team {
            Team::Red => Some(self.red_flag_origin),
            Team::Blue => Some(self.blue_flag_origin),
            Team::Free | Team::Spectator => None,
        }
    }

    /// Returns the home base origin of `team`'s flag.
    #[must_use]
    pub const fn base_origin(&self, team: Team) -> Option<[f32; 3]> {
        match team {
            Team::Red => Some(self.red_base_origin),
            Team::Blue => Some(self.blue_base_origin),
            Team::Free | Team::Spectator => None,
        }
    }

    /// Returns the score for `team` (`0` for `Free` / `Spectator`).
    #[must_use]
    pub const fn team_score(&self, team: Team) -> i32 {
        match team {
            Team::Red => self.red_score,
            Team::Blue => self.blue_score,
            Team::Free | Team::Spectator => 0,
        }
    }

    /// `AddTeamScore`: adds `score` to `team` (`Red` or `Blue`) and returns the
    /// `GTS_*` global team sound event parameter (`None` for non-playing teams).
    pub fn add_team_score(&mut self, team: Team, score: i32) -> Option<i32> {
        match team {
            Team::Red => {
                let new_red = self.red_score.saturating_add(score);
                let sound = if new_red == self.blue_score {
                    GTS_TEAMS_ARE_TIED
                } else if self.red_score <= self.blue_score && new_red > self.blue_score {
                    GTS_REDTEAM_TOOK_LEAD
                } else {
                    GTS_REDTEAM_SCORED
                };
                self.red_score = new_red;
                Some(sound)
            }
            Team::Blue => {
                let new_blue = self.blue_score.saturating_add(score);
                let sound = if new_blue == self.red_score {
                    GTS_TEAMS_ARE_TIED
                } else if self.blue_score <= self.red_score && new_blue > self.red_score {
                    GTS_BLUETEAM_TOOK_LEAD
                } else {
                    GTS_BLUETEAM_SCORED
                };
                self.blue_score = new_blue;
                Some(sound)
            }
            Team::Free | Team::Spectator => None,
        }
    }

    /// Encodes `CS_FLAGSTATUS` for `GT_CTF` as a two-character string (`"00"`..`"22"`),
    /// where character 0 is the red flag status and character 1 is the blue flag status.
    #[must_use]
    pub fn flag_status_configstring(&self) -> String {
        let mut out = String::with_capacity(2);
        out.push(self.red_status.ctf_status_char());
        out.push(self.blue_status.ctf_status_char());
        out
    }

    /// Marks `flag_team`'s flag as dropped at `origin` at `now_ms` (`Team_CheckDroppedItem`).
    /// Returns `true` if `flag_team` is `Red` or `Blue`.
    pub fn drop_flag(&mut self, flag_team: Team, origin: [f32; 3], now_ms: i32) -> bool {
        match flag_team {
            Team::Red => {
                self.red_status = FlagStatus::Dropped;
                self.red_flag_origin = origin;
                self.red_dropped_time = Some(now_ms);
                true
            }
            Team::Blue => {
                self.blue_status = FlagStatus::Dropped;
                self.blue_flag_origin = origin;
                self.blue_dropped_time = Some(now_ms);
                true
            }
            Team::Free | Team::Spectator => false,
        }
    }

    /// `Team_ResetFlag`: returns `flag_team`'s flag to its home base origin and clears
    /// its drop timer. When `returned_at_ms` is `Some(t)`, also records `last_returned_time`.
    pub fn reset_flag(&mut self, flag_team: Team, returned_at_ms: Option<i32>) -> bool {
        match flag_team {
            Team::Red => {
                self.red_status = FlagStatus::AtBase;
                self.red_flag_origin = self.red_base_origin;
                self.red_dropped_time = None;
                if let Some(t) = returned_at_ms {
                    self.red_last_returned_time = Some(t);
                }
                true
            }
            Team::Blue => {
                self.blue_status = FlagStatus::AtBase;
                self.blue_flag_origin = self.blue_base_origin;
                self.blue_dropped_time = None;
                if let Some(t) = returned_at_ms {
                    self.blue_last_returned_time = Some(t);
                }
                true
            }
            Team::Free | Team::Spectator => false,
        }
    }

    /// `Team_ResetFlags`: returns both red and blue flags to their home base origins.
    pub fn reset_flags(&mut self) {
        let _ = self.reset_flag(Team::Red, None);
        let _ = self.reset_flag(Team::Blue, None);
    }

    /// Records that a player on `attacker_team` fragged the opposing flag carrier at `now_ms`,
    /// enabling [`CaptureAssistFlags::FRAG_CARRIER`] for subsequent captures within
    /// [`CTF_FRAG_CARRIER_ASSIST_TIMEOUT`].
    pub fn record_carrier_frag(&mut self, attacker_team: Team, now_ms: i32) {
        match attacker_team {
            Team::Red => self.red_last_fragged_carrier_time = Some(now_ms),
            Team::Blue => self.blue_last_fragged_carrier_time = Some(now_ms),
            Team::Free | Team::Spectator => {}
        }
    }

    /// `Team_DroppedFlagThink`: checks whether either dropped flag has exceeded
    /// [`CTF_FLAG_RETURN_TIME`] at `now_ms`, automatically resetting any expired flag
    /// to base and returning the teams whose flags timed out.
    pub fn check_dropped_flag_timeouts(&mut self, now_ms: i32) -> Vec<Team> {
        let mut returned = Vec::new();
        if self.red_status == FlagStatus::Dropped
            && self
                .red_dropped_time
                .is_some_and(|dropped| now_ms.saturating_sub(dropped) >= CTF_FLAG_RETURN_TIME)
        {
            let _ = self.reset_flag(Team::Red, Some(now_ms));
            returned.push(Team::Red);
        }
        if self.blue_status == FlagStatus::Dropped
            && self
                .blue_dropped_time
                .is_some_and(|dropped| now_ms.saturating_sub(dropped) >= CTF_FLAG_RETURN_TIME)
        {
            let _ = self.reset_flag(Team::Blue, Some(now_ms));
            returned.push(Team::Blue);
        }
        returned
    }

    /// Returns the winning team if `capture_limit > 0` and either team has reached it.
    #[must_use]
    pub const fn capture_limit_reached(&self) -> Option<Team> {
        if self.capture_limit <= 0 {
            return None;
        }
        if self.red_score >= self.capture_limit {
            Some(Team::Red)
        } else if self.blue_score >= self.capture_limit {
            Some(Team::Blue)
        } else {
            None
        }
    }

    const fn last_returned_time(&self, team: Team) -> Option<i32> {
        match team {
            Team::Red => self.red_last_returned_time,
            Team::Blue => self.blue_last_returned_time,
            Team::Free | Team::Spectator => None,
        }
    }

    const fn last_fragged_carrier_time(&self, team: Team) -> Option<i32> {
        match team {
            Team::Red => self.red_last_fragged_carrier_time,
            Team::Blue => self.blue_last_fragged_carrier_time,
            Team::Free | Team::Spectator => None,
        }
    }
}

// ---------------------------------------------------------------------------
// CTF flag touch transitions (`Team_TouchOurFlag` + `Team_TouchEnemyFlag`)
// ---------------------------------------------------------------------------

/// Result of a player touching a CTF flag via [`touch_flag`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CtfTouchOutcome {
    /// Player captured the enemy flag at their own home base (`Team_TouchOurFlag`).
    Captured {
        /// Personal score bonus awarded to the capturer (`CTF_CAPTURE_BONUS`).
        scorer_bonus: i32,
        /// Updated team score after incrementing by 1.
        team_score: i32,
        /// Capture assist windows active at the moment of capture.
        assist_flags: CaptureAssistFlags,
    },
    /// Player returned their own team's dropped flag (`Team_TouchOurFlag`).
    Returned {
        /// Personal score bonus awarded to the returner (`CTF_RECOVERY_BONUS`).
        bonus: i32,
    },
    /// Player picked up the opposing team's flag (`Team_TouchEnemyFlag`).
    PickedUp {
        /// Personal score bonus awarded on pickup (`CTF_FLAG_BONUS`).
        bonus: i32,
    },
    /// Touch had no effect (e.g., touching own base flag while empty-handed,
    /// spectator touching a flag, or flag already taken).
    #[default]
    NoAction,
}

/// Evaluates whether a teammate earned capture assist bonuses at `now_ms`
/// (`Team_TouchOurFlag` teammate loop in `g_team.c`).
///
/// Returns `(assist_flags, total_bonus)`. Note that in C both assist checks are
/// independent `if` blocks, so a teammate who both returned the flag and fragged
/// the enemy carrier within 10 seconds earns both bonuses.
#[must_use]
pub const fn capture_teammate_assist(
    last_returned_flag: Option<i32>,
    last_fragged_carrier: Option<i32>,
    now_ms: i32,
) -> (CaptureAssistFlags, i32) {
    let mut flags = CaptureAssistFlags::NONE;
    if let Some(returned_at) = last_returned_flag
        && now_ms >= returned_at
        && returned_at.saturating_add(CTF_RETURN_FLAG_ASSIST_TIMEOUT) > now_ms
    {
        flags = flags.union(CaptureAssistFlags::RETURN_FLAG);
    }
    if let Some(fragged_at) = last_fragged_carrier
        && now_ms >= fragged_at
        && fragged_at.saturating_add(CTF_FRAG_CARRIER_ASSIST_TIMEOUT) > now_ms
    {
        flags = flags.union(CaptureAssistFlags::FRAG_CARRIER);
    }
    (flags, flags.total_assist_bonus())
}

/// `Pickup_Team` / `Team_TouchOurFlag` / `Team_TouchEnemyFlag`: resolves a player
/// on `player_team` touching `flag_team`'s flag at `now_ms`, updating `state` in place.
pub fn touch_flag(
    state: &mut TeamGameState,
    player_team: Team,
    flag_team: Team,
    player_carrying_enemy_flag: FlagCarryState,
    now_ms: i32,
) -> CtfTouchOutcome {
    if !player_team.is_playing_team() || !flag_team.is_playing_team() {
        return CtfTouchOutcome::NoAction;
    }

    let Some(flag_status) = state.flag_status(flag_team) else {
        return CtfTouchOutcome::NoAction;
    };

    if player_team == flag_team {
        // Team_TouchOurFlag
        match flag_status {
            FlagStatus::Dropped => {
                let _ = state.reset_flag(flag_team, Some(now_ms));
                CtfTouchOutcome::Returned {
                    bonus: CTF_RECOVERY_BONUS,
                }
            }
            FlagStatus::AtBase => {
                if player_carrying_enemy_flag != FlagCarryState::CarryingEnemyFlag {
                    return CtfTouchOutcome::NoAction;
                }
                let (assist_flags, _) = capture_teammate_assist(
                    state.last_returned_time(player_team),
                    state.last_fragged_carrier_time(player_team),
                    now_ms,
                );
                state.last_flag_capture_time = Some(now_ms);
                state.last_capture_team = Some(player_team);
                let _ = state.add_team_score(player_team, 1);
                let team_score = state.team_score(player_team);
                state.reset_flags();
                CtfTouchOutcome::Captured {
                    scorer_bonus: CTF_CAPTURE_BONUS,
                    team_score,
                    assist_flags,
                }
            }
            FlagStatus::Taken => CtfTouchOutcome::NoAction,
        }
    } else {
        // Team_TouchEnemyFlag
        if player_carrying_enemy_flag == FlagCarryState::CarryingEnemyFlag {
            return CtfTouchOutcome::NoAction;
        }
        match flag_status {
            FlagStatus::AtBase | FlagStatus::Dropped => {
                let _ = state.set_flag_status(flag_team, FlagStatus::Taken);
                match flag_team {
                    Team::Red => {
                        state.red_dropped_time = None;
                        state.red_taken_time = now_ms;
                    }
                    Team::Blue => {
                        state.blue_dropped_time = None;
                        state.blue_taken_time = now_ms;
                    }
                    Team::Free | Team::Spectator => {}
                }
                CtfTouchOutcome::PickedUp {
                    bonus: CTF_FLAG_BONUS,
                }
            }
            FlagStatus::Taken => CtfTouchOutcome::NoAction,
        }
    }
}

// ---------------------------------------------------------------------------
// PVS helper (`SV_inPVS`) and `target_location` lookup (`Team_GetLocation`)
// ---------------------------------------------------------------------------

/// `SV_inPVS`: checks whether `p1` and `p2` are potentially visible to each other
/// in `map`'s BSP PVS and area-portal graph.
#[must_use]
pub fn in_pvs(map: &ClipMap, p1: [f32; 3], p2: [f32; 3]) -> bool {
    let Some(leaf1) = map.point_leaf(p1, 0) else {
        return false;
    };
    let Some(leaf2) = map.point_leaf(p2, 0) else {
        return false;
    };
    let (Some(l1), Some(l2)) = (map.leafs.get(leaf1), map.leafs.get(leaf2)) else {
        return false;
    };
    if map.vised {
        let Ok(c2) = usize::try_from(l2.cluster) else {
            return false;
        };
        let mask = cluster_pvs(map, l1.cluster);
        let byte_idx = c2 >> 3;
        let bit_mask = 1_u8 << (c2 & 7);
        if mask
            .get(byte_idx)
            .is_none_or(|&byte| (byte & bit_mask) == 0)
        {
            return false;
        }
    }
    areas_connected(map, l1.area, l2.area)
}

/// Map callout anchor (`target_location` entity in `g_target.c` / `g_team.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamTargetLocation {
    /// World origin of the `target_location` entity.
    pub origin: [f32; 3],
    /// Callout text from the `"message"` spawn key.
    pub message: String,
    /// Color index `0..=7` from the `"count"` spawn key (`0` = uncolored).
    pub count: i32,
}

impl TeamTargetLocation {
    /// Formats the callout text matching `Team_GetLocationMsg` (`g_team.c`).
    ///
    /// When `count != 0`, clamps `count` into `0..=7` and prefixes `^<count>` with
    /// trailing `^7` (`S_COLOR_WHITE`). When `count == 0`, returns `message` verbatim.
    #[must_use]
    pub fn formatted_message(&self) -> String {
        if self.count == 0 {
            self.message.clone()
        } else {
            let color = self.count.clamp(0, 7);
            format!("^{color}{}^7", self.message)
        }
    }
}

fn squared_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

/// `Team_GetLocation`: finds the nearest `target_location` to `origin` within
/// [`TEAM_LOCATION_MAX_DIST_SQ`].
#[must_use]
pub fn team_get_location(
    origin: [f32; 3],
    locations: &[TeamTargetLocation],
) -> Option<&TeamTargetLocation> {
    let mut best: Option<&TeamTargetLocation> = None;
    let mut best_len = TEAM_LOCATION_MAX_DIST_SQ;

    for loc in locations {
        let len = squared_distance(origin, loc.origin);
        if len <= best_len {
            best_len = len;
            best = Some(loc);
        }
    }

    best
}

/// PVS-filtered variant of [`team_get_location`] matching `Team_GetLocation` with
/// `trap_InPVS(origin, eloc->r.currentOrigin)` enabled against a real [`ClipMap`].
#[must_use]
pub fn team_get_location_in_pvs<'a>(
    origin: [f32; 3],
    locations: &'a [TeamTargetLocation],
    map: &ClipMap,
) -> Option<&'a TeamTargetLocation> {
    let mut best: Option<&'a TeamTargetLocation> = None;
    let mut best_len = TEAM_LOCATION_MAX_DIST_SQ;

    for loc in locations {
        let len = squared_distance(origin, loc.origin);
        if len > best_len || len.is_nan() {
            continue;
        }
        if !in_pvs(map, origin, loc.origin) {
            continue;
        }
        best_len = len;
        best = Some(loc);
    }

    best
}

/// `Team_GetLocationMsg`: resolves the nearest location to `origin` and formats its
/// color-escaped callout string.
#[must_use]
pub fn team_get_location_msg(origin: [f32; 3], locations: &[TeamTargetLocation]) -> Option<String> {
    team_get_location(origin, locations).map(TeamTargetLocation::formatted_message)
}

// ---------------------------------------------------------------------------
// CTF map entity extraction & spawn point selection (`SelectCTFSpawnPoint`)
// ---------------------------------------------------------------------------

/// Distinguishes match-start team spawns (`TEAM_BEGIN`) from mid-game respawns (`TEAM_ACTIVE`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CtfSpawnKind {
    /// Initial spawn pad (`team_CTF_redplayer` / `team_CTF_blueplayer`).
    #[default]
    InitialPlayer,
    /// Mid-game respawn pad (`team_CTF_redspawn` / `team_CTF_bluespawn`).
    Respawn,
}

/// Parsed CTF spawn pad from a BSP entity lump.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CtfSpawnPoint {
    /// Owning team (`Team::Red` or `Team::Blue`).
    pub team: Team,
    /// Initial match-start spawn vs. mid-game respawn.
    pub kind: CtfSpawnKind,
    /// Spawn pad origin.
    pub origin: [f32; 3],
    /// Spawn facing angles (`[pitch, yaw, roll]`).
    pub angles: [f32; 3],
}

/// CTF-specific entities extracted from parsed BSP [`SpawnVars`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CtfMapEntities {
    /// Origin of `team_CTF_redflag`, if present in the map.
    pub red_flag_origin: Option<[f32; 3]>,
    /// Origin of `team_CTF_blueflag`, if present in the map.
    pub blue_flag_origin: Option<[f32; 3]>,
    /// `team_CTF_redplayer` initial spawn pads.
    pub red_players: Vec<CtfSpawnPoint>,
    /// `team_CTF_blueplayer` initial spawn pads.
    pub blue_players: Vec<CtfSpawnPoint>,
    /// `team_CTF_redspawn` mid-game respawn pads.
    pub red_spawns: Vec<CtfSpawnPoint>,
    /// `team_CTF_bluespawn` mid-game respawn pads.
    pub blue_spawns: Vec<CtfSpawnPoint>,
    /// `target_location` callout markers.
    pub locations: Vec<TeamTargetLocation>,
}

fn parse_spawn_angles(vars: &SpawnVars) -> [f32; 3] {
    let (angles, has_angles) = spawn_vector(vars, "angles", "0 0 0");
    if has_angles {
        return angles;
    }
    let (yaw, has_angle) = spawn_float(vars, "angle", "0");
    if has_angle { [0.0, yaw, 0.0] } else { [0.0; 3] }
}

/// Extracts CTF flags, team spawn points, and `target_location` callouts from
/// parsed BSP entity spawn variables (`g_spawn::parse_entity_lump`).
#[must_use]
pub fn extract_ctf_map_entities(entities: &[SpawnVars]) -> CtfMapEntities {
    let mut out = CtfMapEntities::default();

    for vars in entities {
        let (classname, present) = spawn_string(vars, "classname", "");
        if !present {
            continue;
        }
        let (origin, _) = spawn_vector(vars, "origin", "0 0 0");
        match classname {
            "team_CTF_redflag" => {
                out.red_flag_origin = Some(origin);
            }
            "team_CTF_blueflag" => {
                out.blue_flag_origin = Some(origin);
            }
            "team_CTF_redplayer" => {
                out.red_players.push(CtfSpawnPoint {
                    team: Team::Red,
                    kind: CtfSpawnKind::InitialPlayer,
                    origin,
                    angles: parse_spawn_angles(vars),
                });
            }
            "team_CTF_blueplayer" => {
                out.blue_players.push(CtfSpawnPoint {
                    team: Team::Blue,
                    kind: CtfSpawnKind::InitialPlayer,
                    origin,
                    angles: parse_spawn_angles(vars),
                });
            }
            "team_CTF_redspawn" => {
                out.red_spawns.push(CtfSpawnPoint {
                    team: Team::Red,
                    kind: CtfSpawnKind::Respawn,
                    origin,
                    angles: parse_spawn_angles(vars),
                });
            }
            "team_CTF_bluespawn" => {
                out.blue_spawns.push(CtfSpawnPoint {
                    team: Team::Blue,
                    kind: CtfSpawnKind::Respawn,
                    origin,
                    angles: parse_spawn_angles(vars),
                });
            }
            "target_location" => {
                let (message, _) = spawn_string(vars, "message", "");
                let (count, _) = spawn_int(vars, "count", "0");
                out.locations.push(TeamTargetLocation {
                    origin,
                    message: message.to_owned(),
                    count,
                });
            }
            _ => {}
        }
    }

    out
}

/// `SelectRandomTeamSpawnPoint` + `SelectCTFSpawnPoint`: chooses a matching spawn
/// pad (capped at [`MAX_TEAM_SPAWN_POINTS`]) using `prng_seed` and returns
/// `(spawn_origin, angles)` with `origin[2]` raised by [`CTF_SPAWN_Z_OFFSET`].
pub fn select_ctf_spawn_point(
    spawns: &[CtfSpawnPoint],
    team: Team,
    kind: CtfSpawnKind,
    prng_seed: &mut i32,
) -> Option<([f32; 3], [f32; 3])> {
    if !team.is_playing_team() {
        return None;
    }
    let candidates: Vec<&CtfSpawnPoint> = spawns
        .iter()
        .filter(|spot| spot.team == team && spot.kind == kind)
        .take(MAX_TEAM_SPAWN_POINTS)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let r = q_rand(prng_seed).unsigned_abs();
    let idx = usize::try_from(r).unwrap_or(0) % candidates.len();
    let spot = candidates.get(idx)?;
    let mut origin = spot.origin;
    origin[2] += CTF_SPAWN_Z_OFFSET;
    Some((origin, spot.angles))
}

// ---------------------------------------------------------------------------
// Frag bonuses (`Team_FragBonuses`, `Team_CheckHurtCarrier`)
// ---------------------------------------------------------------------------

/// Which `last_hurt_carrier` state must be cleared after a frag bonus resolves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ClearHurtCarrier {
    /// Leave all `last_hurt_carrier` timestamps unchanged.
    #[default]
    None,
    /// Clear `last_hurt_carrier` on the fragged target (`CarrierDangerProtect`).
    TargetOnly,
    /// Clear `last_hurt_carrier` on every player on the attacker's team (`FragCarrier`).
    AttackerTeam,
}

/// Exclusive CTF frag bonus category in `Team_FragBonuses` priority order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FragBonusKind {
    /// No CTF bonus applies.
    #[default]
    None,
    /// Attacker fragged the enemy flag carrier (`CTF_FRAG_CARRIER_BONUS`).
    FragCarrier,
    /// Attacker fragged someone who recently hurt the friendly flag carrier
    /// (`CTF_CARRIER_DANGER_PROTECT_BONUS`).
    CarrierDangerProtect,
    /// Attacker fragged an enemy near the attacker's base flag (`CTF_FLAG_DEFENSE_BONUS`).
    FlagDefense,
    /// Attacker fragged an enemy near the attacker's friendly flag carrier
    /// (`CTF_CARRIER_PROTECT_BONUS`).
    CarrierProtect,
}

/// Result of [`team_frag_bonuses`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FragBonusOutcome {
    /// Highest-priority bonus that applied (or [`FragBonusKind::None`]).
    pub kind: FragBonusKind,
    /// Bonus score points to add to the attacker.
    pub score_bonus: i32,
    /// `EF_AWARD_*` flag to apply to the attacker (`EF_AWARD_DEFEND` or `0`).
    pub award_eflag: i32,
    /// Scope of `last_hurt_carrier` timestamps to clear.
    pub clear_hurt_carrier: ClearHurtCarrier,
}

impl FragBonusOutcome {
    /// Returns `true` when this frag awards a defense medal (`PERS_DEFEND_COUNT++`
    /// and `EF_AWARD_DEFEND`).
    #[must_use]
    pub const fn awards_defend_medal(&self) -> bool {
        self.award_eflag == EF_AWARD_DEFEND
    }
}

/// Input snapshot describing a CTF frag for [`team_frag_bonuses`].
#[derive(Clone, Debug, PartialEq)]
pub struct FragBonusContext {
    /// Client/entity slot of the attacker.
    pub attacker_id: i32,
    /// Team of the attacker.
    pub attacker_team: Team,
    /// World origin of the attacker.
    pub attacker_origin: [f32; 3],
    /// Whether the attacker is currently carrying the enemy flag.
    pub attacker_carrying_enemy_flag: FlagCarryState,
    /// Client/entity slot of the fragged target.
    pub target_id: i32,
    /// Team of the fragged target.
    pub target_team: Team,
    /// World origin of the fragged target.
    pub target_origin: [f32; 3],
    /// Whether the fragged target was carrying the attacker's flag.
    pub target_carrying_enemy_flag: FlagCarryState,
    /// Server time (ms) when `target` last damaged the attacker's flag carrier, if any.
    pub target_last_hurt_carrier_ms: Option<i32>,
    /// Home base origin of the attacker's own flag (`team_CTF_redflag` / `team_CTF_blueflag`).
    pub own_flag_origin: Option<[f32; 3]>,
    /// World origin of a friendly teammate carrying the enemy flag (`None` if no
    /// teammate carries the flag or if the attacker is the carrier).
    pub friendly_carrier_origin: Option<[f32; 3]>,
    /// Current server time in milliseconds (`level.time`).
    pub now_ms: i32,
}

fn within_protect_radius(
    defended_origin: [f32; 3],
    target_origin: [f32; 3],
    attacker_origin: [f32; 3],
    radius: f32,
    clip_map: Option<&ClipMap>,
) -> bool {
    let target_dist = vector_length(&vector_subtract(&target_origin, &defended_origin));
    if target_dist < radius
        && clip_map.is_none_or(|map| in_pvs(map, defended_origin, target_origin))
    {
        return true;
    }

    let attacker_dist = vector_length(&vector_subtract(&attacker_origin, &defended_origin));
    attacker_dist < radius
        && clip_map.is_none_or(|map| in_pvs(map, defended_origin, attacker_origin))
}

/// `Team_FragBonuses`: evaluates CTF frag bonuses in strict C priority order:
/// 1. Fragging the enemy flag carrier (`+2`, no defend medal, clears attacker team's hurt timers)
/// 2. Carrier danger protect (`+2`, defend medal, clears target's hurt timer)
/// 3. Base flag defense within [`CTF_TARGET_PROTECT_RADIUS`] (`+1`, defend medal)
/// 4. Friendly carrier area protect within [`CTF_ATTACKER_PROTECT_RADIUS`] (`+1`, defend medal)
///
/// Bonuses are mutually exclusive — at most one applies. When `clip_map` is `Some`,
/// line-of-visibility is also gated by [`in_pvs`] matching `trap_InPVS`.
#[must_use]
pub fn team_frag_bonuses(ctx: &FragBonusContext, clip_map: Option<&ClipMap>) -> FragBonusOutcome {
    // No bonus for self-frags, teamkills, or non-playing teams.
    if ctx.attacker_id == ctx.target_id
        || !ctx.attacker_team.is_playing_team()
        || !ctx.target_team.is_playing_team()
        || ctx.attacker_team == ctx.target_team
    {
        return FragBonusOutcome::default();
    }

    // Priority 1: attacker fragged the enemy flag carrier.
    if ctx.target_carrying_enemy_flag == FlagCarryState::CarryingEnemyFlag {
        return FragBonusOutcome {
            kind: FragBonusKind::FragCarrier,
            score_bonus: CTF_FRAG_CARRIER_BONUS,
            award_eflag: 0,
            clear_hurt_carrier: ClearHurtCarrier::AttackerTeam,
        };
    }

    // Priority 2: target recently hurt attacker's flag carrier (and attacker is not the carrier).
    if let Some(hurt_time) = ctx.target_last_hurt_carrier_ms
        && ctx.now_ms >= hurt_time
        && ctx.now_ms.saturating_sub(hurt_time) < CTF_CARRIER_DANGER_PROTECT_TIMEOUT
        && ctx.attacker_carrying_enemy_flag == FlagCarryState::NotCarrying
    {
        return FragBonusOutcome {
            kind: FragBonusKind::CarrierDangerProtect,
            score_bonus: CTF_CARRIER_DANGER_PROTECT_BONUS,
            award_eflag: EF_AWARD_DEFEND,
            clear_hurt_carrier: ClearHurtCarrier::TargetOnly,
        };
    }

    // Priority 3: defending attacker's own base flag within 1000u (+ PVS).
    if let Some(flag_origin) = ctx.own_flag_origin
        && within_protect_radius(
            flag_origin,
            ctx.target_origin,
            ctx.attacker_origin,
            CTF_TARGET_PROTECT_RADIUS,
            clip_map,
        )
    {
        return FragBonusOutcome {
            kind: FragBonusKind::FlagDefense,
            score_bonus: CTF_FLAG_DEFENSE_BONUS,
            award_eflag: EF_AWARD_DEFEND,
            clear_hurt_carrier: ClearHurtCarrier::None,
        };
    }

    // Priority 4: defending attacker's friendly flag carrier within 1000u (+ PVS).
    if ctx.attacker_carrying_enemy_flag == FlagCarryState::NotCarrying
        && let Some(carrier_origin) = ctx.friendly_carrier_origin
        && within_protect_radius(
            carrier_origin,
            ctx.target_origin,
            ctx.attacker_origin,
            CTF_ATTACKER_PROTECT_RADIUS,
            clip_map,
        )
    {
        return FragBonusOutcome {
            kind: FragBonusKind::CarrierProtect,
            score_bonus: CTF_CARRIER_PROTECT_BONUS,
            award_eflag: EF_AWARD_DEFEND,
            clear_hurt_carrier: ClearHurtCarrier::None,
        };
    }

    FragBonusOutcome::default()
}

/// `Team_CheckHurtCarrier`: returns `Some(now_ms)` when `attacker_team` damaged an
/// opposing flag carrier so the caller can stamp `attacker.last_hurt_carrier`.
#[must_use]
pub const fn team_check_hurt_carrier(
    attacker_team: Team,
    target_team: Team,
    target_carrying_enemy_flag: FlagCarryState,
    now_ms: i32,
) -> Option<i32> {
    if !attacker_team.is_playing_team()
        || !target_team.is_playing_team()
        || attacker_team.to_i32() == target_team.to_i32()
    {
        return None;
    }
    match target_carrying_enemy_flag {
        FlagCarryState::CarryingEnemyFlag => Some(now_ms),
        FlagCarryState::NotCarrying => None,
    }
}

// ---------------------------------------------------------------------------
// Team balancing (`PickTeam` in `code/game/g_client.c`)
// ---------------------------------------------------------------------------

/// `PickTeam`: selects the team for a joining player by balancing player counts
/// first and breaking ties by lower team score (exact tie defaults to [`Team::Blue`],
/// matching ioquake3 `code/game/g_client.c`).
#[must_use]
pub const fn pick_team(
    red_count: usize,
    blue_count: usize,
    red_score: i32,
    blue_score: i32,
) -> Team {
    if blue_count > red_count {
        return Team::Red;
    }
    if red_count > blue_count {
        return Team::Blue;
    }
    if blue_score > red_score {
        return Team::Red;
    }
    Team::Blue
}

// ---------------------------------------------------------------------------
// Team overlay & per-player team stats (`playerTeamState_t`, `TeamplayInfoMessage`)
// ---------------------------------------------------------------------------

/// Per-client teamplay statistics (`playerTeamState_t` in `g_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerTeamState {
    /// Current `CS_LOCATIONS` index (0 = unknown).
    pub location: i32,
    /// Total flag captures.
    pub captures: i32,
    /// Base flag defense frags.
    pub base_defense: i32,
    /// Flag carrier defense frags.
    pub carrier_defense: i32,
    /// Friendly flag recoveries.
    pub flag_recovery: i32,
    /// Enemy flag carrier frags.
    pub frag_carrier: i32,
    /// Capture assists.
    pub assists: i32,
    /// Timestamp (ms) when this player last hurt the opposing flag carrier.
    pub last_hurt_carrier: Option<i32>,
    /// Timestamp (ms) when this player last returned their team's flag.
    pub last_returned_flag: Option<i32>,
    /// Timestamp (ms) when this player picked up the enemy flag.
    pub flag_since: Option<i32>,
    /// Timestamp (ms) when this player last fragged the enemy flag carrier.
    pub last_fragged_carrier: Option<i32>,
}

/// Teammate snapshot entry formatted by [`format_teamplay_info_message`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TeamOverlayEntry {
    /// Client slot number.
    pub client_num: i32,
    /// `CS_LOCATIONS` index.
    pub location: i32,
    /// Current health (clamped to `>= 0` on output).
    pub health: i32,
    /// Current armor (clamped to `>= 0` on output).
    pub armor: i32,
    /// Active weapon (`WP_*`).
    pub weapon: i32,
    /// Networked powerup bitmask (`s.powerups`).
    pub powerups: i32,
}

/// `TeamplayInfoMessage`: formats the `"tinfo <cnt> ..."` server command payload
/// for up to [`TEAM_MAXOVERLAY`] teammates.
#[must_use]
pub fn format_teamplay_info_message(entries: &[TeamOverlayEntry]) -> String {
    use std::fmt::Write as _;

    let max_entries = usize::try_from(TEAM_MAXOVERLAY).unwrap_or(32);
    let capped = &entries[..entries.len().min(max_entries)];
    let mut payload = String::new();
    for entry in capped {
        let health = entry.health.max(0);
        let armor = entry.armor.max(0);
        let _ = write!(
            payload,
            " {} {} {} {} {} {}",
            entry.client_num, entry.location, health, armor, entry.weapon, entry.powerups
        );
    }
    format!("tinfo {} {payload}", capped.len())
}

// ---------------------------------------------------------------------------
// Client session persistence (`code/game/g_session.c`)
// ---------------------------------------------------------------------------

/// Spectator camera/mode state (`spectatorState_t` in `g_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum SpectatorState {
    /// Active player, not spectating (`SPECTATOR_NOT = 0`).
    #[default]
    Not = 0,
    /// Free-flying spectator (`SPECTATOR_FREE = 1`).
    Free = 1,
    /// Following another client (`SPECTATOR_FOLLOW = 2`).
    Follow = 2,
    /// Viewing scoreboard (`SPECTATOR_SCOREBOARD = 3`).
    Scoreboard = 3,
}

impl SpectatorState {
    /// Converts a raw C `spectatorState_t` integer into a [`SpectatorState`].
    #[must_use]
    pub const fn from_i32(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Not),
            1 => Some(Self::Free),
            2 => Some(Self::Follow),
            3 => Some(Self::Scoreboard),
            _ => None,
        }
    }

    /// Converts this [`SpectatorState`] into its C `spectatorState_t` discriminant.
    #[must_use]
    pub const fn to_i32(self) -> i32 {
        match self {
            Self::Not => 0,
            Self::Free => 1,
            Self::Follow => 2,
            Self::Scoreboard => 3,
        }
    }
}

impl From<SpectatorState> for i32 {
    fn from(state: SpectatorState) -> Self {
        state.to_i32()
    }
}

impl TryFrom<i32> for SpectatorState {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_i32(value).ok_or(value)
    }
}

/// Error returned by [`decode_session_cvar`] when a persisted `session<N>` cvar
/// string is malformed or carries out-of-range enum discriminants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionDecodeError {
    /// Expected exactly 7 whitespace-delimited integer fields.
    FieldCount {
        /// Number of whitespace-delimited fields encountered.
        found: usize,
    },
    /// A field could not be parsed as a signed 32-bit integer.
    InvalidInteger {
        /// Field name for diagnostics.
        field: &'static str,
        /// Raw token text that failed to parse.
        value: String,
        /// Underlying integer parse error.
        source: ParseIntError,
    },
    /// `session_team` integer was outside `0..=3`.
    InvalidTeam(i32),
    /// `spectator_state` integer was outside `0..=3`.
    InvalidSpectatorState(i32),
}

impl fmt::Display for SessionDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FieldCount { found } => {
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
        }
    }
}

impl std::error::Error for SessionDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidInteger { source, .. } => Some(source),
            Self::FieldCount { .. } | Self::InvalidTeam(_) | Self::InvalidSpectatorState(_) => None,
        }
    }
}

/// Persistent per-client session state across level loads and tournament restarts
/// (`clientSession_t` in `code/game/g_local.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ClientSession {
    /// Team affiliation (`sessionTeam`).
    pub session_team: Team,
    /// Spectator queue ordering (`spectatorNum`).
    pub spectator_num: i32,
    /// Spectator mode (`spectatorState`).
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

impl ClientSession {
    /// Serializes this session to the exact space-delimited cvar format of
    /// `G_WriteClientSessionData`.
    #[must_use]
    pub fn encode_cvar(&self) -> String {
        encode_session_cvar(self)
    }

    /// Parses a persisted `session<N>` cvar string (`G_ReadSessionData`).
    ///
    /// # Errors
    ///
    /// Returns [`SessionDecodeError`] if the string does not contain 7 valid
    /// integers or if `session_team` / `spectator_state` are out of range.
    pub fn decode_cvar(raw: &str) -> Result<Self, SessionDecodeError> {
        decode_session_cvar(raw)
    }
}

/// Returns the cvar name `"session<client_num>"` used by `G_WriteClientSessionData`
/// and `G_ReadSessionData`.
#[must_use]
pub fn session_cvar_name(client_num: usize) -> String {
    format!("session{client_num}")
}

/// `G_WriteClientSessionData`: encodes `session` as the exact 7-integer
/// space-delimited string `"%i %i %i %i %i %i %i"`.
#[must_use]
pub fn encode_session_cvar(session: &ClientSession) -> String {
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

fn parse_session_i32(token: &str, field: &'static str) -> Result<i32, SessionDecodeError> {
    token
        .parse::<i32>()
        .map_err(|source| SessionDecodeError::InvalidInteger {
            field,
            value: token.to_owned(),
            source,
        })
}

/// `G_ReadSessionData`: decodes the 7-integer space-delimited cvar format written
/// by [`encode_session_cvar`].
///
/// # Errors
///
/// Returns [`SessionDecodeError`] when the input does not have 7 whitespace-separated
/// tokens, when any token fails to parse as `i32`, or when `session_team` or
/// `spectator_state` is outside its valid discriminant range.
pub fn decode_session_cvar(raw: &str) -> Result<ClientSession, SessionDecodeError> {
    let parts: Vec<&str> = raw.split_ascii_whitespace().collect();
    if parts.len() != 7 {
        return Err(SessionDecodeError::FieldCount { found: parts.len() });
    }

    let raw_team = parse_session_i32(parts[0], "session_team")?;
    let session_team = Team::from_i32(raw_team).ok_or(SessionDecodeError::InvalidTeam(raw_team))?;

    let spectator_num = parse_session_i32(parts[1], "spectator_num")?;

    let raw_spec_state = parse_session_i32(parts[2], "spectator_state")?;
    let spectator_state = SpectatorState::from_i32(raw_spec_state)
        .ok_or(SessionDecodeError::InvalidSpectatorState(raw_spec_state))?;

    let spectator_client = parse_session_i32(parts[3], "spectator_client")?;
    let wins = parse_session_i32(parts[4], "wins")?;
    let losses = parse_session_i32(parts[5], "losses")?;
    let raw_leader = parse_session_i32(parts[6], "team_leader")?;

    Ok(ClientSession {
        session_team,
        spectator_num,
        spectator_state,
        spectator_client,
        wins,
        losses,
        team_leader: raw_leader != 0,
    })
}

/// `G_InitWorldSession`: returns `true` if the persisted `"session"` gametype cvar
/// differs from `current_gametype`, meaning old client sessions should be cleared.
#[must_use]
pub fn should_clear_world_session(saved_gametype_cvar: &str, current_gametype: i32) -> bool {
    let saved = saved_gametype_cvar.trim().parse::<i32>().unwrap_or(0);
    saved != current_gametype
}

/// Whether `g_teamAutoJoin` is enabled when initializing a new client session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamAutoJoin {
    /// Spawn new players into team games as spectators unless a preference is given.
    #[default]
    Disabled,
    /// Automatically place new players onto a team via [`pick_team`].
    Enabled,
}

/// Inputs to [`init_session_data`] (`G_InitSessionData`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitSessionParams<'a> {
    /// Active `g_gametype` (`GT_*`).
    pub gametype: i32,
    /// Optional team preference (`"r"`, `"red"`, `"b"`, `"blue"`, `"s"`, etc.).
    pub team_pref: &'a str,
    /// Whether `g_teamAutoJoin` is enabled.
    pub auto_join: TeamAutoJoin,
    /// Maximum playing clients (`g_maxGameClients`; `<= 0` means unlimited).
    pub max_game_clients: usize,
    /// Current count of non-spectator clients (`level.numNonSpectatorClients`).
    pub num_non_spectator_clients: usize,
    /// Current red team player count (used when auto-joining a team game).
    pub red_count: usize,
    /// Current blue team player count (used when auto-joining a team game).
    pub blue_count: usize,
    /// Current red team score (tie-breaker for [`pick_team`]).
    pub red_score: i32,
    /// Current blue team score (tie-breaker for [`pick_team`]).
    pub blue_score: i32,
}

/// `G_InitSessionData`: computes initial [`ClientSession`] team and spectator state
/// for a first-time client connection.
#[must_use]
pub fn init_session_data(params: &InitSessionParams<'_>) -> ClientSession {
    let mut sess = ClientSession {
        spectator_state: SpectatorState::Free,
        ..ClientSession::default()
    };

    if params.gametype >= GT_TEAM {
        sess.session_team = Team::Spectator;
        if !params.team_pref.is_empty() || params.auto_join == TeamAutoJoin::Enabled {
            let pref = params.team_pref.trim();
            sess.session_team =
                if pref.eq_ignore_ascii_case("r") || pref.eq_ignore_ascii_case("red") {
                    Team::Red
                } else if pref.eq_ignore_ascii_case("b") || pref.eq_ignore_ascii_case("blue") {
                    Team::Blue
                } else if pref.eq_ignore_ascii_case("s") || pref.eq_ignore_ascii_case("spectator") {
                    Team::Spectator
                } else {
                    pick_team(
                        params.red_count,
                        params.blue_count,
                        params.red_score,
                        params.blue_score,
                    )
                };
            if sess.session_team != Team::Spectator {
                sess.spectator_state = SpectatorState::Not;
            }
        }
    } else if params.team_pref.starts_with('s') {
        sess.session_team = Team::Spectator;
    } else if params.gametype == GT_TOURNAMENT {
        sess.session_team = if params.num_non_spectator_clients >= 2 {
            Team::Spectator
        } else {
            Team::Free
        };
    } else if params.max_game_clients > 0
        && params.num_non_spectator_clients >= params.max_game_clients
    {
        sess.session_team = Team::Spectator;
    } else {
        sess.session_team = Team::Free;
    }

    sess
}
