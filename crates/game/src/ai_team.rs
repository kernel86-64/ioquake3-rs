//! Team and CTF bot AI coordination, tactical role assignment, and team chat
//! command interpretation ported from `code/game/ai_team.c`, `code/game/ai_team.h`,
//! `code/game/ai_cmd.c`, and `BotCTFSeekGoals` in `code/game/ai_dmq3.c`.
//!
//! This module builds directly on [`Team`], [`FlagStatus`], and [`TeamGameState`]
//! from [`crate::g_team`] to provide:
//! - Tactical long-term goal types ([`TeamGoalType`]), per-bot assignments
//!   ([`BotRoleAssignment`]), and player state snapshots ([`TeamMemberSnapshot`]).
//! - Stateful per-team coordination and deterministic leader election
//!   ([`TeamCoordinator`]), plus stateless CTF ([`assign_ctf_orders`]) and TDM
//!   ([`assign_tdm_orders`]) order planners.
//! - Quake III Arena team chat directive parsing ([`parse_team_chat_order`])
//!   with `^0`..`^7` color escape stripping and bot state application
//!   ([`apply_team_chat_order`]).

use std::collections::{BTreeMap, BTreeSet};

use crate::g_team::{FlagStatus, Team, TeamGameState};

// ---------------------------------------------------------------------------
// Goal dedication durations and reorder timings (`code/game/ai_main.h`, `ai_team.c`)
// ---------------------------------------------------------------------------

/// Default dedication window (ms) for helping a teammate (`TEAM_HELP_TIME = 60s`).
pub const TEAM_HELP_TIME_MS: i32 = 60_000;
/// Default dedication window (ms) for accompanying a teammate (`TEAM_ACCOMPANY_TIME = 600s`).
pub const TEAM_ACCOMPANY_TIME_MS: i32 = 600_000;
/// Default dedication window (ms) for defending a key area (`TEAM_DEFENDKEYAREA_TIME = 600s`).
pub const TEAM_DEFEND_KEY_AREA_TIME_MS: i32 = 600_000;
/// Default dedication window (ms) for camping a position (`TEAM_CAMP_TIME = 600s`).
pub const TEAM_CAMP_TIME_MS: i32 = 600_000;
/// Default dedication window (ms) for patrolling (`TEAM_PATROL_TIME = 600s`).
pub const TEAM_PATROL_TIME_MS: i32 = 600_000;
/// Default dedication window (ms) for leading a teammate (`TEAM_LEAD_TIME = 600s`).
pub const TEAM_LEAD_TIME_MS: i32 = 600_000;
/// Default dedication window (ms) for fetching an item (`TEAM_GETITEM_TIME = 60s`).
pub const TEAM_GET_ITEM_TIME_MS: i32 = 60_000;
/// Default dedication window (ms) for hunting a target (`TEAM_KILL_SOMEONE = 180s`).
pub const TEAM_KILL_TIME_MS: i32 = 180_000;
/// Default dedication window (ms) for Harvester skull runs (`TEAM_HARVEST_TIME = 120s`).
pub const TEAM_HARVEST_TIME_MS: i32 = 120_000;
/// Default dedication window (ms) for retrieving the enemy flag (`CTF_GETFLAG_TIME = 600s`).
pub const CTF_GET_FLAG_TIME_MS: i32 = 600_000;
/// Default dedication window (ms) for rushing home with the flag (`CTF_RUSHBASE_TIME = 120s`).
pub const CTF_RUSH_BASE_TIME_MS: i32 = 120_000;
/// Default dedication window (ms) for returning a stolen/dropped flag (`CTF_RETURNFLAG_TIME = 180s`).
pub const CTF_RETURN_FLAG_TIME_MS: i32 = 180_000;
/// Default dedication window (ms) for CTF free roaming (`CTF_ROAM_TIME = 60s`).
pub const CTF_ROAM_TIME_MS: i32 = 60_000;

/// Delay (ms) before issuing a new batch of CTF orders after a state change (`BotTeamAI`).
pub const CTF_ORDER_DELAY_MS: i32 = 3_000;
/// Periodic reorder interval (ms) for Team Deathmatch buddy groups (`BotTeamAI`).
pub const TDM_REORDER_INTERVAL_MS: i32 = 120_000;
/// Inactivity window (ms) without a capture before considering a CTF strategy flip (`240s`).
pub const CTF_STRATEGY_STALEMATE_MS: i32 = 240_000;

/// Quake III chat control character stripped alongside color escapes (`EC` in `match.h`).
const Q3_CHAT_ESCAPE_CHAR: char = '\x19';

// ---------------------------------------------------------------------------
// Section 1: Team Tactical Roles (`ai_main.h` / `ai_team.h` / `ai_team.c`)
// ---------------------------------------------------------------------------

/// Long-term teamplay goal assigned to a bot (`LTG_*` in `code/game/ai_main.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum TeamGoalType {
    /// No active long-term team goal (`0`).
    #[default]
    None = 0,
    /// Assist a teammate in trouble (`LTG_TEAMHELP = 1`).
    TeamHelp = 1,
    /// Escort and accompany a teammate (`LTG_TEAMACCOMPANY = 2`).
    TeamAccompany = 2,
    /// Defend own base or a key map area (`LTG_DEFENDKEYAREA = 3`).
    DefendKeyArea = 3,
    /// Retrieve the opposing team's flag (`LTG_GETFLAG = 4`).
    GetFlag = 4,
    /// Carry the enemy flag back to home base (`LTG_RUSHBASE = 5`).
    RushBase = 5,
    /// Recover a dropped or stolen friendly flag (`LTG_RETURNFLAG = 6`).
    ReturnFlag = 6,
    /// Voluntarily camp a position (`LTG_CAMP = 7`).
    Camp = 7,
    /// Hold a position per team order (`LTG_CAMPORDER = 8`).
    CampOrder = 8,
    /// Patrol waypoints or roam between key areas (`LTG_PATROL = 9`).
    Patrol = 9,
    /// Pick up a specific map item (`LTG_GETITEM = 10`).
    GetItem = 10,
    /// Hunt down a designated enemy player (`LTG_KILL = 11`).
    Kill = 11,
    /// Collect skulls in Harvester mode (`LTG_HARVEST = 12`).
    Harvest = 12,
}

impl TeamGoalType {
    /// Converts a raw C `LTG_*` integer discriminant (`0..=12`) into a [`TeamGoalType`].
    #[must_use]
    pub const fn from_ltg_code(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::TeamHelp),
            2 => Some(Self::TeamAccompany),
            3 => Some(Self::DefendKeyArea),
            4 => Some(Self::GetFlag),
            5 => Some(Self::RushBase),
            6 => Some(Self::ReturnFlag),
            7 => Some(Self::Camp),
            8 => Some(Self::CampOrder),
            9 => Some(Self::Patrol),
            10 => Some(Self::GetItem),
            11 => Some(Self::Kill),
            12 => Some(Self::Harvest),
            _ => None,
        }
    }

    /// Returns the raw C `LTG_*` integer discriminant for this goal type.
    #[must_use]
    pub const fn to_ltg_code(self) -> i32 {
        match self {
            Self::None => 0,
            Self::TeamHelp => 1,
            Self::TeamAccompany => 2,
            Self::DefendKeyArea => 3,
            Self::GetFlag => 4,
            Self::RushBase => 5,
            Self::ReturnFlag => 6,
            Self::Camp => 7,
            Self::CampOrder => 8,
            Self::Patrol => 9,
            Self::GetItem => 10,
            Self::Kill => 11,
            Self::Harvest => 12,
        }
    }

    /// Returns the default goal dedication duration in milliseconds (`ai_main.h`).
    #[must_use]
    pub const fn default_duration_ms(self) -> i32 {
        match self {
            Self::None => 0,
            Self::TeamHelp => TEAM_HELP_TIME_MS,
            Self::TeamAccompany => TEAM_ACCOMPANY_TIME_MS,
            Self::DefendKeyArea => TEAM_DEFEND_KEY_AREA_TIME_MS,
            Self::GetFlag => CTF_GET_FLAG_TIME_MS,
            Self::RushBase => CTF_RUSH_BASE_TIME_MS,
            Self::ReturnFlag => CTF_RETURN_FLAG_TIME_MS,
            Self::Camp | Self::CampOrder => TEAM_CAMP_TIME_MS,
            Self::Patrol => TEAM_PATROL_TIME_MS,
            Self::GetItem => TEAM_GET_ITEM_TIME_MS,
            Self::Kill => TEAM_KILL_TIME_MS,
            Self::Harvest => TEAM_HARVEST_TIME_MS,
        }
    }
}

impl From<TeamGoalType> for i32 {
    fn from(goal: TeamGoalType) -> Self {
        goal.to_ltg_code()
    }
}

impl TryFrom<i32> for TeamGoalType {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_ltg_code(value).ok_or(value)
    }
}

/// Active tactical role assignment for a single bot (`bs->ltgtype` + `bs->teamgoal`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotRoleAssignment {
    /// Client slot of the bot receiving this role assignment.
    pub client_num: usize,
    /// Assigned long-term team goal type.
    pub role: TeamGoalType,
    /// Optional target teammate or enemy client slot involved in the goal.
    pub target_client: Option<usize>,
    /// World-space destination origin associated with the goal.
    pub target_origin: [f32; 3],
    /// Server match timestamp (ms) when this role was assigned.
    pub assigned_at_ms: i32,
    /// Server match timestamp (ms) when this role expires.
    pub expires_at_ms: i32,
}

impl BotRoleAssignment {
    /// Constructs a new role assignment using [`TeamGoalType::default_duration_ms`].
    #[must_use]
    pub const fn new(
        client_num: usize,
        role: TeamGoalType,
        target_client: Option<usize>,
        target_origin: [f32; 3],
        now_ms: i32,
    ) -> Self {
        Self {
            client_num,
            role,
            target_client,
            target_origin,
            assigned_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(role.default_duration_ms()),
        }
    }

    /// Returns `true` if this assignment holds a non-`None` role whose timeout has elapsed.
    #[must_use]
    pub const fn is_expired(&self, now_ms: i32) -> bool {
        !matches!(self.role, TeamGoalType::None) && now_ms >= self.expires_at_ms
    }

    /// Returns `true` if this assignment holds a non-`None` role that has not yet expired.
    #[must_use]
    pub const fn is_active(&self, now_ms: i32) -> bool {
        !matches!(self.role, TeamGoalType::None) && now_ms < self.expires_at_ms
    }
}

/// Point-in-time tactical snapshot of a player used for team coordination.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamMemberSnapshot {
    /// Client slot index (`0..MAX_CLIENTS`).
    pub client_num: usize,
    /// Player display name (may contain Quake III color escapes).
    pub name: String,
    /// Player's current team affiliation.
    pub team: Team,
    /// Player's current world-space origin.
    pub origin: [f32; 3],
    /// Player's current health points.
    pub health: i32,
    /// Player's current armor points.
    pub armor: i32,
    /// Whether this player is currently carrying the opposing team's flag.
    pub carrying_flag: bool,
    /// Whether this player is controlled by bot AI (`SVF_BOT`).
    pub is_bot: bool,
    /// Whether this player is currently alive and active in the arena.
    pub is_alive: bool,
    /// Estimated travel distance from this player to their own team's base.
    pub dist_to_own_base: f32,
    /// Estimated travel distance from this player to the enemy team's base.
    pub dist_to_enemy_base: f32,
}

/// Policy controlling whether human players take precedence during leader election.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LeaderPreference {
    /// Prefer the lowest-slot alive human player on the team, falling back to bots.
    PreferHuman,
    /// Elect exclusively among alive AI bots on the team.
    #[default]
    BotsOnly,
}

/// Team-wide CTF aggression posture (`CTFS_AGRESSIVE` in `code/game/ai_main.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CtfStrategy {
    /// Standard Q3A balanced/defensive split (default `bs->ctfstrategy == 0`).
    #[default]
    Passive,
    /// Offense-weighted split toggled when captures stall (`CTFS_AGRESSIVE`).
    Aggressive,
}

/// Per-teammate CTF role preference (`TEAMTP_*` in `code/game/ai_main.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TaskPreference {
    /// Prefers base defense and flag recovery (`TEAMTP_DEFENDER`).
    Defender,
    /// Flexible midfielder / roamer (`0`, default).
    #[default]
    Roamer,
    /// Prefers flag offense and carrier escort (`TEAMTP_ATTACKER`).
    Attacker,
}

// ---------------------------------------------------------------------------
// Section 2: Team Leader Election & CTF / TDM Strategy (`BotTeamAI`)
// ---------------------------------------------------------------------------

/// Stateful per-team AI coordinator (`BotTeamAI` in `code/game/ai_team.c`).
///
/// Manages deterministic team leader election, per-bot [`BotRoleAssignment`]
/// tracking, CTF strategy toggles, task preferences, and order-issue timing.
#[derive(Clone, Debug, PartialEq)]
pub struct TeamCoordinator {
    team: Team,
    leader: Option<usize>,
    assignments: BTreeMap<usize, BotRoleAssignment>,
    last_order_time_ms: Option<i32>,
    strategy: CtfStrategy,
    task_preferences: BTreeMap<usize, TaskPreference>,
    declined_leaders: BTreeSet<usize>,
    last_member_count: usize,
    last_flag_state: Option<(FlagStatus, FlagStatus)>,
}

impl TeamCoordinator {
    /// Creates a new coordinator for `team` with no elected leader and [`CtfStrategy::Passive`].
    #[must_use]
    pub fn new(team: Team) -> Self {
        Self {
            team,
            leader: None,
            assignments: BTreeMap::new(),
            last_order_time_ms: None,
            strategy: CtfStrategy::Passive,
            task_preferences: BTreeMap::new(),
            declined_leaders: BTreeSet::new(),
            last_member_count: 0,
            last_flag_state: None,
        }
    }

    /// Returns the [`Team`] managed by this coordinator.
    #[must_use]
    pub const fn team(&self) -> Team {
        self.team
    }

    /// Returns the client slot of the currently elected team leader, if any.
    #[must_use]
    pub const fn leader(&self) -> Option<usize> {
        self.leader
    }

    /// Returns the server timestamp (ms) when orders were last issued, if any.
    #[must_use]
    pub const fn last_order_time_ms(&self) -> Option<i32> {
        self.last_order_time_ms
    }

    /// Returns the active [`CtfStrategy`] posture for this team.
    #[must_use]
    pub const fn strategy(&self) -> CtfStrategy {
        self.strategy
    }

    /// Sets the active [`CtfStrategy`] posture for this team.
    pub fn set_strategy(&mut self, strategy: CtfStrategy) {
        self.strategy = strategy;
    }

    /// Toggles between [`CtfStrategy::Passive`] and [`CtfStrategy::Aggressive`],
    /// returning the new posture (`bs->ctfstrategy ^= CTFS_AGRESSIVE`).
    pub fn toggle_strategy(&mut self) -> CtfStrategy {
        self.strategy = match self.strategy {
            CtfStrategy::Passive => CtfStrategy::Aggressive,
            CtfStrategy::Aggressive => CtfStrategy::Passive,
        };
        self.strategy
    }

    /// Records a teammate's preferred CTF role (`BotSetTeamMateTaskPreference`).
    pub fn set_task_preference(&mut self, client_num: usize, preference: TaskPreference) {
        if preference == TaskPreference::Roamer {
            self.task_preferences.remove(&client_num);
        } else {
            self.task_preferences.insert(client_num, preference);
        }
    }

    /// Returns a teammate's recorded CTF role preference (`BotGetTeamMateTaskPreference`).
    #[must_use]
    pub fn task_preference(&self, client_num: usize) -> TaskPreference {
        self.task_preferences
            .get(&client_num)
            .copied()
            .unwrap_or(TaskPreference::Roamer)
    }

    /// Marks `client_num` as opting out of leadership (`notleader[client] = qtrue`),
    /// clearing the current leader if it matched `client_num`.
    pub fn decline_leadership(&mut self, client_num: usize) {
        self.declined_leaders.insert(client_num);
        if self.leader == Some(client_num) {
            self.leader = None;
        }
    }

    /// Re-enables leadership eligibility for `client_num` (`notleader[client] = qfalse`).
    pub fn allow_leadership(&mut self, client_num: usize) {
        self.declined_leaders.remove(&client_num);
    }

    /// Returns `true` if the currently recorded leader is still an alive, eligible
    /// member of this coordinator's team (`BotValidTeamLeader`).
    #[must_use]
    pub fn has_valid_leader(&self, members: &[TeamMemberSnapshot]) -> bool {
        let Some(leader_id) = self.leader else {
            return false;
        };
        if !self.team.is_playing_team() || self.declined_leaders.contains(&leader_id) {
            return false;
        }
        members
            .iter()
            .any(|m| m.client_num == leader_id && m.team == self.team && m.is_alive)
    }

    /// Deterministically elects a team leader from `members`.
    ///
    /// When `preference` is [`LeaderPreference::PreferHuman`], chooses the alive
    /// non-bot player on this team with the lowest `client_num` who has not declined
    /// leadership (`FindHumanTeamLeader`). Otherwise, or if no eligible human exists,
    /// chooses the alive bot on this team with the lowest `client_num`.
    pub fn elect_leader(
        &mut self,
        members: &[TeamMemberSnapshot],
        preference: LeaderPreference,
    ) -> Option<usize> {
        if !self.team.is_playing_team() {
            self.leader = None;
            return None;
        }

        if preference == LeaderPreference::PreferHuman {
            let human_leader = members
                .iter()
                .filter(|m| {
                    m.team == self.team
                        && m.is_alive
                        && !m.is_bot
                        && !self.declined_leaders.contains(&m.client_num)
                })
                .map(|m| m.client_num)
                .min();
            if let Some(id) = human_leader {
                self.leader = Some(id);
                return Some(id);
            }
        }

        let bot_leader = members
            .iter()
            .filter(|m| {
                m.team == self.team
                    && m.is_alive
                    && m.is_bot
                    && !self.declined_leaders.contains(&m.client_num)
            })
            .map(|m| m.client_num)
            .min();

        self.leader = bot_leader;
        bot_leader
    }

    /// Returns the stored role assignment for `client_num`, if any.
    #[must_use]
    pub fn assignment(&self, client_num: usize) -> Option<&BotRoleAssignment> {
        self.assignments.get(&client_num)
    }

    /// Returns a mutable reference to the stored role assignment for `client_num`, if any.
    pub fn assignment_mut(&mut self, client_num: usize) -> Option<&mut BotRoleAssignment> {
        self.assignments.get_mut(&client_num)
    }

    /// Returns all tracked per-bot role assignments keyed by `client_num`.
    #[must_use]
    pub const fn assignments(&self) -> &BTreeMap<usize, BotRoleAssignment> {
        &self.assignments
    }

    /// Inserts or replaces the role assignment for `assignment.client_num`.
    pub fn set_assignment(&mut self, assignment: BotRoleAssignment) {
        self.assignments.insert(assignment.client_num, assignment);
    }

    /// Removes any stored role assignment for `client_num`.
    pub fn clear_assignment(&mut self, client_num: usize) {
        self.assignments.remove(&client_num);
    }

    /// Resets any expired assignments to [`TeamGoalType::None`] and returns how
    /// many assignments expired at `now_ms`.
    pub fn prune_expired_assignments(&mut self, now_ms: i32) -> usize {
        let mut expired_count = 0;
        for assignment in self.assignments.values_mut() {
            if assignment.is_expired(now_ms) {
                assignment.role = TeamGoalType::None;
                assignment.target_client = None;
                assignment.target_origin = [0.0; 3];
                expired_count += 1;
            }
        }
        expired_count
    }

    /// Returns `true` when CTF orders should be reissued (`BotTeamAI` `GT_CTF` triggers:
    /// initial issue, team roster count change, flag status change, or capture stalemate).
    #[must_use]
    pub fn should_reissue_ctf_orders(
        &self,
        members: &[TeamMemberSnapshot],
        game_state: &TeamGameState,
        now_ms: i32,
    ) -> bool {
        if !self.team.is_playing_team() {
            return false;
        }
        let Some(last_time) = self.last_order_time_ms else {
            return true;
        };
        let alive_count = members
            .iter()
            .filter(|m| m.team == self.team && m.is_alive)
            .count();
        let current_flags = (
            game_state
                .flag_status(self.team)
                .unwrap_or(FlagStatus::AtBase),
            game_state
                .flag_status(self.team.other_team())
                .unwrap_or(FlagStatus::AtBase),
        );
        if alive_count != self.last_member_count || self.last_flag_state != Some(current_flags) {
            return now_ms.saturating_sub(last_time) >= CTF_ORDER_DELAY_MS;
        }
        now_ms.saturating_sub(last_time) >= CTF_STRATEGY_STALEMATE_MS
    }

    /// Returns `true` when TDM orders should be reissued (`BotTeamAI` `GT_TEAM` triggers:
    /// initial issue, team count change, or [`TDM_REORDER_INTERVAL_MS`] elapsed).
    #[must_use]
    pub fn should_reissue_tdm_orders(&self, members: &[TeamMemberSnapshot], now_ms: i32) -> bool {
        if !self.team.is_playing_team() {
            return false;
        }
        let Some(last_time) = self.last_order_time_ms else {
            return true;
        };
        let alive_count = members
            .iter()
            .filter(|m| m.team == self.team && m.is_alive)
            .count();
        alive_count != self.last_member_count
            || now_ms.saturating_sub(last_time) >= TDM_REORDER_INTERVAL_MS
    }

    /// Computes and stores fresh CTF role assignments using this coordinator's
    /// active [`CtfStrategy`] and per-client [`TaskPreference`] table.
    pub fn update_ctf_orders(
        &mut self,
        members: &[TeamMemberSnapshot],
        game_state: &TeamGameState,
        now_ms: i32,
    ) -> Vec<BotRoleAssignment> {
        let orders = assign_ctf_orders_with_strategy(
            self.team,
            members,
            game_state,
            self.strategy,
            &self.task_preferences,
            now_ms,
        );
        self.record_orders(members, Some(game_state), &orders, now_ms);
        orders
    }

    /// Computes and stores fresh Team Deathmatch buddy/patrol assignments.
    pub fn update_tdm_orders(
        &mut self,
        members: &[TeamMemberSnapshot],
        now_ms: i32,
    ) -> Vec<BotRoleAssignment> {
        let orders = assign_tdm_orders(self.team, members, now_ms);
        self.record_orders(members, None, &orders, now_ms);
        orders
    }

    /// Parses a team chat message from `sender_client` and applies it to every
    /// matching alive bot on this coordinator's team, returning `(bot_client_num, reply)`
    /// pairs for each bot that responded.
    pub fn handle_team_chat(
        &mut self,
        sender_client: usize,
        message: &str,
        members: &[TeamMemberSnapshot],
        game_state: &TeamGameState,
        now_ms: i32,
    ) -> Vec<(usize, String)> {
        if !self.team.is_playing_team() {
            return Vec::new();
        }
        let parsed = parse_team_chat_order(sender_client, message);
        if parsed.order == TeamChatOrder::Unknown {
            return Vec::new();
        }

        let mut bots: Vec<&TeamMemberSnapshot> = members
            .iter()
            .filter(|m| m.team == self.team && m.is_bot && m.is_alive)
            .collect();
        bots.sort_by_key(|m| m.client_num);

        let mut replies = Vec::new();
        for bot in bots {
            let entry =
                self.assignments
                    .entry(bot.client_num)
                    .or_insert_with(|| BotRoleAssignment {
                        client_num: bot.client_num,
                        ..BotRoleAssignment::default()
                    });
            let context = TeamOrderContext {
                bot,
                members,
                game_state,
                team_leader: self.leader,
                now_ms,
            };
            if let Some(reply) = apply_team_chat_order(entry, &parsed, &context) {
                replies.push((bot.client_num, reply));
            }
        }
        replies
    }

    fn record_orders(
        &mut self,
        members: &[TeamMemberSnapshot],
        game_state: Option<&TeamGameState>,
        orders: &[BotRoleAssignment],
        now_ms: i32,
    ) {
        self.assignments.clear();
        for &order in orders {
            self.assignments.insert(order.client_num, order);
        }
        self.last_order_time_ms = Some(now_ms);
        self.last_member_count = members
            .iter()
            .filter(|m| m.team == self.team && m.is_alive)
            .count();
        self.last_flag_state = game_state.map(|state| {
            (
                state.flag_status(self.team).unwrap_or(FlagStatus::AtBase),
                state
                    .flag_status(self.team.other_team())
                    .unwrap_or(FlagStatus::AtBase),
            )
        });
    }
}

/// Computes `floor(count * tenths / 10 + 0.5)` capped at `max_count`, matching
/// Quake III Arena's `(int) (float) numteammates * (tenths / 10.0) + 0.5`.
const fn ctf_role_quota(count: usize, tenths: usize, max_count: usize) -> usize {
    let raw = count.saturating_mul(tenths).saturating_add(5) / 10;
    if raw > max_count { max_count } else { raw }
}

/// Normalizes non-finite distances to `+inf` so sorting is always total and deterministic.
fn finite_distance(dist: f32) -> f32 {
    if dist.is_finite() {
        dist
    } else {
        f32::INFINITY
    }
}

/// Preference sort rank when choosing home/defensive roles (`BotSortTeamMatesByTaskPreference`).
fn home_preference_rank(client_num: usize, preferences: &BTreeMap<usize, TaskPreference>) -> u8 {
    match preferences
        .get(&client_num)
        .copied()
        .unwrap_or(TaskPreference::Roamer)
    {
        TaskPreference::Defender => 0,
        TaskPreference::Roamer => 1,
        TaskPreference::Attacker => 2,
    }
}

/// Preference sort rank when choosing offensive/escort roles (`BotSortTeamMatesByTaskPreference`).
fn offense_preference_rank(client_num: usize, preferences: &BTreeMap<usize, TaskPreference>) -> u8 {
    match preferences
        .get(&client_num)
        .copied()
        .unwrap_or(TaskPreference::Roamer)
    {
        TaskPreference::Attacker => 0,
        TaskPreference::Roamer => 1,
        TaskPreference::Defender => 2,
    }
}

/// Shared CTF tactical target origins and carrier references for a single planning pass.
struct CtfPlanContext<'a> {
    own_status: FlagStatus,
    own_base_origin: [f32; 3],
    own_flag_origin: [f32; 3],
    enemy_base_origin: [f32; 3],
    enemy_flag_origin: [f32; 3],
    friendly_carrier: Option<&'a TeamMemberSnapshot>,
    enemy_carrier: Option<&'a TeamMemberSnapshot>,
    strategy: CtfStrategy,
    preferences: &'a BTreeMap<usize, TaskPreference>,
    now_ms: i32,
}

impl CtfPlanContext<'_> {
    /// Target `(client_num, origin)` for a [`TeamGoalType::ReturnFlag`] assignment.
    fn return_flag_target(&self) -> (Option<usize>, [f32; 3]) {
        match self.own_status {
            FlagStatus::Dropped => (None, self.own_flag_origin),
            FlagStatus::Taken => {
                if let Some(carrier) = self.enemy_carrier {
                    (Some(carrier.client_num), carrier.origin)
                } else {
                    (None, self.enemy_base_origin)
                }
            }
            FlagStatus::AtBase => (None, self.own_base_origin),
        }
    }

    /// Builds a [`TeamGoalType::DefendKeyArea`] assignment guarding own home base.
    const fn defend_base(&self, client_num: usize) -> BotRoleAssignment {
        BotRoleAssignment::new(
            client_num,
            TeamGoalType::DefendKeyArea,
            None,
            self.own_base_origin,
            self.now_ms,
        )
    }

    /// Builds a [`TeamGoalType::ReturnFlag`] assignment targeting own dropped/stolen flag.
    fn return_flag(&self, client_num: usize) -> BotRoleAssignment {
        let (target_client, target_origin) = self.return_flag_target();
        BotRoleAssignment::new(
            client_num,
            TeamGoalType::ReturnFlag,
            target_client,
            target_origin,
            self.now_ms,
        )
    }

    /// Builds a [`TeamGoalType::GetFlag`] assignment targeting the enemy flag.
    const fn get_flag(&self, client_num: usize) -> BotRoleAssignment {
        BotRoleAssignment::new(
            client_num,
            TeamGoalType::GetFlag,
            None,
            self.enemy_flag_origin,
            self.now_ms,
        )
    }

    /// Builds a [`TeamGoalType::RushBase`] assignment for a friendly flag carrier.
    const fn rush_base(&self, client_num: usize) -> BotRoleAssignment {
        BotRoleAssignment::new(
            client_num,
            TeamGoalType::RushBase,
            None,
            self.own_base_origin,
            self.now_ms,
        )
    }

    /// Builds a [`TeamGoalType::TeamAccompany`] assignment escorting the friendly carrier,
    /// falling back to [`TeamGoalType::GetFlag`] if no carrier is present (e.g. dropped flag).
    fn accompany_carrier_or_get_flag(&self, client_num: usize) -> BotRoleAssignment {
        if let Some(carrier) = self.friendly_carrier {
            BotRoleAssignment::new(
                client_num,
                TeamGoalType::TeamAccompany,
                Some(carrier.client_num),
                carrier.origin,
                self.now_ms,
            )
        } else {
            self.get_flag(client_num)
        }
    }

    /// Builds a [`TeamGoalType::Patrol`] fallback assignment for surplus roamers.
    const fn patrol(&self, member: &TeamMemberSnapshot) -> BotRoleAssignment {
        BotRoleAssignment::new(
            member.client_num,
            TeamGoalType::Patrol,
            None,
            member.origin,
            self.now_ms,
        )
    }
}

/// Partitions `candidates` into `(home_slice, offense_slice, roamer_slice)` by
/// selecting `home_count` closest to own base and `offense_count` closest to
/// enemy base from the remainder, honoring [`TaskPreference`] buckets.
fn partition_ctf_roles<'a>(
    candidates: &[&'a TeamMemberSnapshot],
    home_count: usize,
    offense_count: usize,
    preferences: &BTreeMap<usize, TaskPreference>,
) -> (
    Vec<&'a TeamMemberSnapshot>,
    Vec<&'a TeamMemberSnapshot>,
    Vec<&'a TeamMemberSnapshot>,
) {
    let mut by_home: Vec<&'a TeamMemberSnapshot> = candidates.to_vec();
    by_home.sort_by(|a, b| {
        home_preference_rank(a.client_num, preferences)
            .cmp(&home_preference_rank(b.client_num, preferences))
            .then_with(|| {
                finite_distance(a.dist_to_own_base).total_cmp(&finite_distance(b.dist_to_own_base))
            })
            .then_with(|| {
                finite_distance(b.dist_to_enemy_base)
                    .total_cmp(&finite_distance(a.dist_to_enemy_base))
            })
            .then_with(|| a.client_num.cmp(&b.client_num))
    });

    let take_home = home_count.min(by_home.len());
    let home = by_home[..take_home].to_vec();

    let mut remaining = by_home[take_home..].to_vec();
    remaining.sort_by(|a, b| {
        offense_preference_rank(a.client_num, preferences)
            .cmp(&offense_preference_rank(b.client_num, preferences))
            .then_with(|| {
                finite_distance(a.dist_to_enemy_base)
                    .total_cmp(&finite_distance(b.dist_to_enemy_base))
            })
            .then_with(|| {
                finite_distance(b.dist_to_own_base).total_cmp(&finite_distance(a.dist_to_own_base))
            })
            .then_with(|| a.client_num.cmp(&b.client_num))
    });

    let take_offense = offense_count.min(remaining.len());
    let offense = remaining[..take_offense].to_vec();
    let roamers = remaining[take_offense..].to_vec();
    (home, offense, roamers)
}

/// Ports `BotCTFOrders_BothFlagsAtBase` (`code/game/ai_team.c`).
fn assign_ctf_both_flags_at_base(
    total_bots: usize,
    non_carriers: &[&TeamMemberSnapshot],
    ctx: &CtfPlanContext<'_>,
    out: &mut Vec<BotRoleAssignment>,
) {
    let rem = non_carriers.len();
    if rem == 0 {
        return;
    }

    let (home_count, offense_count) = match (ctx.strategy, total_bots) {
        (_, 1) => (0, 1),
        (_, 2) => (1, 1),
        (CtfStrategy::Passive, 3) => (2, 1),
        (CtfStrategy::Aggressive, 3) => (1, 2),
        (CtfStrategy::Passive, n) => (ctf_role_quota(n, 5, 5), ctf_role_quota(n, 4, 4)),
        (CtfStrategy::Aggressive, n) => (ctf_role_quota(n, 4, 4), ctf_role_quota(n, 5, 5)),
    };

    let (home, offense, roamers) =
        partition_ctf_roles(non_carriers, home_count, offense_count, ctx.preferences);
    for bot in home {
        out.push(ctx.defend_base(bot.client_num));
    }
    for bot in offense {
        out.push(ctx.get_flag(bot.client_num));
    }
    for bot in roamers {
        out.push(ctx.patrol(bot));
    }
}

/// Ports `BotCTFOrders_EnemyFlagNotAtBase` (`code/game/ai_team.c`).
fn assign_ctf_enemy_flag_not_at_base(
    total_bots: usize,
    non_carriers: &[&TeamMemberSnapshot],
    ctx: &CtfPlanContext<'_>,
    out: &mut Vec<BotRoleAssignment>,
) {
    let rem = non_carriers.len();
    if rem == 0 {
        return;
    }

    let (home_count, offense_count) = if ctx.friendly_carrier.is_some() {
        match total_bots {
            1 | 2 => (0, rem),
            3 => (1, rem.saturating_sub(1)),
            n => {
                let defenders = ctf_role_quota(n, 6, 6).min(rem.saturating_sub(1));
                let escorts = ctf_role_quota(n, 3, 3)
                    .max(usize::from(rem > defenders))
                    .min(rem.saturating_sub(defenders));
                (defenders, escorts)
            }
        }
    } else {
        // Enemy flag is dropped in the world with no friendly carrier: keep base guarded
        // while sending attackers to recover the loose enemy flag.
        match total_bots {
            1 => (0, 1),
            2 => (1, 1),
            3 => (2, 1),
            n => {
                let defenders = ctf_role_quota(n, 5, 5).min(rem.saturating_sub(1));
                let attackers = ctf_role_quota(n, 4, 4).min(rem.saturating_sub(defenders));
                (defenders, attackers)
            }
        }
    };

    let (home, offense, roamers) =
        partition_ctf_roles(non_carriers, home_count, offense_count, ctx.preferences);
    for bot in home {
        out.push(ctx.defend_base(bot.client_num));
    }
    for bot in offense {
        out.push(ctx.accompany_carrier_or_get_flag(bot.client_num));
    }
    for bot in roamers {
        out.push(ctx.patrol(bot));
    }
}

/// Ports `BotCTFOrders_FlagNotAtBase` (`code/game/ai_team.c` + `BotCTFSeekGoals`).
fn assign_ctf_flag_not_at_base(
    total_bots: usize,
    non_carriers: &[&TeamMemberSnapshot],
    ctx: &CtfPlanContext<'_>,
    out: &mut Vec<BotRoleAssignment>,
) {
    let rem = non_carriers.len();
    if rem == 0 {
        return;
    }

    let (home_count, offense_count) = match (ctx.strategy, total_bots) {
        (_, 1) => (1, 0),
        (CtfStrategy::Passive, 2) => (1, 1),
        (CtfStrategy::Aggressive, 2) => {
            if ctx.own_status == FlagStatus::Dropped {
                (1, 1)
            } else {
                (0, 2)
            }
        }
        (CtfStrategy::Passive, 3) => (1, 2),
        (CtfStrategy::Aggressive, 3) => {
            if ctx.own_status == FlagStatus::Dropped {
                (1, 2)
            } else {
                (0, 3)
            }
        }
        (CtfStrategy::Passive, n) => {
            let attackers = ctf_role_quota(n, 6, 6).min(rem.saturating_sub(1));
            let returners = rem.saturating_sub(attackers).clamp(1, 3);
            (returners, attackers)
        }
        (CtfStrategy::Aggressive, n) => {
            let attackers = ctf_role_quota(n, 7, 7).min(rem.saturating_sub(1));
            let returners = rem.saturating_sub(attackers).clamp(1, 2);
            (returners, attackers)
        }
    };

    let (home, offense, roamers) =
        partition_ctf_roles(non_carriers, home_count, offense_count, ctx.preferences);
    for bot in home {
        out.push(ctx.return_flag(bot.client_num));
    }
    for bot in offense {
        out.push(ctx.get_flag(bot.client_num));
    }
    for bot in roamers {
        out.push(ctx.patrol(bot));
    }
}

/// Ports `BotCTFOrders_BothFlagsNotAtBase` (`code/game/ai_team.c` + `BotCTFSeekGoals`).
fn assign_ctf_both_flags_not_at_base(
    total_bots: usize,
    non_carriers: &[&TeamMemberSnapshot],
    ctx: &CtfPlanContext<'_>,
    out: &mut Vec<BotRoleAssignment>,
) {
    let rem = non_carriers.len();
    if rem == 0 {
        return;
    }

    let (home_count, offense_count) = match total_bots {
        1 => (1, 0),
        2 => {
            if ctx.friendly_carrier.is_some() {
                // Teammate must recover our flag so the carrier can score.
                (rem, 0)
            } else {
                // Both flags dropped: one returns ours, one grabs theirs.
                (1, rem.saturating_sub(1))
            }
        }
        3 => (1, rem.saturating_sub(1)),
        n => {
            let returners = ctf_role_quota(n, 4, 4).min(rem.saturating_sub(1)).max(1);
            let escorts = ctf_role_quota(n, 5, 5).min(rem.saturating_sub(returners));
            (returners, escorts)
        }
    };

    let (home, offense, roamers) =
        partition_ctf_roles(non_carriers, home_count, offense_count, ctx.preferences);
    for bot in home {
        out.push(ctx.return_flag(bot.client_num));
    }
    for bot in offense {
        out.push(ctx.accompany_carrier_or_get_flag(bot.client_num));
    }
    for bot in roamers {
        out.push(ctx.patrol(bot));
    }
}

/// Assigns CTF tactical roles to every alive bot on `team` using Quake III Arena's
/// default passive strategy (`BotCTFOrders` in `code/game/ai_team.c`).
///
/// Any bot carrying the enemy flag always receives [`TeamGoalType::RushBase`].
/// Remaining bots are split across all four flag-status combinations
/// (`BothFlagsAtBase`, `EnemyFlagNotAtBase`, `FlagNotAtBase`, `BothFlagsNotAtBase`)
/// based on proximity to own and enemy bases. Returns assignments sorted by
/// `client_num`, or an empty `Vec` for non-playing teams (`Free` / `Spectator`).
#[must_use]
pub fn assign_ctf_orders(
    team: Team,
    members: &[TeamMemberSnapshot],
    game_state: &TeamGameState,
    now_ms: i32,
) -> Vec<BotRoleAssignment> {
    let empty_prefs = BTreeMap::new();
    assign_ctf_orders_with_strategy(
        team,
        members,
        game_state,
        CtfStrategy::Passive,
        &empty_prefs,
        now_ms,
    )
}

/// Assigns CTF tactical roles to every alive bot on `team` using an explicit
/// [`CtfStrategy`] posture and per-client [`TaskPreference`] overrides.
#[must_use]
pub fn assign_ctf_orders_with_strategy(
    team: Team,
    members: &[TeamMemberSnapshot],
    game_state: &TeamGameState,
    strategy: CtfStrategy,
    preferences: &BTreeMap<usize, TaskPreference>,
    now_ms: i32,
) -> Vec<BotRoleAssignment> {
    if !team.is_playing_team() {
        return Vec::new();
    }

    let enemy_team = team.other_team();
    let own_status = game_state.flag_status(team).unwrap_or(FlagStatus::AtBase);
    let enemy_status = game_state
        .flag_status(enemy_team)
        .unwrap_or(FlagStatus::AtBase);
    let own_base_origin = game_state.base_origin(team).unwrap_or([0.0; 3]);
    let own_flag_origin = game_state.flag_origin(team).unwrap_or(own_base_origin);
    let enemy_base_origin = game_state.base_origin(enemy_team).unwrap_or([0.0; 3]);
    let enemy_flag_origin = game_state
        .flag_origin(enemy_team)
        .unwrap_or(enemy_base_origin);

    let alive_team_bots: Vec<&TeamMemberSnapshot> = members
        .iter()
        .filter(|m| m.team == team && m.is_bot && m.is_alive)
        .collect();
    if alive_team_bots.is_empty() {
        return Vec::new();
    }

    // Friendly flag carrier may be either a bot or a human teammate.
    let friendly_carrier = members
        .iter()
        .filter(|m| m.team == team && m.is_alive && m.carrying_flag)
        .min_by_key(|m| m.client_num);

    // Enemy flag carrier carrying our team's flag, if visible in the snapshot.
    let enemy_carrier = members
        .iter()
        .filter(|m| m.team == enemy_team && m.is_alive && m.carrying_flag)
        .min_by_key(|m| m.client_num);

    let ctx = CtfPlanContext {
        own_status,
        own_base_origin,
        own_flag_origin,
        enemy_base_origin,
        enemy_flag_origin,
        friendly_carrier,
        enemy_carrier,
        strategy,
        preferences,
        now_ms,
    };

    let total_bots = alive_team_bots.len();
    let mut assignments = Vec::with_capacity(total_bots);
    let mut non_carriers = Vec::with_capacity(total_bots);

    // Universal carrier rule (`BotCTFSeekGoals`): any bot carrying the enemy flag
    // always rushes straight back to own home base.
    for &bot in &alive_team_bots {
        if bot.carrying_flag {
            assignments.push(ctx.rush_base(bot.client_num));
        } else {
            non_carriers.push(bot);
        }
    }

    let own_at_base = own_status == FlagStatus::AtBase;
    let enemy_at_base = enemy_status == FlagStatus::AtBase;

    match (own_at_base, enemy_at_base) {
        (true, true) => {
            assign_ctf_both_flags_at_base(total_bots, &non_carriers, &ctx, &mut assignments);
        }
        (true, false) => {
            assign_ctf_enemy_flag_not_at_base(total_bots, &non_carriers, &ctx, &mut assignments);
        }
        (false, true) => {
            assign_ctf_flag_not_at_base(total_bots, &non_carriers, &ctx, &mut assignments);
        }
        (false, false) => {
            assign_ctf_both_flags_not_at_base(total_bots, &non_carriers, &ctx, &mut assignments);
        }
    }

    assignments.sort_by_key(|a| a.client_num);
    assignments
}

/// Emits buddy-group assignments (`BotCreateGroup`): the first member leads on
/// [`TeamGoalType::Patrol`] (if a bot) while every subsequent bot in `group`
/// receives [`TeamGoalType::TeamAccompany`] targeting `group[0]`.
fn emit_tdm_group(group: &[&TeamMemberSnapshot], now_ms: i32, out: &mut Vec<BotRoleAssignment>) {
    let Some((&leader, followers)) = group.split_first() else {
        return;
    };
    if leader.is_bot {
        out.push(BotRoleAssignment::new(
            leader.client_num,
            TeamGoalType::Patrol,
            None,
            leader.origin,
            now_ms,
        ));
    }
    for &follower in followers {
        if follower.is_bot {
            out.push(BotRoleAssignment::new(
                follower.client_num,
                TeamGoalType::TeamAccompany,
                Some(leader.client_num),
                leader.origin,
                now_ms,
            ));
        }
    }
}

/// Assigns Team Deathmatch roles (`BotTeamOrders` in `code/game/ai_team.c`),
/// pairing teammates into [`TeamGoalType::TeamAccompany`] buddy groups and
/// [`TeamGoalType::Patrol`] roamers.
///
/// Grouping by active team size follows `BotTeamOrders`:
/// - `1`: solo [`TeamGoalType::Patrol`] roamer.
/// - `2`: single buddy pair (`[Patrol, TeamAccompany]`).
/// - `3`: one buddy pair plus one free [`TeamGoalType::Patrol`] roamer.
/// - `4`: two buddy pairs.
/// - `5`: one buddy pair plus one three-player fireteam.
/// - `6+`: consecutive pairs with any trailing odd player on [`TeamGoalType::Patrol`].
#[must_use]
pub fn assign_tdm_orders(
    team: Team,
    members: &[TeamMemberSnapshot],
    now_ms: i32,
) -> Vec<BotRoleAssignment> {
    if !team.is_playing_team() {
        return Vec::new();
    }

    let mut teammates: Vec<&TeamMemberSnapshot> = members
        .iter()
        .filter(|m| m.team == team && m.is_alive)
        .collect();
    teammates.sort_by_key(|m| m.client_num);

    if teammates.is_empty() {
        return Vec::new();
    }

    let mut assignments = Vec::with_capacity(teammates.len());
    match teammates.len() {
        1 | 2 => emit_tdm_group(&teammates, now_ms, &mut assignments),
        3..=5 => {
            emit_tdm_group(&teammates[..2], now_ms, &mut assignments);
            emit_tdm_group(&teammates[2..], now_ms, &mut assignments);
        }
        _ => {
            for chunk in teammates.chunks(2) {
                emit_tdm_group(chunk, now_ms, &mut assignments);
            }
        }
    }

    assignments.sort_by_key(|a| a.client_num);
    assignments
}

// ---------------------------------------------------------------------------
// Section 3: Team Chat Command Parser (`code/game/ai_cmd.c` `BotMatchMessage`)
// ---------------------------------------------------------------------------

/// High-level tactical directive parsed from a Quake III Arena team chat line
/// (`code/game/ai_cmd.c` `BotMatchMessage`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TeamChatOrder {
    /// Request for immediate assistance (`MSG_HELP`).
    HelpMe,
    /// Request to escort/follow the sender (`MSG_ACCOMPANY`).
    AccompanyMe,
    /// Order to guard own team base (`MSG_DEFENDKEYAREA`).
    DefendBase,
    /// Order to capture or retrieve the enemy flag (`MSG_GETFLAG`).
    GetFlag,
    /// Order to recover own team's stolen or dropped flag (`MSG_RETURNFLAG`).
    ReturnFlag,
    /// Order to hold/camp the sender's current position (`MSG_CAMP`).
    CampHere,
    /// Order to patrol the arena (`MSG_PATROL`).
    Patrol,
    /// Request for the bot to take point and lead the way (`MSG_LEADTHEWAY`).
    LeadTheWay,
    /// Query asking who the current team leader is (`MSG_WHOISTEAMLAEDER`).
    WhoIsLeader,
    /// Order dismissing the bot from its current team task (`MSG_DISMISS`).
    Dismiss,
    /// Unrecognized message text that does not match a known team directive.
    #[default]
    Unknown,
}

/// Structured result of [`parse_team_chat_order`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ParsedTeamOrder {
    /// Optional target addressee (color-stripped, trimmed, ASCII-lowercased),
    /// or `None` for team-wide broadcasts.
    pub addressee: Option<String>,
    /// Recognized tactical order variant (or [`TeamChatOrder::Unknown`]).
    pub order: TeamChatOrder,
    /// Client slot of the player who sent the message.
    pub sender_client: usize,
}

impl ParsedTeamOrder {
    /// Returns `true` if this order applies to a bot named `bot_name`.
    ///
    /// Broadcast orders (`addressee: None`) match every bot; addressed orders
    /// match case-insensitively after stripping Quake III color escapes,
    /// mirroring `BotAddressedToBot`'s `stristr` matching in `code/game/ai_cmd.c`.
    #[must_use]
    pub fn matches_bot_name(&self, bot_name: &str) -> bool {
        let Some(target) = self.addressee.as_deref() else {
            return true;
        };
        let cleaned_bot = strip_color_codes(bot_name).trim().to_ascii_lowercase();
        if cleaned_bot.is_empty() || target.is_empty() {
            return false;
        }
        cleaned_bot == target
            || cleaned_bot.split_whitespace().any(|word| word == target)
            || (target.len() >= 3 && cleaned_bot.contains(target))
    }
}

/// Context required by [`apply_team_chat_order`] to mutate a bot's assignment
/// and synthesize an authentic Quake III Arena team reply.
#[derive(Clone, Copy, Debug)]
pub struct TeamOrderContext<'a> {
    /// Snapshot of the bot evaluating the incoming chat order.
    pub bot: &'a TeamMemberSnapshot,
    /// Snapshots of all current players in the match (for sender/carrier lookup).
    pub members: &'a [TeamMemberSnapshot],
    /// Current CTF match state supplying base and flag coordinates.
    pub game_state: &'a TeamGameState,
    /// Currently elected team leader client slot for `bot.team`, if any.
    pub team_leader: Option<usize>,
    /// Current server match timestamp in milliseconds.
    pub now_ms: i32,
}

/// Strips Quake III Arena color escape codes (`^0`..`^9`, `^a`..`^z`, `^A`..`^Z`)
/// and chat control characters (`\x19`) from `input` (`Q_CleanStr` semantics).
#[must_use]
pub fn strip_color_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '^'
            && let Some(&next) = chars.peek()
            && next.is_ascii_alphanumeric()
        {
            let _ = chars.next();
            continue;
        }
        if ch == Q3_CHAT_ESCAPE_CHAR {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Ordered table of `(token_phrase, TeamChatOrder)` patterns recognized by
/// [`parse_team_chat_order`].
const CHAT_ORDER_PATTERNS: &[(&[&str], TeamChatOrder)] = &[
    // Team leader queries
    (
        &["who", "is", "the", "team", "leader"],
        TeamChatOrder::WhoIsLeader,
    ),
    (
        &["who's", "the", "team", "leader"],
        TeamChatOrder::WhoIsLeader,
    ),
    (
        &["whos", "the", "team", "leader"],
        TeamChatOrder::WhoIsLeader,
    ),
    (&["who", "is", "team", "leader"], TeamChatOrder::WhoIsLeader),
    (&["who's", "team", "leader"], TeamChatOrder::WhoIsLeader),
    (&["whos", "team", "leader"], TeamChatOrder::WhoIsLeader),
    (&["who", "is", "the", "leader"], TeamChatOrder::WhoIsLeader),
    (&["who's", "the", "leader"], TeamChatOrder::WhoIsLeader),
    (&["whos", "the", "leader"], TeamChatOrder::WhoIsLeader),
    (&["who", "is", "leader"], TeamChatOrder::WhoIsLeader),
    (&["who's", "leader"], TeamChatOrder::WhoIsLeader),
    (&["whos", "leader"], TeamChatOrder::WhoIsLeader),
    // Return flag (checked alongside longer "get ... flag back" variants)
    (&["go", "return", "the", "flag"], TeamChatOrder::ReturnFlag),
    (&["go", "return", "our", "flag"], TeamChatOrder::ReturnFlag),
    (&["go", "return", "flag"], TeamChatOrder::ReturnFlag),
    (&["get", "the", "flag", "back"], TeamChatOrder::ReturnFlag),
    (&["get", "our", "flag", "back"], TeamChatOrder::ReturnFlag),
    (&["get", "my", "flag", "back"], TeamChatOrder::ReturnFlag),
    (&["return", "the", "flag"], TeamChatOrder::ReturnFlag),
    (&["return", "our", "flag"], TeamChatOrder::ReturnFlag),
    (&["return", "my", "flag"], TeamChatOrder::ReturnFlag),
    (&["return", "red", "flag"], TeamChatOrder::ReturnFlag),
    (&["return", "blue", "flag"], TeamChatOrder::ReturnFlag),
    (&["return", "flag"], TeamChatOrder::ReturnFlag),
    (&["recover", "the", "flag"], TeamChatOrder::ReturnFlag),
    (&["recover", "our", "flag"], TeamChatOrder::ReturnFlag),
    (&["recover", "flag"], TeamChatOrder::ReturnFlag),
    (&["retrieve", "the", "flag"], TeamChatOrder::ReturnFlag),
    (&["retrieve", "our", "flag"], TeamChatOrder::ReturnFlag),
    (&["retrieve", "flag"], TeamChatOrder::ReturnFlag),
    // Get enemy flag / offense
    (
        &["go", "get", "the", "enemy", "flag"],
        TeamChatOrder::GetFlag,
    ),
    (&["go", "get", "the", "flag"], TeamChatOrder::GetFlag),
    (&["go", "get", "flag"], TeamChatOrder::GetFlag),
    (&["go", "for", "the", "flag"], TeamChatOrder::GetFlag),
    (&["go", "for", "flag"], TeamChatOrder::GetFlag),
    (&["get", "the", "enemy", "flag"], TeamChatOrder::GetFlag),
    (&["get", "enemy", "flag"], TeamChatOrder::GetFlag),
    (&["get", "their", "flag"], TeamChatOrder::GetFlag),
    (&["get", "the", "flag"], TeamChatOrder::GetFlag),
    (&["get", "red", "flag"], TeamChatOrder::GetFlag),
    (&["get", "blue", "flag"], TeamChatOrder::GetFlag),
    (&["get", "flag"], TeamChatOrder::GetFlag),
    (&["capture", "the", "flag"], TeamChatOrder::GetFlag),
    (&["capture", "flag"], TeamChatOrder::GetFlag),
    (&["cap", "the", "flag"], TeamChatOrder::GetFlag),
    (&["cap", "flag"], TeamChatOrder::GetFlag),
    (&["grab", "the", "flag"], TeamChatOrder::GetFlag),
    (&["grab", "flag"], TeamChatOrder::GetFlag),
    (&["take", "the", "flag"], TeamChatOrder::GetFlag),
    (&["take", "flag"], TeamChatOrder::GetFlag),
    (&["attack", "the", "enemy", "base"], TeamChatOrder::GetFlag),
    (&["attack", "enemy", "base"], TeamChatOrder::GetFlag),
    (&["attack", "their", "base"], TeamChatOrder::GetFlag),
    (&["attack", "base"], TeamChatOrder::GetFlag),
    // Defend base
    (&["go", "defend", "the", "base"], TeamChatOrder::DefendBase),
    (&["go", "defend", "our", "base"], TeamChatOrder::DefendBase),
    (&["go", "defend", "base"], TeamChatOrder::DefendBase),
    (&["defend", "the", "base"], TeamChatOrder::DefendBase),
    (&["defend", "our", "base"], TeamChatOrder::DefendBase),
    (&["defend", "base"], TeamChatOrder::DefendBase),
    (&["defend", "the", "flag"], TeamChatOrder::DefendBase),
    (&["defend", "our", "flag"], TeamChatOrder::DefendBase),
    (&["defend", "flag"], TeamChatOrder::DefendBase),
    (&["guard", "the", "base"], TeamChatOrder::DefendBase),
    (&["guard", "our", "base"], TeamChatOrder::DefendBase),
    (&["guard", "base"], TeamChatOrder::DefendBase),
    (&["guard", "the", "flag"], TeamChatOrder::DefendBase),
    (&["guard", "flag"], TeamChatOrder::DefendBase),
    (&["protect", "the", "base"], TeamChatOrder::DefendBase),
    (&["protect", "base"], TeamChatOrder::DefendBase),
    (&["protect", "the", "flag"], TeamChatOrder::DefendBase),
    (&["protect", "flag"], TeamChatOrder::DefendBase),
    (&["stay", "at", "the", "base"], TeamChatOrder::DefendBase),
    (&["stay", "at", "base"], TeamChatOrder::DefendBase),
    (&["hold", "the", "base"], TeamChatOrder::DefendBase),
    (&["hold", "base"], TeamChatOrder::DefendBase),
    (&["defend"], TeamChatOrder::DefendBase),
    // Accompany / follow
    (&["accompany", "me"], TeamChatOrder::AccompanyMe),
    (&["follow", "me"], TeamChatOrder::AccompanyMe),
    (&["cover", "me"], TeamChatOrder::AccompanyMe),
    (&["escort", "me"], TeamChatOrder::AccompanyMe),
    (&["protect", "me"], TeamChatOrder::AccompanyMe),
    (&["guard", "me"], TeamChatOrder::AccompanyMe),
    (&["stick", "with", "me"], TeamChatOrder::AccompanyMe),
    (&["stay", "with", "me"], TeamChatOrder::AccompanyMe),
    (&["come", "with", "me"], TeamChatOrder::AccompanyMe),
    (&["accompany"], TeamChatOrder::AccompanyMe),
    (&["follow"], TeamChatOrder::AccompanyMe),
    // Help
    (&["i", "need", "help"], TeamChatOrder::HelpMe),
    (&["need", "some", "help"], TeamChatOrder::HelpMe),
    (&["need", "help"], TeamChatOrder::HelpMe),
    (&["need", "backup"], TeamChatOrder::HelpMe),
    (&["help", "me"], TeamChatOrder::HelpMe),
    (&["assist", "me"], TeamChatOrder::HelpMe),
    (&["help"], TeamChatOrder::HelpMe),
    // Camp
    (&["camp", "here"], TeamChatOrder::CampHere),
    (&["camp", "there"], TeamChatOrder::CampHere),
    (&["camp", "at", "base"], TeamChatOrder::CampHere),
    (&["stay", "here"], TeamChatOrder::CampHere),
    (&["hold", "here"], TeamChatOrder::CampHere),
    (&["hold", "this", "position"], TeamChatOrder::CampHere),
    (&["wait", "here"], TeamChatOrder::CampHere),
    (&["camp"], TeamChatOrder::CampHere),
    // Patrol
    (&["go", "patrol"], TeamChatOrder::Patrol),
    (&["patrol", "the", "area"], TeamChatOrder::Patrol),
    (&["patrol", "the", "base"], TeamChatOrder::Patrol),
    (&["patrol"], TeamChatOrder::Patrol),
    // Lead the way
    (&["lead", "the", "way"], TeamChatOrder::LeadTheWay),
    (&["show", "me", "the", "way"], TeamChatOrder::LeadTheWay),
    (&["take", "the", "lead"], TeamChatOrder::LeadTheWay),
    (&["lead", "me"], TeamChatOrder::LeadTheWay),
    (&["you", "lead"], TeamChatOrder::LeadTheWay),
    // Dismiss
    (&["you", "are", "dismissed"], TeamChatOrder::Dismiss),
    (&["you're", "dismissed"], TeamChatOrder::Dismiss),
    (&["youre", "dismissed"], TeamChatOrder::Dismiss),
    (&["cancel", "orders"], TeamChatOrder::Dismiss),
    (&["cancel", "order"], TeamChatOrder::Dismiss),
    (&["free", "to", "roam"], TeamChatOrder::Dismiss),
    (&["stand", "down"], TeamChatOrder::Dismiss),
    (&["at", "ease"], TeamChatOrder::Dismiss),
    (&["as", "you", "were"], TeamChatOrder::Dismiss),
    (&["never", "mind"], TeamChatOrder::Dismiss),
    (&["nevermind"], TeamChatOrder::Dismiss),
    (&["dismissed"], TeamChatOrder::Dismiss),
    (&["dismiss"], TeamChatOrder::Dismiss),
];

/// Broadcast pronouns or courtesy filler words that should never be treated as a
/// single bot's addressee name (`MSG_EVERYONE` in `ai_cmd.c`).
fn is_broadcast_or_filler_word(word: &str) -> bool {
    matches!(
        word,
        "everyone"
            | "everybody"
            | "all"
            | "team"
            | "guys"
            | "folks"
            | "hey"
            | "yo"
            | "hi"
            | "please"
            | "plz"
            | "pls"
            | "ok"
            | "okay"
    )
}

/// Strips outer punctuation from a whitespace-delimited token and ASCII-lowercases it.
fn normalize_token(raw: &str) -> String {
    raw.trim_matches(|c: char| {
        matches!(
            c,
            ',' | ':' | ';' | '!' | '?' | '.' | '"' | '(' | ')' | '[' | ']' | '-'
        )
    })
    .to_ascii_lowercase()
}

/// Parses a classic Quake III Arena team chat directive into a [`ParsedTeamOrder`].
///
/// Strips Quake III `^0`..`^7` (and alphanumeric) color escape codes, matches
/// commands case-insensitively, and separates optional addressee prefixes
/// (e.g., `"^1Sarge ^7follow me"` -> `addressee = Some("sarge")`,
/// `order = TeamChatOrder::AccompanyMe`) from team-wide broadcast commands
/// (e.g., `"defend the base"` -> `addressee = None`).
#[must_use]
pub fn parse_team_chat_order(sender_client: usize, message: &str) -> ParsedTeamOrder {
    let cleaned = strip_color_codes(message);
    let tokens: Vec<String> = cleaned
        .split_whitespace()
        .map(normalize_token)
        .filter(|tok| !tok.is_empty())
        .collect();

    if tokens.is_empty() {
        return ParsedTeamOrder {
            addressee: None,
            order: TeamChatOrder::Unknown,
            sender_client,
        };
    }

    // Find the earliest token index where any known command phrase matches;
    // break ties at the same start index by preferring the longest phrase.
    let mut best_match: Option<(usize, usize, TeamChatOrder)> = None;

    for &(phrase, order) in CHAT_ORDER_PATTERNS {
        let phrase_len = phrase.len();
        if phrase_len > tokens.len() {
            continue;
        }
        for start in 0..=(tokens.len() - phrase_len) {
            let matches_here = tokens[start..start + phrase_len]
                .iter()
                .zip(phrase.iter())
                .all(|(tok, pat)| tok == pat);
            if matches_here {
                let is_better = match best_match {
                    None => true,
                    Some((best_start, best_len, _)) => {
                        start < best_start || (start == best_start && phrase_len > best_len)
                    }
                };
                if is_better {
                    best_match = Some((start, phrase_len, order));
                }
                break;
            }
        }
    }

    let Some((match_start, _, order)) = best_match else {
        return ParsedTeamOrder {
            addressee: None,
            order: TeamChatOrder::Unknown,
            sender_client,
        };
    };

    let addressee = extract_addressee(&tokens[..match_start]);
    ParsedTeamOrder {
        addressee,
        order,
        sender_client,
    }
}

/// Extracts a normalized addressee name from the tokens preceding a matched command,
/// stripping leading greetings and trailing courtesy words and returning `None`
/// for broadcast terms like `"everyone"` or `"team"`.
fn extract_addressee(prefix: &[String]) -> Option<String> {
    if prefix.is_empty() {
        return None;
    }

    let mut start = 0;
    let mut end = prefix.len();
    while start < end && is_broadcast_or_filler_word(&prefix[start]) {
        start += 1;
    }
    while end > start && is_broadcast_or_filler_word(&prefix[end - 1]) {
        end -= 1;
    }

    if start >= end {
        return None;
    }

    Some(prefix[start..end].join(" "))
}

/// Resolves the `(target_client, target_origin)` for a [`TeamChatOrder::ReturnFlag`] directive.
fn resolve_return_flag_target(context: &TeamOrderContext<'_>) -> (Option<usize>, [f32; 3]) {
    let team = context.bot.team;
    let enemy_team = team.other_team();
    let own_status = context
        .game_state
        .flag_status(team)
        .unwrap_or(FlagStatus::AtBase);
    let own_flag_origin = context
        .game_state
        .flag_origin(team)
        .or_else(|| context.game_state.base_origin(team))
        .unwrap_or(context.bot.origin);
    let enemy_base_origin = context
        .game_state
        .base_origin(enemy_team)
        .unwrap_or(own_flag_origin);
    match own_status {
        FlagStatus::Taken => context
            .members
            .iter()
            .filter(|m| m.team == enemy_team && m.is_alive && m.carrying_flag)
            .min_by_key(|m| m.client_num)
            .map_or((None, enemy_base_origin), |carrier| {
                (Some(carrier.client_num), carrier.origin)
            }),
        FlagStatus::Dropped | FlagStatus::AtBase => (None, own_flag_origin),
    }
}

/// Synthesizes a reply to [`TeamChatOrder::WhoIsLeader`] without altering the bot's active role.
fn reply_who_is_leader(order: &ParsedTeamOrder, context: &TeamOrderContext<'_>) -> Option<String> {
    if context.team_leader == Some(context.bot.client_num) {
        return Some("I'm the team leader.".to_owned());
    }
    order.addressee.as_ref()?;
    match context.team_leader {
        Some(leader_id) => {
            let leader_label = context
                .members
                .iter()
                .find(|m| m.client_num == leader_id)
                .map(|m| strip_color_codes(&m.name).trim().to_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("Client {leader_id}"));
            Some(format!("{leader_label} is the team leader."))
        }
        None => Some("We have no team leader.".to_owned()),
    }
}

/// Returns the authentic Quake III Arena confirmation string for a mutating chat order.
const fn chat_order_confirmation(order: TeamChatOrder) -> Option<&'static str> {
    match order {
        TeamChatOrder::HelpMe => Some("On my way to help you."),
        TeamChatOrder::AccompanyMe => Some("Affirmative, following you."),
        TeamChatOrder::DefendBase => Some("Affirmative, defending base."),
        TeamChatOrder::GetFlag => Some("On my way to get the flag."),
        TeamChatOrder::ReturnFlag => Some("On my way to return the flag."),
        TeamChatOrder::CampHere => Some("Affirmative, camping here."),
        TeamChatOrder::Patrol => Some("Affirmative, patrolling the area."),
        TeamChatOrder::LeadTheWay => Some("Follow me, I will lead the way."),
        TeamChatOrder::Dismiss => Some("Acknowledged, returning to free roam."),
        TeamChatOrder::WhoIsLeader | TeamChatOrder::Unknown => None,
    }
}

/// Resolves a mutating team chat order into its new [`BotRoleAssignment`] and
/// authentic confirmation reply string.
fn resolve_mutating_chat_order(
    order: &ParsedTeamOrder,
    sender_origin: [f32; 3],
    context: &TeamOrderContext<'_>,
) -> Option<(BotRoleAssignment, &'static str)> {
    let bot_num = context.bot.client_num;
    let now_ms = context.now_ms;
    let reply = chat_order_confirmation(order.order)?;

    let (role, target_client, target_origin, duration_ms) = match order.order {
        TeamChatOrder::HelpMe | TeamChatOrder::AccompanyMe | TeamChatOrder::LeadTheWay
            if order.sender_client == bot_num =>
        {
            return None;
        }
        TeamChatOrder::HelpMe => (
            TeamGoalType::TeamHelp,
            Some(order.sender_client),
            sender_origin,
            TEAM_HELP_TIME_MS,
        ),
        TeamChatOrder::AccompanyMe => (
            TeamGoalType::TeamAccompany,
            Some(order.sender_client),
            sender_origin,
            TEAM_ACCOMPANY_TIME_MS,
        ),
        TeamChatOrder::DefendBase => {
            let origin = context
                .game_state
                .base_origin(context.bot.team)
                .unwrap_or(context.bot.origin);
            (
                TeamGoalType::DefendKeyArea,
                None,
                origin,
                TEAM_DEFEND_KEY_AREA_TIME_MS,
            )
        }
        TeamChatOrder::GetFlag => {
            let enemy_team = context.bot.team.other_team();
            let origin = context
                .game_state
                .flag_origin(enemy_team)
                .or_else(|| context.game_state.base_origin(enemy_team))
                .unwrap_or(context.bot.origin);
            (TeamGoalType::GetFlag, None, origin, CTF_GET_FLAG_TIME_MS)
        }
        TeamChatOrder::ReturnFlag => {
            let (target_client, origin) = resolve_return_flag_target(context);
            (
                TeamGoalType::ReturnFlag,
                target_client,
                origin,
                CTF_RETURN_FLAG_TIME_MS,
            )
        }
        TeamChatOrder::CampHere => {
            let target_client = (order.sender_client != bot_num).then_some(order.sender_client);
            (
                TeamGoalType::CampOrder,
                target_client,
                sender_origin,
                TEAM_CAMP_TIME_MS,
            )
        }
        TeamChatOrder::Patrol => (
            TeamGoalType::Patrol,
            None,
            context.bot.origin,
            TEAM_PATROL_TIME_MS,
        ),
        TeamChatOrder::LeadTheWay => (
            TeamGoalType::Patrol,
            Some(order.sender_client),
            sender_origin,
            TEAM_LEAD_TIME_MS,
        ),
        TeamChatOrder::Dismiss => (TeamGoalType::None, None, [0.0; 3], 0),
        TeamChatOrder::WhoIsLeader | TeamChatOrder::Unknown => return None,
    };

    let assignment = BotRoleAssignment {
        client_num: bot_num,
        role,
        target_client,
        target_origin,
        assigned_at_ms: now_ms,
        expires_at_ms: now_ms.saturating_add(duration_ms),
    };
    Some((assignment, reply))
}

/// Applies a [`ParsedTeamOrder`] to a bot's [`BotRoleAssignment`] and returns an
/// authentic Quake III Arena team chat confirmation string if the bot accepted
/// or answered the message.
///
/// Returns `None` without modifying `assignment` when:
/// - `order.order` is [`TeamChatOrder::Unknown`],
/// - the order is addressed to a different bot,
/// - the sender is known to be on an opposing team,
/// - the bot is asked to help, accompany, or lead itself, or
/// - the message is a broadcast [`TeamChatOrder::WhoIsLeader`] query and this
///   bot is not the team leader.
pub fn apply_team_chat_order(
    assignment: &mut BotRoleAssignment,
    order: &ParsedTeamOrder,
    context: &TeamOrderContext<'_>,
) -> Option<String> {
    if order.order == TeamChatOrder::Unknown || !order.matches_bot_name(&context.bot.name) {
        return None;
    }

    let sender = context
        .members
        .iter()
        .find(|m| m.client_num == order.sender_client);
    if let Some(sender_member) = sender
        && sender_member.team != context.bot.team
    {
        return None;
    }

    if order.order == TeamChatOrder::WhoIsLeader {
        return reply_who_is_leader(order, context);
    }

    let sender_origin = sender.map_or(context.bot.origin, |m| m.origin);
    let (new_assignment, reply) = resolve_mutating_chat_order(order, sender_origin, context)?;
    *assignment = new_assignment;
    Some(reply.to_owned())
}
