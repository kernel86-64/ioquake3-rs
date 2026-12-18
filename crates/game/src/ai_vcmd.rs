//! Bot voice chat command interpreter and match rankings/accuracy tracker
//! (`code/game/ai_vcmd.c`, `code/game/g_rankings.c`, `ui/menudef.h`).
//!
//! This module provides two cohesive subsystems ported from Quake III Arena:
//!
//! 1. **Bot voice command interpreter** ([`VoiceChatId`], [`VoiceGoalIntent`],
//!    [`BotVoiceResponse`], [`handle_bot_voice_command`], and
//!    [`parse_voice_chat_command`]): parses Q3A `VOICECHAT_*` identifiers
//!    case-insensitively and maps team directives to bot long-term goal intents,
//!    acknowledgement replies, and leadership announcements.
//! 2. **Match rankings, per-weapon accuracy, and rating tracker**
//!    ([`WeaponStats`], [`PlayerMatchStats`], [`MatchRankings`], and
//!    [`compute_rating_deltas`]): tracks up to 64 client stat slots across
//!    `WP_NONE..WP_BFG`, computes accuracy, K/D, efficiency, favorite weapon,
//!    sorted match standings, and zero-sum multiplayer ELO rating deltas.

use std::cmp::Ordering;
use std::fmt;

use crate::bg_public::{
    EF_AWARD_EXCELLENT, EF_AWARD_GAUNTLET, EF_AWARD_IMPRESSIVE, WP_GAUNTLET, WP_NONE,
};
use crate::g_team::{
    CTF_CAPTURE_BONUS, CTF_FRAG_CARRIER_BONUS, CTF_RECOVERY_BONUS, CTF_RETURN_FLAG_ASSIST_BONUS,
};

// ---------------------------------------------------------------------------
// Voice Chat Command Interpreter (`code/game/ai_vcmd.c`, `ui/menudef.h`)
// ---------------------------------------------------------------------------

/// Standard Quake III Arena / ioquake3 voice chat command identifiers
/// (`VOICECHAT_*` in `ui/menudef.h` and `code/game/ai_vcmd.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoiceChatId {
    /// Order a teammate to capture the enemy flag (`VOICECHAT_GETFLAG`).
    GetFlag,
    /// Order a teammate to go on offense (`VOICECHAT_OFFENSE`).
    Offense,
    /// Order a teammate to defend the base (`VOICECHAT_DEFEND`).
    Defend,
    /// Order a teammate to defend the friendly flag (`VOICECHAT_DEFENDFLAG`).
    DefendFlag,
    /// Order a teammate to patrol/roam (`VOICECHAT_PATROL`).
    Patrol,
    /// Order a teammate to camp near the sender (`VOICECHAT_CAMP`).
    Camp,
    /// Order a teammate to accompany the sender (`VOICECHAT_FOLLOWME`).
    FollowMe,
    /// Order a teammate to escort the friendly flag carrier (`VOICECHAT_FOLLOWFLAGCARRIER`).
    FollowFlagCarrier,
    /// Order a teammate to recover the friendly flag (`VOICECHAT_RETURNFLAG`).
    ReturnFlag,
    /// Announce that the sender is taking team leadership (`VOICECHAT_STARTLEADER`).
    StartLeader,
    /// Announce that the sender is resigning team leadership (`VOICECHAT_STOPLEADER`).
    StopLeader,
    /// Ask which teammate is currently leading the team (`VOICECHAT_WHOISLEADER`).
    WhoIsLeader,
    /// Express a preference for playing defense (`VOICECHAT_WANTONDEFENSE`).
    WantOnDefense,
    /// Express a preference for playing offense (`VOICECHAT_WANTONOFFENSE`).
    WantOnOffense,
    /// Status acknowledgement: going for the enemy flag (`VOICECHAT_ONGETFLAG`).
    OnGetFlag,
    /// Status acknowledgement: defending the base (`VOICECHAT_ONDEFENSE`).
    OnDefense,
    /// Status acknowledgement: patrolling/roaming (`VOICECHAT_ONPATROL`).
    OnPatrol,
    /// Status acknowledgement: camping a location (`VOICECHAT_ONCAMPING` = `"oncamp"`).
    OnCamp,
    /// Status acknowledgement: accompanying a teammate (`VOICECHAT_ONFOLLOW`).
    OnFollow,
    /// Status acknowledgement: returning the friendly flag (`VOICECHAT_ONRETURNFLAG`).
    OnReturnFlag,
    /// Status acknowledgement: arrived in camp position (`VOICECHAT_INPOSITION`).
    InPosition,
    /// Preference/callout indicating intent to hunt an enemy (`"wanttokill"`).
    WantToKill,
    /// Post-frag insult voice taunt (`VOICECHAT_KILLINSULT`).
    KillInsult,
    /// General voice taunt (`VOICECHAT_TAUNT`).
    Taunt,
    /// Praise directed at a teammate (`VOICECHAT_PRAISE`).
    Praise,
    /// Affirmative response (`VOICECHAT_YES`).
    Yes,
    /// Negative response (`VOICECHAT_NO`).
    No,
}

impl VoiceChatId {
    /// Complete ordered list of all [`VoiceChatId`] variants.
    pub const ALL: [Self; 27] = [
        Self::GetFlag,
        Self::Offense,
        Self::Defend,
        Self::DefendFlag,
        Self::Patrol,
        Self::Camp,
        Self::FollowMe,
        Self::FollowFlagCarrier,
        Self::ReturnFlag,
        Self::StartLeader,
        Self::StopLeader,
        Self::WhoIsLeader,
        Self::WantOnDefense,
        Self::WantOnOffense,
        Self::OnGetFlag,
        Self::OnDefense,
        Self::OnPatrol,
        Self::OnCamp,
        Self::OnFollow,
        Self::OnReturnFlag,
        Self::InPosition,
        Self::WantToKill,
        Self::KillInsult,
        Self::Taunt,
        Self::Praise,
        Self::Yes,
        Self::No,
    ];

    /// Parses a Q3A `VOICECHAT_*` token case-insensitively (`Q_stricmp` parity).
    ///
    /// Returns `None` when `token` does not match any known voice chat identifier.
    ///
    /// # Examples
    ///
    /// ```
    /// use ioq3_game::ai_vcmd::VoiceChatId;
    ///
    /// assert_eq!(VoiceChatId::from_token("getflag"), Some(VoiceChatId::GetFlag));
    /// assert_eq!(VoiceChatId::from_token("WhoIsLeader"), Some(VoiceChatId::WhoIsLeader));
    /// assert_eq!(VoiceChatId::from_token("unknown_cmd"), None);
    /// ```
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|candidate| token.eq_ignore_ascii_case(candidate.as_token()))
    }

    /// Returns the canonical lowercase Q3A `VOICECHAT_*` wire token for this command.
    pub const fn as_token(self) -> &'static str {
        match self {
            Self::GetFlag => "getflag",
            Self::Offense => "offense",
            Self::Defend => "defend",
            Self::DefendFlag => "defendflag",
            Self::Patrol => "patrol",
            Self::Camp => "camp",
            Self::FollowMe => "followme",
            Self::FollowFlagCarrier => "followflagcarrier",
            Self::ReturnFlag => "returnflag",
            Self::StartLeader => "startleader",
            Self::StopLeader => "stopleader",
            Self::WhoIsLeader => "whoisleader",
            Self::WantOnDefense => "wantondefense",
            Self::WantOnOffense => "wantonoffense",
            Self::OnGetFlag => "ongetflag",
            Self::OnDefense => "ondefense",
            Self::OnPatrol => "onpatrol",
            Self::OnCamp => "oncamp",
            Self::OnFollow => "onfollow",
            Self::OnReturnFlag => "onreturnflag",
            Self::InPosition => "inposition",
            Self::WantToKill => "wanttokill",
            Self::KillInsult => "kill_insult",
            Self::Taunt => "taunt",
            Self::Praise => "praise",
            Self::Yes => "yes",
            Self::No => "no",
        }
    }
}

impl fmt::Display for VoiceChatId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_token())
    }
}

/// Goal transition emitted by [`handle_bot_voice_command`] (`bs->ltgtype` / `bs->teamleader`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VoiceGoalIntent {
    /// Leave the bot's current long-term goal and leader unchanged.
    #[default]
    Unchanged,
    /// Acquire the enemy flag (`LTG_GETFLAG`).
    GetFlag,
    /// Defend the friendly base / flag area (`LTG_DEFENDKEYAREA`).
    DefendBase,
    /// Accompany the specified client (`LTG_TEAMACCOMPANY`).
    Follow(usize),
    /// Accompany the friendly flag carrier (`BotVoiceChat_FollowFlagCarrier`).
    FollowCarrier,
    /// Retrieve the dropped or stolen friendly flag (`LTG_RETURNFLAG`).
    ReturnFlag,
    /// Clear ordered tasks and roam/patrol (`BotVoiceChat_Patrol`).
    Patrol,
    /// Hold position near the specified client (`LTG_CAMPORDER`).
    CampAt(usize),
    /// Record the specified client as the team leader (`BotVoiceChat_StartLeader`).
    SetLeader(usize),
    /// Clear the current team leader (`BotVoiceChat_StopLeader`).
    ClearLeader,
}

/// Action returned by [`handle_bot_voice_command`] after evaluating a team voice command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BotVoiceResponse {
    /// Requested change to the bot's long-term goal or leader assignment.
    pub new_goal_tag: VoiceGoalIntent,
    /// Optional voice chat token the bot should broadcast in acknowledgement.
    pub reply_voice: Option<VoiceChatId>,
    /// Client slot announced when the bot confirms itself as team leader.
    pub announce_leader: Option<usize>,
}

impl BotVoiceResponse {
    /// Constructs a no-op response leaving goal, reply, and leader announcement empty.
    pub const fn unchanged() -> Self {
        Self {
            new_goal_tag: VoiceGoalIntent::Unchanged,
            reply_voice: None,
            announce_leader: None,
        }
    }
}

/// Evaluates a Q3A bot voice command matching the `BotVoiceChat_*` handlers in
/// `code/game/ai_vcmd.c`.
///
/// Maps tactical directives (`GetFlag`, `Offense`, `Defend`, `DefendFlag`,
/// `Patrol`, `Camp`, `FollowMe`, `FollowFlagCarrier`, `ReturnFlag`), leadership
/// protocol (`StartLeader`, `StopLeader`, `WhoIsLeader`), and role preferences
/// (`WantOnDefense`, `WantOnOffense`) into a [`BotVoiceResponse`].
///
/// - A self-targeted [`VoiceChatId::FollowMe`] (`sender_client == bot_client`)
///   is ignored so a bot never attempts to follow itself.
/// - [`VoiceChatId::StopLeader`] clears leadership only when
///   `current_leader == Some(sender_client)`.
/// - [`VoiceChatId::WhoIsLeader`] announces leadership only when
///   `current_leader == Some(bot_client)`.
/// - Status acknowledgements and social taunts leave the bot's goal unchanged.
pub const fn handle_bot_voice_command(
    cmd: VoiceChatId,
    sender_client: usize,
    bot_client: usize,
    current_leader: Option<usize>,
) -> BotVoiceResponse {
    match cmd {
        VoiceChatId::GetFlag | VoiceChatId::Offense => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::GetFlag,
            reply_voice: Some(VoiceChatId::OnGetFlag),
            announce_leader: None,
        },
        VoiceChatId::Defend | VoiceChatId::DefendFlag => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::DefendBase,
            reply_voice: Some(VoiceChatId::OnDefense),
            announce_leader: None,
        },
        VoiceChatId::Patrol => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::Patrol,
            reply_voice: Some(VoiceChatId::OnPatrol),
            announce_leader: None,
        },
        VoiceChatId::Camp => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::CampAt(sender_client),
            reply_voice: Some(VoiceChatId::OnCamp),
            announce_leader: None,
        },
        VoiceChatId::FollowMe => {
            if sender_client == bot_client {
                BotVoiceResponse::unchanged()
            } else {
                BotVoiceResponse {
                    new_goal_tag: VoiceGoalIntent::Follow(sender_client),
                    reply_voice: Some(VoiceChatId::OnFollow),
                    announce_leader: None,
                }
            }
        }
        VoiceChatId::FollowFlagCarrier => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::FollowCarrier,
            reply_voice: Some(VoiceChatId::OnFollow),
            announce_leader: None,
        },
        VoiceChatId::ReturnFlag => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::ReturnFlag,
            reply_voice: Some(VoiceChatId::OnReturnFlag),
            announce_leader: None,
        },
        VoiceChatId::StartLeader => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::SetLeader(sender_client),
            reply_voice: None,
            announce_leader: None,
        },
        VoiceChatId::StopLeader => match current_leader {
            Some(leader) if leader == sender_client => BotVoiceResponse {
                new_goal_tag: VoiceGoalIntent::ClearLeader,
                reply_voice: None,
                announce_leader: None,
            },
            _ => BotVoiceResponse::unchanged(),
        },
        VoiceChatId::WhoIsLeader => match current_leader {
            Some(leader) if leader == bot_client => BotVoiceResponse {
                new_goal_tag: VoiceGoalIntent::Unchanged,
                reply_voice: Some(VoiceChatId::StartLeader),
                announce_leader: Some(bot_client),
            },
            _ => BotVoiceResponse::unchanged(),
        },
        VoiceChatId::WantOnDefense | VoiceChatId::WantOnOffense => BotVoiceResponse {
            new_goal_tag: VoiceGoalIntent::Unchanged,
            reply_voice: Some(VoiceChatId::Yes),
            announce_leader: None,
        },
        VoiceChatId::OnGetFlag
        | VoiceChatId::OnDefense
        | VoiceChatId::OnPatrol
        | VoiceChatId::OnCamp
        | VoiceChatId::OnFollow
        | VoiceChatId::OnReturnFlag
        | VoiceChatId::InPosition
        | VoiceChatId::WantToKill
        | VoiceChatId::KillInsult
        | VoiceChatId::Taunt
        | VoiceChatId::Praise
        | VoiceChatId::Yes
        | VoiceChatId::No => BotVoiceResponse::unchanged(),
    }
}

/// Chat channel scope for incoming Q3A voice chat server commands
/// (`SAY_ALL`, `SAY_TEAM`, `SAY_TELL` in `code/game/ai_vcmd.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoiceChatMode {
    /// Global voice chat (`vchat` / `SAY_ALL`); ignored by bot command dispatch.
    All,
    /// Team voice chat (`vtchat` / `SAY_TEAM`).
    Team,
    /// Private voice tell (`vtell` / `SAY_TELL`).
    Tell,
}

/// Whether a Q3A voice chat command suppresses printed chat text (`voiceOnly` flag).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoiceDelivery {
    /// Play voice audio and print the corresponding text message (`voiceOnly == 0`).
    AudioAndText,
    /// Play voice audio without printing text (`voiceOnly != 0`).
    VoiceOnly,
}

/// Parsed fields from a Q3A `vtchat`/`vtell` payload (`"<voiceOnly> <clientNum> <color> <cmd>"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParsedVoiceChat {
    /// Whether the message is voice-only or includes text.
    pub delivery: VoiceDelivery,
    /// Sending client's slot index.
    pub sender_client: usize,
    /// Q3A color code integer from the wire payload.
    pub color: i32,
    /// Parsed voice chat command identifier.
    pub command: VoiceChatId,
}

/// Parses a Q3A bot voice chat payload (`BotVoiceChatCommand` in `code/game/ai_vcmd.c`).
///
/// Mirrors the C filter: messages received in [`VoiceChatMode::All`] return `None`,
/// and valid [`VoiceChatMode::Team`] / [`VoiceChatMode::Tell`] payloads with the
/// `"<voiceOnly> <clientNum> <color> <cmd>"` format yield a [`ParsedVoiceChat`].
pub fn parse_voice_chat_command(mode: VoiceChatMode, message: &str) -> Option<ParsedVoiceChat> {
    if mode == VoiceChatMode::All {
        return None;
    }

    let mut parts = message.split_ascii_whitespace();
    let voice_only_raw: i32 = parts.next()?.parse().ok()?;
    let sender_client: usize = parts.next()?.parse().ok()?;
    let color: i32 = parts.next()?.parse().ok()?;
    let cmd_token = parts.next()?;
    let command = VoiceChatId::from_token(cmd_token)?;

    let delivery = if voice_only_raw == 0 {
        VoiceDelivery::AudioAndText
    } else {
        VoiceDelivery::VoiceOnly
    };

    Some(ParsedVoiceChat {
        delivery,
        sender_client,
        color,
        command,
    })
}

// ---------------------------------------------------------------------------
// Match Rankings, Accuracy & Rating Tracker (`code/game/g_rankings.c`)
// ---------------------------------------------------------------------------

/// Number of indexed Quake III Arena weapons tracked per player (`WP_NONE..WP_BFG`).
pub const NUM_TRACKED_WEAPONS: usize = 10;

/// Maximum number of player slots managed by [`MatchRankings`] (`MAX_CLIENTS`).
pub const MAX_RANKING_CLIENTS: usize = 64;

/// Bit-exact IEEE-754 round-to-nearest-even conversion from `u32` to `f32`
/// without `as` casts.
fn u32_to_f32(value: u32) -> f32 {
    if value == 0 {
        return 0.0;
    }
    let lz = value.leading_zeros();
    let norm = value << lz;
    let exp = 158_u32 - lz;
    let sig = norm >> 8;
    let rem = norm & 0xff;
    let round_up = rem > 0x80 || (rem == 0x80 && (sig & 1) != 0);
    let bits = (exp << 23) + (sig & 0x007f_ffff) + u32::from(round_up);
    f32::from_bits(bits)
}

/// Returns `true` when `weapon` is a trackable Q3A combat weapon (`WP_GAUNTLET..=WP_BFG`).
const fn is_tracked_weapon(weapon: usize) -> bool {
    weapon > WP_NONE && weapon < NUM_TRACKED_WEAPONS
}

/// Per-weapon combat telemetry for a single player (`code/game/g_rankings.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WeaponStats {
    /// Total shots fired with this weapon.
    pub shots: u32,
    /// Total hits landed with this weapon.
    pub hits: u32,
    /// Total enemy kills scored with this weapon.
    pub kills: u32,
    /// Total deaths suffered to this weapon.
    pub deaths: u32,
}

impl WeaponStats {
    /// Computes integer hit accuracy percentage in `0..=100` (`hits * 100 / shots`).
    ///
    /// Returns `0` when no shots have been fired (`shots == 0`), and caps at `100`
    /// when multi-target hits (splash/piercing) exceed shot count.
    pub fn accuracy_percent(&self) -> u32 {
        if self.shots == 0 {
            return 0;
        }
        let pct = (u64::from(self.hits) * 100) / u64::from(self.shots);
        u32::try_from(pct.min(100)).unwrap_or(100)
    }
}

/// Complete per-client match statistics tracked by [`MatchRankings`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerMatchStats {
    /// Client slot index in `0..MAX_RANKING_CLIENTS`.
    pub client_num: usize,
    /// Display name of the client.
    pub name: String,
    /// Match scoreboard score (frags, CTF bonuses, minus suicides/team kills).
    pub score: i32,
    /// Total valid enemy eliminations.
    pub frags: u32,
    /// Total deaths suffered (including enemy kills, team kills, and suicides).
    pub deaths: u32,
    /// Total self-eliminations and environmental hazard deaths.
    pub suicides: u32,
    /// Total friendly-fire eliminations committed by this client.
    pub team_kills: u32,
    /// Total combat damage inflicted on other players.
    pub damage_given: u32,
    /// Total combat damage received.
    pub damage_taken: u32,
    /// Total CTF enemy flag captures.
    pub flag_captures: u32,
    /// Total CTF friendly flag returns.
    pub flag_returns: u32,
    /// Total CTF flag capture assists.
    pub flag_assists: u32,
    /// Total eliminations of enemy flag carriers.
    pub flag_carrier_kills: u32,
    /// Total Impressive awards (`EF_AWARD_IMPRESSIVE`).
    pub impressive: u32,
    /// Total Excellent awards (`EF_AWARD_EXCELLENT`).
    pub excellent: u32,
    /// Total Gauntlet Humiliation kills (`EF_AWARD_GAUNTLET`).
    pub gauntlet_kills: u32,
    /// Per-weapon statistics indexed by `WP_*` (`WP_NONE..WP_BFG`).
    pub weapons: [WeaponStats; NUM_TRACKED_WEAPONS],
}

impl PlayerMatchStats {
    /// Creates zeroed match statistics for `client_num` and `name`.
    pub fn new(client_num: usize, name: impl Into<String>) -> Self {
        Self {
            client_num,
            name: name.into(),
            ..Self::default()
        }
    }

    /// Computes overall hit accuracy percentage in `0..=100` across all tracked weapons.
    ///
    /// Returns `0` when the player has fired zero total shots.
    pub fn overall_accuracy_percent(&self) -> u32 {
        let total_shots: u64 = self.weapons.iter().map(|w| u64::from(w.shots)).sum();
        if total_shots == 0 {
            return 0;
        }
        let total_hits: u64 = self.weapons.iter().map(|w| u64::from(w.hits)).sum();
        let pct = (total_hits * 100) / total_shots;
        u32::try_from(pct.min(100)).unwrap_or(100)
    }

    /// Computes kill-to-death ratio (`frags / deaths`).
    ///
    /// When `deaths == 0`, returns `frags` as `f32` (never `NaN` or infinity).
    pub fn kd_ratio(&self) -> f32 {
        if self.deaths == 0 {
            u32_to_f32(self.frags)
        } else {
            u32_to_f32(self.frags) / u32_to_f32(self.deaths)
        }
    }

    /// Computes combat efficiency percentage in `0..=100` (`frags * 100 / (frags + deaths)`).
    ///
    /// Returns `0` when `frags + deaths == 0`.
    pub fn efficiency_percent(&self) -> u32 {
        let total = u64::from(self.frags) + u64::from(self.deaths);
        if total == 0 {
            return 0;
        }
        let pct = (u64::from(self.frags) * 100) / total;
        u32::try_from(pct.min(100)).unwrap_or(100)
    }

    /// Returns the index (`WP_GAUNTLET..NUM_TRACKED_WEAPONS`) of the player's
    /// most productive weapon, or `None` if no tracked weapon has any kills,
    /// hits, or shots.
    ///
    /// Ranks weapons primarily by `kills`, breaking ties by `hits`, then `shots`,
    /// and finally by lower weapon index.
    pub fn favorite_weapon(&self) -> Option<usize> {
        let mut best: Option<(usize, (u32, u32, u32))> = None;
        for (weapon, stats) in self.weapons.iter().enumerate().skip(1) {
            if stats.kills == 0 && stats.hits == 0 && stats.shots == 0 {
                continue;
            }
            let key = (stats.kills, stats.hits, stats.shots);
            match best {
                Some((_, best_key)) if key <= best_key => {}
                _ => best = Some((weapon, key)),
            }
        }
        best.map(|(weapon, _)| weapon)
    }
}

/// Classification of a player-versus-player kill passed to [`MatchRankings::record_kill`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KillKind {
    /// Standard enemy elimination (`+1` frag, `+1` score).
    #[default]
    Normal,
    /// Enemy flag-carrier elimination (`+1` frag, `+1` flag carrier kill,
    /// `+1 + CTF_FRAG_CARRIER_BONUS` score).
    FlagCarrier,
    /// Friendly-fire elimination (`+1` team kill, `-1` score, no frag).
    TeamKill,
}

/// Medal/reward category passed to [`MatchRankings::record_award`]
/// (`G_RankReward` in `code/game/g_rankings.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MatchAward {
    /// Two consecutive railgun hits (`EF_AWARD_IMPRESSIVE`).
    Impressive,
    /// Two enemy frags within two seconds (`EF_AWARD_EXCELLENT`).
    Excellent,
    /// Gauntlet humiliation kill (`EF_AWARD_GAUNTLET`).
    Gauntlet,
}

impl MatchAward {
    /// Converts a Q3A `EF_AWARD_*` entity flag constant to a [`MatchAward`].
    pub const fn from_ef_flag(flag: i32) -> Option<Self> {
        match flag {
            EF_AWARD_IMPRESSIVE => Some(Self::Impressive),
            EF_AWARD_EXCELLENT => Some(Self::Excellent),
            EF_AWARD_GAUNTLET => Some(Self::Gauntlet),
            _ => None,
        }
    }
}

/// Whether match telemetry recording is suppressed for pre-match warmup
/// (`level.warmupTime != 0` guard in `code/game/g_rankings.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MatchPhase {
    /// Pre-match warmup: stat recording calls are ignored.
    Warmup,
    /// Live match: all stat recording calls are tallied.
    #[default]
    Active,
}

/// Server-side match rankings and per-weapon accuracy tracker
/// (`code/game/g_rankings.c`).
///
/// Manages up to [`MAX_RANKING_CLIENTS`] (`64`) client stat slots, records
/// combat and CTF events, computes sorted match standings, and computes
/// pairwise ELO rating deltas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchRankings {
    slots: Vec<Option<PlayerMatchStats>>,
    phase: MatchPhase,
}

impl Default for MatchRankings {
    fn default() -> Self {
        Self::new()
    }
}

impl MatchRankings {
    /// Creates an empty match rankings tracker with [`MAX_RANKING_CLIENTS`] slots
    /// in [`MatchPhase::Active`].
    pub fn new() -> Self {
        Self {
            slots: vec![None; MAX_RANKING_CLIENTS],
            phase: MatchPhase::Active,
        }
    }

    /// Returns the current [`MatchPhase`].
    pub const fn phase(&self) -> MatchPhase {
        self.phase
    }

    /// Sets the current [`MatchPhase`] (use [`MatchPhase::Warmup`] to suppress
    /// recording during pre-match warmup, matching `code/game/g_rankings.c`).
    pub const fn set_phase(&mut self, phase: MatchPhase) {
        self.phase = phase;
    }

    /// Registers or resets a player slot in `0..MAX_RANKING_CLIENTS`.
    ///
    /// Returns `None` if `client_num >= MAX_RANKING_CLIENTS`.
    pub fn register_player(
        &mut self,
        client_num: usize,
        name: impl Into<String>,
    ) -> Option<&PlayerMatchStats> {
        let slot = self.slots.get_mut(client_num)?;
        *slot = Some(PlayerMatchStats::new(client_num, name));
        slot.as_ref()
    }

    /// Removes and returns the stats for `client_num`, if registered.
    pub fn unregister_player(&mut self, client_num: usize) -> Option<PlayerMatchStats> {
        self.slots.get_mut(client_num)?.take()
    }

    /// Returns a shared reference to `client_num`'s stats, if registered.
    pub fn player(&self, client_num: usize) -> Option<&PlayerMatchStats> {
        self.slots.get(client_num)?.as_ref()
    }

    /// Returns a mutable reference to `client_num`'s stats, if registered.
    pub fn player_mut(&mut self, client_num: usize) -> Option<&mut PlayerMatchStats> {
        self.slots.get_mut(client_num)?.as_mut()
    }

    /// Returns the number of currently registered player slots.
    pub fn active_player_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// Clears all player slots for a new match.
    pub fn reset(&mut self) {
        self.slots.fill(None);
    }

    /// Records a weapon shot fired by `client_num` (`G_RankFireWeapon`).
    ///
    /// Matches Q3A `g_rankings.c`: ignored during [`MatchPhase::Warmup`], for
    /// `WP_GAUNTLET` (which counts shots only on actual hit in [`Self::record_hit`]),
    /// and for out-of-range client/weapon indices or `WP_NONE`.
    pub fn record_shot(&mut self, client_num: usize, weapon: usize) {
        if self.phase == MatchPhase::Warmup || weapon == WP_GAUNTLET || !is_tracked_weapon(weapon) {
            return;
        }
        if let Some(stats) = self.player_mut(client_num)
            && let Some(wp) = stats.weapons.get_mut(weapon)
        {
            wp.shots = wp.shots.saturating_add(1);
        }
    }

    /// Records a weapon hit landed by `client_num` (`G_RankDamage` hit tracking).
    ///
    /// For `WP_GAUNTLET`, also increments `shots` to match Q3A's
    /// `QGR_KEY_SHOT_FIRED_GAUNTLET` rule (the gauntlet only counts a shot on hit).
    pub fn record_hit(&mut self, client_num: usize, weapon: usize) {
        if self.phase == MatchPhase::Warmup || !is_tracked_weapon(weapon) {
            return;
        }
        if let Some(stats) = self.player_mut(client_num)
            && let Some(wp) = stats.weapons.get_mut(weapon)
        {
            wp.hits = wp.hits.saturating_add(1);
            if weapon == WP_GAUNTLET {
                wp.shots = wp.shots.saturating_add(1);
            }
        }
    }

    /// Records a kill by `attacker` on `victim` using `weapon` (`G_RankPlayerDie`).
    ///
    /// If `attacker == victim`, delegates to [`Self::record_suicide`].
    /// Otherwise increments victim deaths (and per-weapon deaths) and credits
    /// `attacker` according to `kind`:
    ///
    /// - [`KillKind::Normal`]: `+1` frag, `+1` score, `+1` weapon kill (and
    ///   `+1` gauntlet kill when `weapon == WP_GAUNTLET`).
    /// - [`KillKind::FlagCarrier`]: same as `Normal`, plus `+1` `flag_carrier_kills`
    ///   and `+CTF_FRAG_CARRIER_BONUS` score.
    /// - [`KillKind::TeamKill`]: `+1` `team_kills`, `-1` score, no frag credit.
    pub fn record_kill(&mut self, attacker: usize, victim: usize, weapon: usize, kind: KillKind) {
        if self.phase == MatchPhase::Warmup {
            return;
        }
        if attacker == victim {
            self.record_suicide(victim, weapon);
            return;
        }

        if let Some(victim_stats) = self.player_mut(victim) {
            victim_stats.deaths = victim_stats.deaths.saturating_add(1);
            if is_tracked_weapon(weapon)
                && let Some(wp) = victim_stats.weapons.get_mut(weapon)
            {
                wp.deaths = wp.deaths.saturating_add(1);
            }
        }

        if let Some(attacker_stats) = self.player_mut(attacker) {
            match kind {
                KillKind::Normal | KillKind::FlagCarrier => {
                    attacker_stats.frags = attacker_stats.frags.saturating_add(1);
                    let score_gain = if kind == KillKind::FlagCarrier {
                        attacker_stats.flag_carrier_kills =
                            attacker_stats.flag_carrier_kills.saturating_add(1);
                        1 + CTF_FRAG_CARRIER_BONUS
                    } else {
                        1
                    };
                    attacker_stats.score = attacker_stats.score.saturating_add(score_gain);
                    if is_tracked_weapon(weapon)
                        && let Some(wp) = attacker_stats.weapons.get_mut(weapon)
                    {
                        wp.kills = wp.kills.saturating_add(1);
                    }
                    if weapon == WP_GAUNTLET {
                        attacker_stats.gauntlet_kills =
                            attacker_stats.gauntlet_kills.saturating_add(1);
                    }
                }
                KillKind::TeamKill => {
                    attacker_stats.team_kills = attacker_stats.team_kills.saturating_add(1);
                    attacker_stats.score = attacker_stats.score.saturating_sub(1);
                }
            }
        }
    }

    /// Records a suicide or world-hazard death for `client_num` (`G_RankPlayerDie`).
    ///
    /// Increments `suicides` and `deaths`, decrements `score` by `1`, and
    /// increments per-weapon `deaths` if `weapon` is a tracked weapon.
    pub fn record_suicide(&mut self, client_num: usize, weapon: usize) {
        if self.phase == MatchPhase::Warmup {
            return;
        }
        if let Some(stats) = self.player_mut(client_num) {
            stats.suicides = stats.suicides.saturating_add(1);
            stats.deaths = stats.deaths.saturating_add(1);
            stats.score = stats.score.saturating_sub(1);
            if is_tracked_weapon(weapon)
                && let Some(wp) = stats.weapons.get_mut(weapon)
            {
                wp.deaths = wp.deaths.saturating_add(1);
            }
        }
    }

    /// Records combat damage dealt to `victim`, optionally attributed to `attacker`
    /// (`G_RankDamage`).
    ///
    /// Self-inflicted damage (`attacker == Some(victim)`) and world damage
    /// (`attacker == None`) credit only `damage_taken` on `victim`, matching
    /// `code/game/g_rankings.c`.
    pub fn record_damage(&mut self, attacker: Option<usize>, victim: usize, damage: u32) {
        if self.phase == MatchPhase::Warmup || damage == 0 {
            return;
        }
        if let Some(victim_stats) = self.player_mut(victim) {
            victim_stats.damage_taken = victim_stats.damage_taken.saturating_add(damage);
        }
        if let Some(attacker_id) = attacker
            && attacker_id != victim
            && let Some(attacker_stats) = self.player_mut(attacker_id)
        {
            attacker_stats.damage_given = attacker_stats.damage_given.saturating_add(damage);
        }
    }

    /// Records a CTF flag capture for `client_num` (`G_RankCapture`), adding
    /// `CTF_CAPTURE_BONUS` (`+5`) to `score`.
    pub fn record_flag_capture(&mut self, client_num: usize) {
        if self.phase == MatchPhase::Warmup {
            return;
        }
        if let Some(stats) = self.player_mut(client_num) {
            stats.flag_captures = stats.flag_captures.saturating_add(1);
            stats.score = stats.score.saturating_add(CTF_CAPTURE_BONUS);
        }
    }

    /// Records a CTF flag return for `client_num`, adding `CTF_RECOVERY_BONUS`
    /// (`+1`) to `score`.
    pub fn record_flag_return(&mut self, client_num: usize) {
        if self.phase == MatchPhase::Warmup {
            return;
        }
        if let Some(stats) = self.player_mut(client_num) {
            stats.flag_returns = stats.flag_returns.saturating_add(1);
            stats.score = stats.score.saturating_add(CTF_RECOVERY_BONUS);
        }
    }

    /// Records a CTF flag assist for `client_num`, adding
    /// `CTF_RETURN_FLAG_ASSIST_BONUS` (`+1`) to `score`.
    pub fn record_flag_assist(&mut self, client_num: usize) {
        if self.phase == MatchPhase::Warmup {
            return;
        }
        if let Some(stats) = self.player_mut(client_num) {
            stats.flag_assists = stats.flag_assists.saturating_add(1);
            stats.score = stats.score.saturating_add(CTF_RETURN_FLAG_ASSIST_BONUS);
        }
    }

    /// Records a medal/reward earned by `client_num` (`G_RankReward`).
    pub fn record_award(&mut self, client_num: usize, award: MatchAward) {
        if self.phase == MatchPhase::Warmup {
            return;
        }
        if let Some(stats) = self.player_mut(client_num) {
            match award {
                MatchAward::Impressive => {
                    stats.impressive = stats.impressive.saturating_add(1);
                }
                MatchAward::Excellent => {
                    stats.excellent = stats.excellent.saturating_add(1);
                }
                MatchAward::Gauntlet => {
                    stats.gauntlet_kills = stats.gauntlet_kills.saturating_add(1);
                }
            }
        }
    }

    /// Returns all active players sorted in descending match standings order.
    ///
    /// Orders players by:
    /// 1. Higher `score`
    /// 2. Higher `frags`
    /// 3. Fewer `deaths`
    /// 4. Higher `damage_given`
    /// 5. Lower `client_num` (deterministic final tie-breaker)
    pub fn sorted_standings(&self) -> Vec<&PlayerMatchStats> {
        let mut standings: Vec<&PlayerMatchStats> =
            self.slots.iter().filter_map(Option::as_ref).collect();
        standings.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.frags.cmp(&a.frags))
                .then_with(|| a.deaths.cmp(&b.deaths))
                .then_with(|| b.damage_given.cmp(&a.damage_given))
                .then_with(|| a.client_num.cmp(&b.client_num))
        });
        standings
    }

    /// Computes zero-sum multiplayer ELO rating deltas from pre-match `ratings`
    /// and post-match `standings`.
    ///
    /// Delegates to [`compute_rating_deltas`].
    pub fn compute_rating_deltas(
        ratings: &[(usize, f32)],
        standings: &[(usize, i32)],
        k_factor: f32,
    ) -> Vec<(usize, f32)> {
        compute_rating_deltas(ratings, standings, k_factor)
    }

    /// Computes ELO rating deltas directly from this tracker's current standings.
    pub fn rating_deltas_for_match(
        &self,
        ratings: &[(usize, f32)],
        k_factor: f32,
    ) -> Vec<(usize, f32)> {
        let standings: Vec<(usize, i32)> = self
            .sorted_standings()
            .into_iter()
            .map(|stats| (stats.client_num, stats.score))
            .collect();
        compute_rating_deltas(ratings, &standings, k_factor)
    }
}

/// Computes zero-sum multiplayer ELO rating deltas for a completed match.
///
/// Each pair `(a, b)` of participating players present in both `ratings` and
/// `standings` is evaluated as a virtual head-to-head match with expected score
/// `1 / (1 + 10^((rating_b - rating_a) / 400))` and actual outcome `1.0` (win),
/// `0.5` (tie), or `0.0` (loss) based on match score. Pairwise adjustments are
/// scaled by `k_factor / (participants - 1)` so total rating movement stays
/// bounded by `k_factor` regardless of lobby size and exact pairwise symmetry
/// guarantees `sum(deltas) == 0`.
///
/// Returns zero deltas when `k_factor <= 0.0`, `k_factor` is non-finite, or
/// fewer than two rated players appear in `standings`.
pub fn compute_rating_deltas(
    ratings: &[(usize, f32)],
    standings: &[(usize, i32)],
    k_factor: f32,
) -> Vec<(usize, f32)> {
    let mut deltas = vec![0.0_f32; ratings.len()];

    if !k_factor.is_finite() || k_factor <= 0.0_f32 {
        return ratings
            .iter()
            .map(|&(client_num, _)| (client_num, 0.0_f32))
            .collect();
    }

    let participants: Vec<(usize, f32, i32)> = ratings
        .iter()
        .enumerate()
        .filter_map(|(idx, &(client_num, rating))| {
            if !rating.is_finite() {
                return None;
            }
            let &(_, score) = standings.iter().find(|&&(id, _)| id == client_num)?;
            Some((idx, rating, score))
        })
        .collect();

    if participants.len() < 2 {
        return ratings
            .iter()
            .map(|&(client_num, _)| (client_num, 0.0_f32))
            .collect();
    }

    let opponent_count = u32::try_from(participants.len() - 1).unwrap_or(u32::MAX);
    let k_eff = k_factor / u32_to_f32(opponent_count);

    for (i, &(idx_a, rating_a, score_a)) in participants.iter().enumerate() {
        for &(idx_b, rating_b, score_b) in participants.iter().skip(i + 1) {
            let rating_diff = (rating_b - rating_a).clamp(-40_000.0_f32, 40_000.0_f32);
            let expected_a = 1.0_f32 / (1.0_f32 + 10.0_f32.powf(rating_diff / 400.0_f32));
            let actual_a = match score_a.cmp(&score_b) {
                Ordering::Greater => 1.0_f32,
                Ordering::Equal => 0.5_f32,
                Ordering::Less => 0.0_f32,
            };
            let pair_delta = k_eff * (actual_a - expected_a);
            if let Some(slot_a) = deltas.get_mut(idx_a) {
                *slot_a += pair_delta;
            }
            if let Some(slot_b) = deltas.get_mut(idx_b) {
                *slot_b -= pair_delta;
            }
        }
    }

    ratings
        .iter()
        .zip(deltas)
        .map(|(&(client_num, _), delta)| (client_num, delta))
        .collect()
}
