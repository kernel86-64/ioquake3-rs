//! Native Q3UI single-player tier progression, skill selector, postgame, demos,
//! mods, team selection, and add/remove bot menus.
//!
//! Ports the menu logic and state machines from:
//! - `code/q3_ui/ui_splevel.c`, `ui_sparena.c`, and `ui_gameinfo.c`
//!   ([`SpLevelMenuState`], [`SpTier`], [`SpArenaEntry`], [`ArenaMedal`],
//!   [`parse_sp_scores_cvar`], [`format_sp_scores_cvar`], [`record_arena_result`])
//! - `code/q3_ui/ui_spskill.c` ([`SpSkillLevel`], [`SpSkillMenuState`])
//! - `code/q3_ui/ui_sppostgame.c` ([`SpAwardCounts`], [`SpPostgamePhase`], [`SpPostgameState`])
//! - `code/q3_ui/ui_demo2.c` ([`DemoListEntry`], [`DemosMenuState`])
//! - `code/q3_ui/ui_mods.c` ([`ModEntry`], [`ModsMenuState`])
//! - `code/q3_ui/ui_team.c` ([`TeamMenuChoice`], [`TeamMenuEntry`], [`TeamSelectMenuState`])
//! - `code/q3_ui/ui_addbots.c` ([`BotEntry`], [`BotRole`], [`BotTeam`], [`AddBotsMenuState`])
//! - `code/q3_ui/ui_removebots.c` ([`ActiveBotEntry`], [`RemoveBotsMenuState`])

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_shared::{info_value_for_key, q_clean_str};

use crate::gameinfo::UiMemoryPool;
use crate::menus::{
    ArenaEntry, ArenaList, GAMETYPE_BIT_SINGLE_PLAYER, GameType, ItemState, MenuAction,
    MenuInputKey, MenuSound,
};
use crate::qmenu::{
    COLOR_RED, MenuCommon, MenuFramework, MenuItem, MenuKind, QMF_CENTER_JUSTIFY, QMF_GRAYED,
    QMF_PULSEIFFOCUS, TextKind,
};
use crate::types::{UI_CENTER, UI_SMALLFONT};

// ---------------------------------------------------------------------------
// Constants mirrored from code/q3_ui/ui_*.c and bg_public.h
// ---------------------------------------------------------------------------

/// Number of standard single-player arenas per tier (`ARENAS_PER_TIER` in `bg_public.h`).
pub const ARENAS_PER_TIER: usize = 4;

/// Maximum bots loaded from `scripts/bots.txt` and `scripts/*.bot` (`MAX_BOTS`).
pub const MAX_BOTS: usize = 1024;

/// Number of bot rows visible per page in `ui_addbots.c` and `ui_removebots.c`.
pub const BOTS_PER_PAGE: usize = 7;

/// Maximum demos listed by `ui_demo2.c` (`MAX_DEMOS`).
pub const MAX_DEMOS: usize = 1024;

/// Maximum mods listed by `ui_mods.c` (`MAX_MODS`).
pub const MAX_MODS: usize = 64;

/// Worst finishing rank tracked by single-player score cvars (`MAX_SCOREBOARD_CLIENTS`).
pub const MAX_SP_PLACE: i32 = 8;

/// Minimum accuracy percentage required to earn an Accuracy award (`ui_sppostgame.c`).
pub const ACCURACY_AWARD_THRESHOLD: u32 = 50;

/// Default base game directory always pinned first in [`ModsMenuState`].
pub const BASE_GAME_DIR: &str = "baseq3";

/// Default base game display title always pinned first in [`ModsMenuState`].
pub const BASE_GAME_DESCRIPTION: &str = "Quake III Arena";

/// Team menu item ID: Join Red (`ID_JOINRED` in `ui_team.c`).
pub const ID_JOINRED: i32 = 100;
/// Team menu item ID: Join Blue (`ID_JOINBLUE` in `ui_team.c`).
pub const ID_JOINBLUE: i32 = 101;
/// Team menu item ID: Join Game (`ID_JOINGAME` in `ui_team.c`).
pub const ID_JOINGAME: i32 = 102;
/// Team menu item ID: Spectate (`ID_SPECTATE` in `ui_team.c`).
pub const ID_SPECTATE: i32 = 103;

/// Single-player skill menu nightmare announcer sound (`ui_spskill.c`).
pub const NIGHTMARE_SOUND: &str = "sound/misc/nightmare.wav";
/// Single-player skill menu silence sound (`ui_spskill.c`).
pub const SILENCE_SOUND: &str = "sound/misc/silence.wav";

/// Single-player gametype integer value (`GT_SINGLE_PLAYER` in `bg_public.h`).
const GT_SINGLE_PLAYER: i32 = 2;

/// Maximum mod directory length mirrored from `ui_mods.c` (`Q_strncpyz(..., 16)`).
const MAX_MOD_DIR_LEN: usize = 15;
/// Maximum mod description length mirrored from `ui_mods.c` (`Q_strncpyz(..., 48)`).
const MAX_MOD_DESC_LEN: usize = 47;

// ---------------------------------------------------------------------------
// 1. Single-Player Skill, Medals, Awards, Scores & Tier Progression
// ---------------------------------------------------------------------------

/// Single-player bot difficulty levels (`g_spSkill` in `ui_spskill.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpSkillLevel {
    /// Skill level 1: `"I Can Win"`.
    ICanWin = 1,
    /// Skill level 2: `"Bring It On"` (Quake III Arena default).
    #[default]
    BringItOn = 2,
    /// Skill level 3: `"Hurt Me Plenty"`.
    HurtMePlenty = 3,
    /// Skill level 4: `"Hardcore"`.
    Hardcore = 4,
    /// Skill level 5: `"NIGHTMARE!"`.
    Nightmare = 5,
}

impl SpSkillLevel {
    /// All five single-player skill levels in ascending difficulty order.
    pub const ALL: [Self; 5] = [
        Self::ICanWin,
        Self::BringItOn,
        Self::HurtMePlenty,
        Self::Hardcore,
        Self::Nightmare,
    ];

    /// Returns the display label from `ui_spskill.c`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ICanWin => "I Can Win",
            Self::BringItOn => "Bring It On",
            Self::HurtMePlenty => "Hurt Me Plenty",
            Self::Hardcore => "Hardcore",
            Self::Nightmare => "NIGHTMARE!",
        }
    }

    /// Returns the `g_spSkill` integer value (`1..=5`).
    pub const fn cvar_value(self) -> i32 {
        match self {
            Self::ICanWin => 1,
            Self::BringItOn => 2,
            Self::HurtMePlenty => 3,
            Self::Hardcore => 4,
            Self::Nightmare => 5,
        }
    }

    /// Parses a `g_spSkill` integer (`1..=5`), returning `None` when out of range.
    pub const fn from_cvar(value: i32) -> Option<Self> {
        match value {
            1 => Some(Self::ICanWin),
            2 => Some(Self::BringItOn),
            3 => Some(Self::HurtMePlenty),
            4 => Some(Self::Hardcore),
            5 => Some(Self::Nightmare),
            _ => None,
        }
    }

    /// Clamps any integer `g_spSkill` value into `1..=5`, matching `Com_Clamp(1, 5, ...)`
    /// in `ui_spskill.c`.
    pub const fn from_cvar_clamped(value: i32) -> Self {
        match value {
            ..=1 => Self::ICanWin,
            2 => Self::BringItOn,
            3 => Self::HurtMePlenty,
            4 => Self::Hardcore,
            5.. => Self::Nightmare,
        }
    }

    /// Parses `g_spSkill` or falls back to [`Self::BringItOn`], matching `UI_SPLevelMenu_Init`.
    pub const fn from_cvar_or_default(value: i32) -> Self {
        match Self::from_cvar(value) {
            Some(skill) => skill,
            None => Self::BringItOn,
        }
    }

    /// Returns the corresponding single-player score cvar name (`g_spScores1`..`g_spScores5`).
    pub const fn scores_cvar_name(self) -> &'static str {
        match self {
            Self::ICanWin => "g_spScores1",
            Self::BringItOn => "g_spScores2",
            Self::HurtMePlenty => "g_spScores3",
            Self::Hardcore => "g_spScores4",
            Self::Nightmare => "g_spScores5",
        }
    }

    /// Returns the completion badge shader path from `ui_splevel.c` / `ui_spskill.c`.
    pub const fn completion_shader(self) -> &'static str {
        match self {
            Self::ICanWin => "menu/art/level_complete1",
            Self::BringItOn => "menu/art/level_complete2",
            Self::HurtMePlenty => "menu/art/level_complete3",
            Self::Hardcore => "menu/art/level_complete4",
            Self::Nightmare => "menu/art/level_complete5",
        }
    }

    /// Cycles to the next higher difficulty level, wrapping from `Nightmare` to `ICanWin`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::ICanWin => Self::BringItOn,
            Self::BringItOn => Self::HurtMePlenty,
            Self::HurtMePlenty => Self::Hardcore,
            Self::Hardcore => Self::Nightmare,
            Self::Nightmare => Self::ICanWin,
        }
    }

    /// Cycles to the previous lower difficulty level, wrapping from `ICanWin` to `Nightmare`.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::ICanWin => Self::Nightmare,
            Self::BringItOn => Self::ICanWin,
            Self::HurtMePlenty => Self::BringItOn,
            Self::Hardcore => Self::HurtMePlenty,
            Self::Nightmare => Self::Hardcore,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::ICanWin => 0,
            Self::BringItOn => 1,
            Self::HurtMePlenty => 2,
            Self::Hardcore => 3,
            Self::Nightmare => 4,
        }
    }
}

/// Podium medal earned for an arena finishing place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ArenaMedal {
    /// Unplayed or finished outside the top three (`place == 0` or `place > 3`).
    #[default]
    None,
    /// Third-place finish (`place == 3`).
    Bronze,
    /// Second-place finish (`place == 2`).
    Silver,
    /// First-place victory (`place == 1`), required to advance single-player tiers.
    Gold,
}

impl ArenaMedal {
    /// Maps a 1-based arena finishing place into its corresponding [`ArenaMedal`].
    pub const fn from_place(place: i32) -> Self {
        match place {
            1 => Self::Gold,
            2 => Self::Silver,
            3 => Self::Bronze,
            _ => Self::None,
        }
    }

    /// Returns `true` when this medal represents a first-place victory ([`Self::Gold`]).
    pub const fn is_victory(self) -> bool {
        matches!(self, Self::Gold)
    }

    /// Returns a human-readable medal label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Bronze => "Bronze",
            Self::Silver => "Silver",
            Self::Gold => "Gold",
        }
    }
}

/// Cumulative single-player award counts tracked in `g_spAwards` (`ui_sppostgame.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SpAwardCounts {
    /// Accuracy awards (`a0` in `g_spAwards`, awarded at `>= 50%` match accuracy).
    pub accuracy: u32,
    /// Impressive awards (`a1` in `g_spAwards`, two consecutive railgun hits).
    pub impressive: u32,
    /// Excellent awards (`a2` in `g_spAwards`, two frags within two seconds).
    pub excellent: u32,
    /// Gauntlet humiliation awards (`a3` in `g_spAwards`).
    pub gauntlet: u32,
    /// Perfect victory awards (`a5` in `g_spAwards`, winning a match without dying).
    pub perfect: u32,
}

impl SpAwardCounts {
    /// Parses cumulative award counters from a Q3A `g_spAwards` info string
    /// (e.g. `\a0\2\a1\5\a2\1\a3\3\a5\1`).
    #[must_use]
    pub fn parse_cvar(cvar: &str) -> Self {
        let mut counts = Self::default();
        for (key, value) in iter_info_pairs(cvar) {
            let Ok(parsed) = value.parse::<u32>() else {
                continue;
            };
            if key.eq_ignore_ascii_case("a0") {
                counts.accuracy = parsed;
            } else if key.eq_ignore_ascii_case("a1") {
                counts.impressive = parsed;
            } else if key.eq_ignore_ascii_case("a2") {
                counts.excellent = parsed;
            } else if key.eq_ignore_ascii_case("a3") {
                counts.gauntlet = parsed;
            } else if key.eq_ignore_ascii_case("a5") {
                counts.perfect = parsed;
            }
        }
        counts
    }

    /// Formats non-zero award counters into a Q3A `g_spAwards` info string.
    #[must_use]
    pub fn format_cvar(&self) -> String {
        let mut out = String::new();
        let fields = [
            ("a0", self.accuracy),
            ("a1", self.impressive),
            ("a2", self.excellent),
            ("a3", self.gauntlet),
            ("a5", self.perfect),
        ];
        for (key, value) in fields {
            if value > 0 {
                let _ = write!(out, "\\{key}\\{value}");
            }
        }
        out
    }

    /// Applies one match's postgame award statistics using `UI_SPPostgameMenu_f` rules.
    ///
    /// Accuracy awards increment by 1 when `accuracy_percent >= 50`, Perfect increments
    /// by 1 when `perfect > 0`, and Impressive, Excellent, and Gauntlet add directly.
    pub const fn record_match_awards(
        &mut self,
        accuracy_percent: u32,
        impressive: u32,
        excellent: u32,
        gauntlet: u32,
        perfect: u32,
    ) {
        if accuracy_percent >= ACCURACY_AWARD_THRESHOLD {
            self.accuracy = self.accuracy.saturating_add(1);
        }
        self.impressive = self.impressive.saturating_add(impressive);
        self.excellent = self.excellent.saturating_add(excellent);
        self.gauntlet = self.gauntlet.saturating_add(gauntlet);
        if perfect > 0 {
            self.perfect = self.perfect.saturating_add(1);
        }
    }
}

/// Parses best-rank arena entries from a Q3A `g_spScores1`..`g_spScores5` info string.
///
/// Recognizes `\l<arena_num>\<place>` pairs whose `place` is within `1..=8`,
/// deduplicating repeated arena keys (keeping the last occurrence) and returning
/// entries sorted by ascending `arena_num`.
#[must_use]
pub fn parse_sp_scores_cvar(cvar: &str) -> Vec<(usize, i32)> {
    let mut scores: BTreeMap<usize, i32> = BTreeMap::new();
    for (key, value) in iter_info_pairs(cvar) {
        let Some(rest) = key.strip_prefix(['l', 'L']) else {
            continue;
        };
        let Ok(arena_num) = rest.parse::<usize>() else {
            continue;
        };
        let Ok(place) = value.parse::<i32>() else {
            continue;
        };
        if (1..=MAX_SP_PLACE).contains(&place) {
            scores.insert(arena_num, place);
        }
    }
    scores.into_iter().collect()
}

/// Formats `(arena_num, place)` score pairs into a canonical Q3A `g_spScores*` info string.
///
/// Entries with ranks outside `1..=8` are omitted, duplicate arena numbers keep the
/// latest valid entry, and keys are emitted in ascending `arena_num` order
/// (e.g. `\l0\1\l1\2`).
#[must_use]
pub fn format_sp_scores_cvar(entries: &[(usize, i32)]) -> String {
    let mut normalized: BTreeMap<usize, i32> = BTreeMap::new();
    for &(arena_num, place) in entries {
        if (1..=MAX_SP_PLACE).contains(&place) {
            normalized.insert(arena_num, place);
        }
    }
    let mut out = String::new();
    for (arena_num, place) in normalized {
        let _ = write!(out, "\\l{arena_num}\\{place}");
    }
    out
}

/// Records an arena finishing place into `scores`, preserving the best (lowest) rank.
///
/// Mirrors `UI_SetBestScore` in `ui_gameinfo.c`: only places in `1..=8` are recorded,
/// an existing better or equal rank is never overwritten by a worse finish, and
/// `scores` is kept sorted by ascending `arena_num`. Returns the [`ArenaMedal`]
/// corresponding to the arena's best recorded rank after the update.
pub fn record_arena_result(
    scores: &mut Vec<(usize, i32)>,
    arena_num: usize,
    place: i32,
) -> ArenaMedal {
    let valid_place = (1..=MAX_SP_PLACE).contains(&place);
    if let Some((_, existing)) = scores.iter_mut().find(|(num, _)| *num == arena_num) {
        let existing_valid = (1..=MAX_SP_PLACE).contains(existing);
        if valid_place && (!existing_valid || place < *existing) {
            *existing = place;
        }
        return ArenaMedal::from_place(*existing);
    }

    if valid_place {
        scores.push((arena_num, place));
        scores.sort_by_key(|&(num, _)| num);
        ArenaMedal::from_place(place)
    } else {
        ArenaMedal::None
    }
}

/// Single-player campaign tier identifier ordered by progression (`ui_splevel.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpTier {
    /// Training tier (`q3dm0`, `special "Training"`, `trainingTier = -1` in C).
    Training,
    /// Numbered campaign tier (1-based: Tier 1 through Tier 6 in retail Q3A).
    Tier(usize),
    /// Final showdown tier (`q3tourney6`, `special "Final"`, `finalTier` in C).
    Final,
}

impl SpTier {
    /// Returns a human-readable tier heading (`"Training"`, `"Tier 1"`, `"Final"`).
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Training => "Training".to_string(),
            Self::Tier(num) => format!("Tier {num}"),
            Self::Final => "Final".to_string(),
        }
    }
}

/// A single-player arena paired with its `UI_LoadArenas` level index (`num`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpArenaEntry {
    /// Arena level index (`num`) used as the `l<num>` key in `g_spScores1..5`.
    pub arena_num: usize,
    /// Parsed arena metadata from `scripts/arenas.txt` or `scripts/*.arena`.
    pub entry: ArenaEntry,
}

/// Single-player tier selection and progression state (`ui_splevel.c`, `ui_gameinfo.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpLevelMenuState {
    training: Option<SpArenaEntry>,
    tiers: Vec<Vec<SpArenaEntry>>,
    final_arena: Option<SpArenaEntry>,
    scores: [Vec<(usize, i32)>; 5],
    awards: SpAwardCounts,
    skill: SpSkillLevel,
    tier_unlocked: SpTier,
    selected_tier: SpTier,
    selected_arena: usize,
}

impl SpLevelMenuState {
    /// Organizes single-player arenas from `arenas` into Training, numbered 4-map Tiers,
    /// and Final, mirroring `UI_LoadArenas` and `UI_SPLevelMenu`.
    #[must_use]
    pub fn from_arena_list(arenas: &ArenaList) -> Self {
        let mut regular_raw: Vec<ArenaEntry> = Vec::new();
        let mut special_raw: Vec<ArenaEntry> = Vec::new();

        for arena in arenas.entries() {
            if arena.type_bits & GAMETYPE_BIT_SINGLE_PLAYER == 0 {
                continue;
            }
            if arena.special.is_some() {
                special_raw.push(arena.clone());
            } else {
                regular_raw.push(arena.clone());
            }
        }

        // `UI_LoadArenas` trims trailing single-player maps so the count is divisible
        // by `ARENAS_PER_TIER` (4).
        let full_regular = regular_raw.len() - (regular_raw.len() % ARENAS_PER_TIER);
        regular_raw.truncate(full_regular);

        let mut tiers: Vec<Vec<SpArenaEntry>> = Vec::with_capacity(full_regular / ARENAS_PER_TIER);
        for (tier_idx, chunk) in regular_raw
            .as_chunks::<ARENAS_PER_TIER>()
            .0
            .iter()
            .enumerate()
        {
            let tier_entries = chunk
                .iter()
                .enumerate()
                .map(|(slot, entry)| SpArenaEntry {
                    arena_num: tier_idx * ARENAS_PER_TIER + slot,
                    entry: entry.clone(),
                })
                .collect();
            tiers.push(tier_entries);
        }

        let mut training: Option<SpArenaEntry> = None;
        let mut final_arena: Option<SpArenaEntry> = None;
        for (offset, entry) in special_raw.into_iter().enumerate() {
            let arena_num = full_regular + offset;
            if let Some(tag) = entry.special.as_deref() {
                if tag.eq_ignore_ascii_case("training") && training.is_none() {
                    training = Some(SpArenaEntry { arena_num, entry });
                } else if tag.eq_ignore_ascii_case("final") && final_arena.is_none() {
                    final_arena = Some(SpArenaEntry { arena_num, entry });
                }
            }
        }

        let initial_tier = if training.is_some() {
            SpTier::Training
        } else if !tiers.is_empty() {
            SpTier::Tier(1)
        } else {
            SpTier::Final
        };

        let mut state = Self {
            training,
            tiers,
            final_arena,
            scores: [Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            awards: SpAwardCounts::default(),
            skill: SpSkillLevel::default(),
            tier_unlocked: initial_tier,
            selected_tier: initial_tier,
            selected_arena: 0,
        };
        state.recompute_tier_unlocked();
        state.selected_tier = state.tier_unlocked;
        state
    }

    /// Parses raw `scripts/arenas.txt` bytes into an [`SpLevelMenuState`].
    #[must_use]
    pub fn from_arenas_script(buf: &[u8]) -> Self {
        Self::from_arena_list(&ArenaList::from_arenas_script(buf))
    }

    /// Loads `scripts/arenas.txt` and `scripts/*.arena` from `paks` into an [`SpLevelMenuState`].
    #[must_use]
    pub fn from_pak_set(paks: &PakSet) -> Self {
        let mut list = ArenaList::new();
        if let Ok(Some(bytes)) = paks.read_file("scripts/arenas.txt") {
            list.append_arenas_script(&bytes);
        }
        for file in paks.file_list("scripts", ".arena") {
            let path = format!("scripts/{file}");
            if let Ok(Some(bytes)) = paks.read_file(&path) {
                list.append_arenas_script(&bytes);
            }
        }
        Self::from_arena_list(&list)
    }

    /// Returns the special Training arena (`q3dm0`), if present.
    pub const fn training_arena(&self) -> Option<&SpArenaEntry> {
        self.training.as_ref()
    }

    /// Returns the special Final arena (`q3tourney6`), if present.
    pub const fn final_arena(&self) -> Option<&SpArenaEntry> {
        self.final_arena.as_ref()
    }

    /// Returns the number of standard 4-map tiers (6 in retail Quake III Arena).
    pub fn tier_count(&self) -> usize {
        self.tiers.len()
    }

    /// Returns all available tiers in progression order (`Training`, `Tier(1..=N)`, `Final`).
    #[must_use]
    pub fn all_tiers(&self) -> Vec<SpTier> {
        let mut out = Vec::with_capacity(self.tiers.len() + 2);
        if self.training.is_some() {
            out.push(SpTier::Training);
        }
        for num in 1..=self.tiers.len() {
            out.push(SpTier::Tier(num));
        }
        if self.final_arena.is_some() {
            out.push(SpTier::Final);
        }
        out
    }

    /// Returns the slice of arenas belonging to `tier` (1 for Training/Final, 4 for standard tiers).
    pub fn tier_arenas(&self, tier: SpTier) -> &[SpArenaEntry] {
        match tier {
            SpTier::Training => self.training.as_slice(),
            SpTier::Tier(num) => num
                .checked_sub(1)
                .and_then(|idx| self.tiers.get(idx))
                .map_or(&[], Vec::as_slice),
            SpTier::Final => self.final_arena.as_slice(),
        }
    }

    /// Looks up a single-player arena by its `UI_LoadArenas` level number.
    pub fn arena_by_number(&self, arena_num: usize) -> Option<&SpArenaEntry> {
        if let Some(training) = self.training.as_ref()
            && training.arena_num == arena_num
        {
            return Some(training);
        }
        if let Some(final_arena) = self.final_arena.as_ref()
            && final_arena.arena_num == arena_num
        {
            return Some(final_arena);
        }
        let tier_idx = arena_num / ARENAS_PER_TIER;
        let slot = arena_num % ARENAS_PER_TIER;
        self.tiers.get(tier_idx).and_then(|tier| tier.get(slot))
    }

    /// Looks up a single-player arena by short map name (ASCII case-insensitive).
    pub fn arena_by_map(&self, map: &str) -> Option<&SpArenaEntry> {
        if let Some(training) = self.training.as_ref()
            && training.entry.map.eq_ignore_ascii_case(map)
        {
            return Some(training);
        }
        for tier in &self.tiers {
            if let Some(found) = tier
                .iter()
                .find(|arena| arena.entry.map.eq_ignore_ascii_case(map))
            {
                return Some(found);
            }
        }
        if let Some(final_arena) = self.final_arena.as_ref()
            && final_arena.entry.map.eq_ignore_ascii_case(map)
        {
            return Some(final_arena);
        }
        None
    }

    /// Returns the highest tier currently unlocked by the player's recorded victories.
    pub const fn tier_unlocked(&self) -> SpTier {
        self.tier_unlocked
    }

    /// Returns `true` when `tier` exists and is unlocked for play (`tier <= tier_unlocked`).
    pub fn is_tier_unlocked(&self, tier: SpTier) -> bool {
        !self.tier_arenas(tier).is_empty() && tier <= self.tier_unlocked
    }

    /// Returns the tier currently being viewed in the level select screen.
    pub const fn selected_tier(&self) -> SpTier {
        self.selected_tier
    }

    /// Returns the 0-based arena slot selected within [`Self::selected_tier`].
    pub const fn selected_arena_index(&self) -> usize {
        self.selected_arena
    }

    /// Returns the currently selected arena entry, if any.
    pub fn selected_arena(&self) -> Option<&SpArenaEntry> {
        self.tier_arenas(self.selected_tier)
            .get(self.selected_arena)
    }

    /// Returns the currently active single-player difficulty level.
    pub const fn skill(&self) -> SpSkillLevel {
        self.skill
    }

    /// Sets the active single-player difficulty level.
    pub const fn set_skill(&mut self, skill: SpSkillLevel) {
        self.skill = skill;
    }

    /// Returns cumulative single-player award counts (`g_spAwards`).
    pub const fn awards(&self) -> &SpAwardCounts {
        &self.awards
    }

    /// Replaces cumulative single-player award counts.
    pub const fn set_awards(&mut self, awards: SpAwardCounts) {
        self.awards = awards;
    }

    /// Loads score entries for `skill` from a `g_spScores1..5` cvar string and updates
    /// [`Self::tier_unlocked`].
    pub fn load_scores_cvar(&mut self, skill: SpSkillLevel, cvar: &str) {
        self.scores[skill.index()] = parse_sp_scores_cvar(cvar);
        self.recompute_tier_unlocked();
    }

    /// Formats the stored score entries for `skill` into a `g_spScores*` info string.
    #[must_use]
    pub fn scores_cvar(&self, skill: SpSkillLevel) -> String {
        format_sp_scores_cvar(&self.scores[skill.index()])
    }

    /// Returns the stored `(arena_num, place)` pairs for `skill`.
    pub fn scores_for_skill(&self, skill: SpSkillLevel) -> &[(usize, i32)] {
        &self.scores[skill.index()]
    }

    /// Records a match finish on `arena_num` at `skill`, updates [`Self::tier_unlocked`],
    /// and returns the arena's best [`ArenaMedal`] for `skill`.
    pub fn record_result(
        &mut self,
        skill: SpSkillLevel,
        arena_num: usize,
        place: i32,
    ) -> ArenaMedal {
        let medal = record_arena_result(&mut self.scores[skill.index()], arena_num, place);
        self.recompute_tier_unlocked();
        medal
    }

    /// Computes the player's best finishing place and highest skill at that rank across all
    /// five skill cvars, mirroring `UI_GetBestScore` in `ui_gameinfo.c`.
    pub fn best_score(&self, arena_num: usize) -> Option<(i32, SpSkillLevel)> {
        let mut best: Option<(i32, SpSkillLevel)> = None;
        for skill in SpSkillLevel::ALL {
            let Some(&(_, place)) = self.scores[skill.index()]
                .iter()
                .find(|&&(num, _)| num == arena_num)
            else {
                continue;
            };
            if !(1..=MAX_SP_PLACE).contains(&place) {
                continue;
            }
            match best {
                None => best = Some((place, skill)),
                // Matches `skillScore <= bestScore` in `UI_GetBestScore`: equal best rank
                // on a higher skill upgrades the displayed skill badge.
                Some((best_place, _)) if place <= best_place => best = Some((place, skill)),
                Some(_) => {}
            }
        }
        best
    }

    /// Returns the best [`ArenaMedal`] earned on `arena_num` across all five skill levels.
    pub fn best_medal(&self, arena_num: usize) -> ArenaMedal {
        self.best_score(arena_num)
            .map_or(ArenaMedal::None, |(place, _)| ArenaMedal::from_place(place))
    }

    /// Checks whether winning `arena_num` completed its tier, mirroring `UI_TierCompleted`.
    ///
    /// Returns `Some(0)` for Training, `Some(tier_1based)` when all four arenas in a
    /// standard tier have been won (1st place), `Some(tier_count + 1)` for Final, or
    /// `None` if the tier still has un-won arenas.
    pub fn tier_completed(&self, arena_num: usize) -> Option<usize> {
        if let Some(training) = self.training.as_ref()
            && training.arena_num == arena_num
        {
            return self.best_medal(arena_num).is_victory().then_some(0);
        }
        if let Some(final_arena) = self.final_arena.as_ref()
            && final_arena.arena_num == arena_num
        {
            return self
                .best_medal(arena_num)
                .is_victory()
                .then_some(self.tiers.len() + 1);
        }
        let tier_idx = arena_num / ARENAS_PER_TIER;
        let tier = self.tiers.get(tier_idx)?;
        let all_won = tier
            .iter()
            .all(|arena| self.best_medal(arena.arena_num).is_victory());
        all_won.then_some(tier_idx + 1)
    }

    /// Marks every single-player arena won at [`SpSkillLevel::ICanWin`], mirroring `UI_SPUnlock_f`.
    pub fn unlock_all(&mut self) {
        let mut all_nums = Vec::with_capacity(self.tiers.len() * ARENAS_PER_TIER + 2);
        for tier in &self.tiers {
            for arena in tier {
                all_nums.push(arena.arena_num);
            }
        }
        if let Some(training) = self.training.as_ref() {
            all_nums.push(training.arena_num);
        }
        if let Some(final_arena) = self.final_arena.as_ref() {
            all_nums.push(final_arena.arena_num);
        }
        for num in all_nums {
            let _ = record_arena_result(&mut self.scores[SpSkillLevel::ICanWin.index()], num, 1);
        }
        self.recompute_tier_unlocked();
    }

    /// Clears all single-player scores and awards, mirroring `UI_NewGame`.
    pub fn reset_progress(&mut self) {
        for table in &mut self.scores {
            table.clear();
        }
        self.awards = SpAwardCounts::default();
        self.recompute_tier_unlocked();
        self.selected_tier = self.tier_unlocked;
        self.selected_arena = 0;
    }

    /// Switches the viewed tier to `tier` (allowing inspection of locked tiers as in `ui_splevel.c`).
    pub fn select_tier(&mut self, tier: SpTier) -> MenuSound {
        if self.tier_arenas(tier).is_empty() || self.selected_tier == tier {
            return MenuSound::Buzz;
        }
        self.selected_tier = tier;
        self.selected_arena = 0;
        MenuSound::Move
    }

    /// Steps forward to the next tier (`UI_SPLevelMenu_RightArrowEvent`).
    pub fn next_tier(&mut self) -> MenuSound {
        let tiers = self.all_tiers();
        let Some(pos) = tiers.iter().position(|&t| t == self.selected_tier) else {
            return MenuSound::Buzz;
        };
        if let Some(&next) = tiers.get(pos + 1) {
            self.selected_tier = next;
            self.selected_arena = 0;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Steps backward to the previous tier (`UI_SPLevelMenu_LeftArrowEvent`).
    pub fn prev_tier(&mut self) -> MenuSound {
        let tiers = self.all_tiers();
        let Some(pos) = tiers.iter().position(|&t| t == self.selected_tier) else {
            return MenuSound::Buzz;
        };
        if let Some(prev_idx) = pos.checked_sub(1)
            && let Some(&prev) = tiers.get(prev_idx)
        {
            self.selected_tier = prev;
            self.selected_arena = 0;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects arena slot `slot` within [`Self::selected_tier`] (`UI_SPLevelMenu_LevelEvent`).
    pub fn select_arena(&mut self, slot: usize) -> MenuSound {
        let count = self.tier_arenas(self.selected_tier).len();
        if slot >= count {
            return MenuSound::Buzz;
        }
        self.selected_arena = slot;
        MenuSound::Move
    }

    /// Computes the `ui_spSelection` cvar value for the currently selected unlocked arena
    /// (`UI_SPArena_Start`).
    pub fn sp_selection_cvar(&self) -> Option<i32> {
        if !self.is_tier_unlocked(self.selected_tier) {
            return None;
        }
        match self.selected_tier {
            SpTier::Training => Some(-4),
            SpTier::Tier(num) => {
                let tier_zero = num.checked_sub(1)?;
                let level = tier_zero
                    .checked_mul(ARENAS_PER_TIER)?
                    .checked_add(self.selected_arena)?;
                i32::try_from(level).ok()
            }
            SpTier::Final => {
                let level = self.tiers.len().checked_mul(ARENAS_PER_TIER)?;
                i32::try_from(level).ok()
            }
        }
    }

    /// Emits `spmap <mapname>\n` for the currently selected arena when its tier is unlocked.
    ///
    /// Returns `None` if the viewed tier is locked (`ACCESS DENIED` in `ui_splevel.c`) or
    /// contains no arena.
    #[must_use]
    pub fn build_sp_launch_command(&self) -> Option<String> {
        if !self.is_tier_unlocked(self.selected_tier) {
            return None;
        }
        let arena = self.selected_arena()?;
        Some(format!("spmap {}\n", arena.entry.map))
    }

    /// Produces the [`MenuAction`] for pressing Fight on the selected single-player arena.
    #[must_use]
    pub fn launch(&self) -> MenuAction {
        self.build_sp_launch_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd)
            })
    }

    /// Handles keyboard/mouse navigation in the single-player tier selection menu.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Left => MenuAction::PlaySound(self.prev_tier()),
            MenuInputKey::Right => MenuAction::PlaySound(self.next_tier()),
            MenuInputKey::Up => {
                if let Some(prev) = self.selected_arena.checked_sub(1) {
                    MenuAction::PlaySound(self.select_arena(prev))
                } else {
                    MenuAction::PlaySound(MenuSound::Buzz)
                }
            }
            MenuInputKey::Down => MenuAction::PlaySound(self.select_arena(self.selected_arena + 1)),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.launch(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    fn recompute_tier_unlocked(&mut self) {
        if let Some(training) = self.training.as_ref()
            && !self.best_medal(training.arena_num).is_victory()
        {
            self.tier_unlocked = SpTier::Training;
            return;
        }

        for (tier_idx, tier) in self.tiers.iter().enumerate() {
            let tier_complete = tier
                .iter()
                .all(|arena| self.best_medal(arena.arena_num).is_victory());
            if !tier_complete {
                self.tier_unlocked = SpTier::Tier(tier_idx + 1);
                return;
            }
        }

        if self.final_arena.is_some() {
            self.tier_unlocked = SpTier::Final;
        } else if !self.tiers.is_empty() {
            self.tier_unlocked = SpTier::Tier(self.tiers.len());
        } else {
            self.tier_unlocked = SpTier::Training;
        }
    }
}

/// Single-player difficulty selection screen (`code/q3_ui/ui_spskill.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpSkillMenuState {
    arena_map: String,
    skill: SpSkillLevel,
}

impl SpSkillMenuState {
    /// Creates a skill selector for launching `arena_map` initialized at `skill`.
    #[must_use]
    pub fn new(arena_map: impl Into<String>, skill: SpSkillLevel) -> Self {
        Self {
            arena_map: arena_map.into(),
            skill,
        }
    }

    /// Returns the short map name targeted by this skill confirmation screen.
    pub fn arena_map(&self) -> &str {
        &self.arena_map
    }

    /// Returns the currently selected difficulty level.
    pub const fn skill(&self) -> SpSkillLevel {
        self.skill
    }

    /// Selects `skill` and returns the Q3A announcer sound path (`UI_SPSkillMenu_SkillEvent`).
    pub const fn select_skill(&mut self, skill: SpSkillLevel) -> &'static str {
        self.skill = skill;
        match skill {
            SpSkillLevel::Nightmare => NIGHTMARE_SOUND,
            SpSkillLevel::ICanWin
            | SpSkillLevel::BringItOn
            | SpSkillLevel::HurtMePlenty
            | SpSkillLevel::Hardcore => SILENCE_SOUND,
        }
    }

    /// Emits `set g_spSkill <n>\n` for the currently selected difficulty.
    #[must_use]
    pub fn skill_cvar_command(&self) -> String {
        format!("set g_spSkill {}\n", self.skill.cvar_value())
    }

    /// Emits `spmap <mapname>\n` for pressing Fight (`UI_SPSkillMenu_FightEvent`).
    #[must_use]
    pub fn fight_command(&self) -> String {
        format!("spmap {}\n", self.arena_map)
    }

    /// Handles keyboard/mouse navigation in the difficulty selector.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up | MenuInputKey::Left => {
                self.skill = self.skill.prev();
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Down | MenuInputKey::Right => {
                self.skill = self.skill.next();
                MenuAction::PlaySound(MenuSound::Move)
            }
            MenuInputKey::Enter | MenuInputKey::Mouse1 => {
                MenuAction::ExecCommand(self.fight_command())
            }
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }
}

/// Presentation phase of the single-player postgame ceremony (`ui_sppostgame.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SpPostgamePhase {
    /// Phase 1: victory podium and winner announcement.
    #[default]
    Podium,
    /// Phase 2: sequential medal award presentation.
    Awards,
    /// Phase 3: replay / next / menu controls active.
    Complete,
}

/// Single-player postgame ceremony state (`code/q3_ui/ui_sppostgame.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpPostgameState {
    arena_num: usize,
    player_place: i32,
    completed_tier: Option<usize>,
    last_tier: usize,
    phase: SpPostgamePhase,
}

impl SpPostgameState {
    /// Builds postgame state for `arena_num` after finishing in `player_place`.
    #[must_use]
    pub const fn new(
        arena_num: usize,
        player_place: i32,
        completed_tier: Option<usize>,
        last_tier: usize,
    ) -> Self {
        Self {
            arena_num,
            player_place,
            completed_tier,
            last_tier,
            phase: SpPostgamePhase::Podium,
        }
    }

    /// Returns the arena level number that just concluded.
    pub const fn arena_num(&self) -> usize {
        self.arena_num
    }

    /// Returns the player's 1-based finishing place.
    pub const fn player_place(&self) -> i32 {
        self.player_place
    }

    /// Returns the [`ArenaMedal`] earned in this match.
    pub const fn medal(&self) -> ArenaMedal {
        ArenaMedal::from_place(self.player_place)
    }

    /// Returns the current presentation phase.
    pub const fn phase(&self) -> SpPostgamePhase {
        self.phase
    }

    /// Advances the postgame phase on key press (`UI_SPPostgameMenu_MenuKey`).
    ///
    /// Advancing out of [`SpPostgamePhase::Podium`] emits `"abort_podium\n"`.
    pub const fn advance_phase(&mut self) -> Option<&'static str> {
        match self.phase {
            SpPostgamePhase::Podium => {
                self.phase = SpPostgamePhase::Awards;
                Some("abort_podium\n")
            }
            SpPostgamePhase::Awards => {
                self.phase = SpPostgamePhase::Complete;
                None
            }
            SpPostgamePhase::Complete => None,
        }
    }

    /// Command emitted by the Replay button (`UI_SPPostgameMenu_AgainEvent`).
    pub const fn again_command() -> &'static str {
        "map_restart 0\n"
    }

    /// Command emitted by the Menu button (`UI_SPPostgameMenu_MenuEvent`).
    pub const fn menu_command() -> &'static str {
        "disconnect; levelselect\n"
    }

    /// Returns the tier-completion cinematic command when finishing a tier unlocks a video
    /// (`UI_SPPostgameMenu_MenuDraw`).
    #[must_use]
    pub fn cinematic_command(&self) -> Option<String> {
        let won = self.completed_tier?;
        if won == self.last_tier {
            Some("disconnect; cinematic end.RoQ\n".to_string())
        } else {
            Some(format!("disconnect; cinematic tier{}.RoQ\n", won + 1))
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Demos Browser (`code/q3_ui/ui_demo2.c`)
// ---------------------------------------------------------------------------

/// One playable demo file entry discovered in `demos/` (`ui_demo2.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoListEntry {
    /// Demo basename including extension (e.g. `"four.dm_68"`).
    pub filename: String,
    /// Extensionless demo name passed to `demo "<name>"` (e.g. `"four"`).
    pub display_name: String,
    /// Numeric network protocol suffix after `.dm_` (e.g. `"68"`).
    pub protocol: String,
}

impl DemoListEntry {
    /// Parses a demo filename or path (e.g. `"four.dm_68"` or `"demos/four.dm_68"`)
    /// matching Q3A's `.dm_<protocol>` demo extension (`DEMOEXT` in `q_shared.h`).
    #[must_use]
    pub fn parse_filename(raw: &str) -> Option<Self> {
        let normalized: String = raw
            .trim()
            .chars()
            .map(|ch| if ch == '\\' { '/' } else { ch })
            .collect();
        let basename = normalized.rsplit('/').next()?.trim();
        if basename.is_empty() {
            return None;
        }
        let (stem, ext) = basename.rsplit_once('.')?;
        if stem.is_empty() || ext.len() <= 3 || !ext[..3].eq_ignore_ascii_case("dm_") {
            return None;
        }
        let protocol = &ext[3..];
        if protocol.is_empty() || !protocol.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self {
            filename: basename.to_string(),
            display_name: stem.to_string(),
            protocol: protocol.to_string(),
        })
    }
}

/// State of the Quake III Arena demos browser (`code/q3_ui/ui_demo2.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DemosMenuState {
    entries: Vec<DemoListEntry>,
    selected: usize,
}

impl DemosMenuState {
    /// Creates a demos browser from prepared entries, deduplicated and sorted deterministically.
    #[must_use]
    pub fn new(mut entries: Vec<DemoListEntry>) -> Self {
        entries.sort_by(|a, b| {
            cmp_ascii_ignore_case(&a.display_name, &b.display_name)
                .then_with(|| cmp_protocol_str(&a.protocol, &b.protocol))
                .then_with(|| cmp_ascii_ignore_case(&a.filename, &b.filename))
                .then_with(|| a.filename.cmp(&b.filename))
        });
        let mut seen: BTreeSet<String> = BTreeSet::new();
        entries.retain(|entry| seen.insert(entry.filename.to_ascii_lowercase()));
        entries.truncate(MAX_DEMOS);
        Self {
            entries,
            selected: 0,
        }
    }

    /// Parses demo filenames (such as `"demos/four.dm_68"` or `"four.dm_68"`) into a browser.
    #[must_use]
    pub fn from_filenames(filenames: &[&str]) -> Self {
        let entries = filenames
            .iter()
            .filter_map(|name| DemoListEntry::parse_filename(name))
            .collect();
        Self::new(entries)
    }

    /// Discovers all `demos/*.dm_*` demo files in `paks` in deterministic order.
    #[must_use]
    pub fn from_pak_set(paks: &PakSet) -> Self {
        let files = paks.file_list("demos", "");
        let entries = files
            .iter()
            .filter_map(|name| DemoListEntry::parse_filename(name))
            .collect();
        Self::new(entries)
    }

    /// Discovers `demos/*.dm_<protocol>` demo files matching a specific protocol version
    /// (such as `68`, matching `com_protocol` in `ui_demo2.c`).
    #[must_use]
    pub fn from_pak_set_for_protocol(paks: &PakSet, protocol: u32) -> Self {
        let ext = format!(".dm_{protocol}");
        let files = paks.file_list("demos", &ext);
        let entries = files
            .iter()
            .filter_map(|name| DemoListEntry::parse_filename(name))
            .collect();
        Self::new(entries)
    }

    /// Returns all discovered demo entries in sorted order.
    pub fn entries(&self) -> &[DemoListEntry] {
        &self.entries
    }

    /// Returns the number of discovered demos.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no playable demos were discovered (`"No Demos Found."`).
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the 0-based index of the selected demo, or `None` when the list is empty.
    pub fn selected_index(&self) -> Option<usize> {
        (!self.entries.is_empty()).then_some(self.selected)
    }

    /// Returns the currently selected demo entry, if any.
    pub fn selected(&self) -> Option<&DemoListEntry> {
        self.entries.get(self.selected)
    }

    /// Selects a demo entry by 0-based index.
    pub fn select_index(&mut self, index: usize) -> MenuSound {
        if index < self.entries.len() {
            self.selected = index;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects a demo by exact filename (e.g. `"four.dm_68"`) or display name (e.g. `"four"`),
    /// ASCII case-insensitively. When multiple protocols share a display name, selects the
    /// highest numeric protocol.
    pub fn select_by_name(&mut self, name: &str) -> Option<usize> {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|entry| entry.filename.eq_ignore_ascii_case(name))
        {
            self.selected = pos;
            return Some(pos);
        }
        let best = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.display_name.eq_ignore_ascii_case(name))
            .max_by(|(_, a), (_, b)| cmp_protocol_str(&a.protocol, &b.protocol))
            .map(|(idx, _)| idx)?;
        self.selected = best;
        Some(best)
    }

    /// Advances selection to the next demo (`ScrollList_Key`).
    pub fn select_next(&mut self) -> MenuSound {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Moves selection to the previous demo (`ScrollList_Key`).
    pub fn select_prev(&mut self) -> MenuSound {
        if let Some(prev) = self.selected.checked_sub(1)
            && !self.entries.is_empty()
        {
            self.selected = prev;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Emits `demo "<name>"\n` for the currently selected demo, or `None` when empty.
    #[must_use]
    pub fn play_command(&self) -> Option<String> {
        self.selected()
            .map(|entry| format!("demo \"{}\"\n", entry.display_name))
    }

    /// Produces the [`MenuAction`] for pressing Play on the selected demo.
    #[must_use]
    pub fn play(&self) -> MenuAction {
        self.play_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd)
            })
    }

    /// Handles keyboard/mouse navigation in the demos browser.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up | MenuInputKey::Left => MenuAction::PlaySound(self.select_prev()),
            MenuInputKey::Down | MenuInputKey::Right => MenuAction::PlaySound(self.select_next()),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.play(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Mods Browser (`code/q3_ui/ui_mods.c`)
// ---------------------------------------------------------------------------

/// One selectable game modification entry in [`ModsMenuState`] (`ui_mods.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModEntry {
    /// Mod directory name passed to `fs_game` (e.g. `"baseq3"`, `"missionpack"`).
    pub dir_name: String,
    /// Human-readable title from `description.txt` (e.g. `"Quake III Arena"`).
    pub description: String,
}

impl ModEntry {
    /// Creates the canonical base Quake III Arena mod entry (`baseq3` / `"Quake III Arena"`).
    #[must_use]
    pub fn baseq3() -> Self {
        Self {
            dir_name: BASE_GAME_DIR.to_string(),
            description: BASE_GAME_DESCRIPTION.to_string(),
        }
    }
}

/// State of the Quake III Arena mods browser (`code/q3_ui/ui_mods.c`).
///
/// Always keeps `"baseq3"` / `"Quake III Arena"` pinned at index 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModsMenuState {
    entries: Vec<ModEntry>,
    selected: usize,
}

impl Default for ModsMenuState {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl ModsMenuState {
    /// Creates a mods browser with `"baseq3"` / `"Quake III Arena"` pinned first, followed by
    /// deduplicated, deterministically sorted `extra_mods` (up to [`MAX_MODS`]).
    #[must_use]
    pub fn new(extra_mods: Vec<ModEntry>) -> Self {
        let mut extras: Vec<ModEntry> = extra_mods
            .into_iter()
            .filter_map(|entry| {
                let dir = truncate_chars(entry.dir_name.trim(), MAX_MOD_DIR_LEN);
                if dir.is_empty() || dir.eq_ignore_ascii_case(BASE_GAME_DIR) {
                    return None;
                }
                let raw_desc = entry.description.trim();
                let desc = if raw_desc.is_empty() {
                    dir.clone()
                } else {
                    truncate_chars(raw_desc, MAX_MOD_DESC_LEN)
                };
                Some(ModEntry {
                    dir_name: dir,
                    description: desc,
                })
            })
            .collect();

        extras.sort_by(|a, b| {
            cmp_ascii_ignore_case(&a.dir_name, &b.dir_name)
                .then_with(|| a.dir_name.cmp(&b.dir_name))
        });

        let mut seen: BTreeSet<String> = BTreeSet::new();
        seen.insert(BASE_GAME_DIR.to_string());
        extras.retain(|entry| seen.insert(entry.dir_name.to_ascii_lowercase()));

        let mut entries = Vec::with_capacity(1 + extras.len().min(MAX_MODS - 1));
        entries.push(ModEntry::baseq3());
        entries.extend(extras.into_iter().take(MAX_MODS - 1));

        Self {
            entries,
            selected: 0,
        }
    }

    /// Scans a Quake III installation directory for mod subdirectories containing
    /// `description.txt` or `.pk3` archives, mirroring `FS_GetModList` and `UI_Mods_LoadMods`.
    #[must_use]
    pub fn from_install_dir(root: &Path) -> Self {
        let Ok(read_dir) = fs::read_dir(root) else {
            return Self::default();
        };

        let mut discovered = Vec::new();
        for dir_entry in read_dir.flatten() {
            let path = dir_entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if dir_name.starts_with('.') || dir_name.eq_ignore_ascii_case(BASE_GAME_DIR) {
                continue;
            }
            let desc_path = path.join("description.txt");
            let description = if let Ok(raw) = fs::read_to_string(&desc_path) {
                raw.lines()
                    .next()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .unwrap_or(dir_name)
                    .to_string()
            } else if dir_has_pk3(&path) {
                dir_name.to_string()
            } else {
                continue;
            };
            discovered.push(ModEntry {
                dir_name: dir_name.to_string(),
                description,
            });
        }
        Self::new(discovered)
    }

    /// Returns all listed mods starting with `baseq3` / `"Quake III Arena"`.
    pub fn entries(&self) -> &[ModEntry] {
        &self.entries
    }

    /// Returns the number of available mod entries (always at least 1).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Always returns `false` because `"baseq3"` is always present.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the 0-based index of the currently selected mod.
    pub const fn selected_index(&self) -> usize {
        self.selected
    }

    /// Returns the currently selected [`ModEntry`].
    pub fn selected(&self) -> Option<&ModEntry> {
        self.entries.get(self.selected)
    }

    /// Selects a mod entry by 0-based index.
    pub fn select_index(&mut self, index: usize) -> MenuSound {
        if index < self.entries.len() {
            self.selected = index;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects a mod entry by `dir_name` (ASCII case-insensitive).
    pub fn select_by_dir(&mut self, dir_name: &str) -> Option<usize> {
        let pos = self
            .entries
            .iter()
            .position(|entry| entry.dir_name.eq_ignore_ascii_case(dir_name))?;
        self.selected = pos;
        Some(pos)
    }

    /// Advances selection to the next mod entry.
    pub fn select_next(&mut self) -> MenuSound {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Moves selection to the previous mod entry.
    pub fn select_prev(&mut self) -> MenuSound {
        if let Some(prev) = self.selected.checked_sub(1) {
            self.selected = prev;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Emits `set fs_game <dir>; vid_restart\n` for the currently selected mod.
    #[must_use]
    pub fn load_mod_command(&self) -> String {
        let dir = self
            .selected()
            .map_or(BASE_GAME_DIR, |entry| entry.dir_name.as_str());
        format!("set fs_game {dir}; vid_restart\n")
    }

    /// Produces the [`MenuAction`] for loading the currently selected mod.
    #[must_use]
    pub fn activate_selected(&self) -> MenuAction {
        MenuAction::ExecCommand(self.load_mod_command())
    }

    /// Handles keyboard/mouse navigation in the mods browser.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up => MenuAction::PlaySound(self.select_prev()),
            MenuInputKey::Down => MenuAction::PlaySound(self.select_next()),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.activate_selected(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Left | MenuInputKey::Right | MenuInputKey::Char(_) => MenuAction::None,
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Team Selection (`code/q3_ui/ui_team.c`)
// ---------------------------------------------------------------------------

/// Selectable team / join actions in the in-game team menu (`code/q3_ui/ui_team.c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TeamMenuChoice {
    /// Join the Red team (`ID_JOINRED` -> `"cmd team red\n"`).
    JoinRed,
    /// Join the Blue team (`ID_JOINBLUE` -> `"cmd team blue\n"`).
    JoinBlue,
    /// Join a free-for-all or tournament game (`ID_JOINGAME` -> `"cmd team free\n"`).
    JoinGame,
    /// Join spectators (`ID_SPECTATE` -> `"cmd team spectator\n"`).
    Spectate,
}

impl TeamMenuChoice {
    /// All four choices in top-to-bottom menu order from `TeamMain_MenuInit`.
    pub const ALL: [Self; 4] = [
        Self::JoinRed,
        Self::JoinBlue,
        Self::JoinGame,
        Self::Spectate,
    ];

    /// Returns the C `ID_*` identifier from `ui_team.c`.
    pub const fn id(self) -> i32 {
        match self {
            Self::JoinRed => ID_JOINRED,
            Self::JoinBlue => ID_JOINBLUE,
            Self::JoinGame => ID_JOINGAME,
            Self::Spectate => ID_SPECTATE,
        }
    }

    /// Returns the menu label string from `ui_team.c`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::JoinRed => "JOIN RED",
            Self::JoinBlue => "JOIN BLUE",
            Self::JoinGame => "JOIN GAME",
            Self::Spectate => "SPECTATE",
        }
    }

    /// Returns the Quake III client command emitted when this option is activated.
    pub const fn command(self) -> &'static str {
        match self {
            Self::JoinRed => "cmd team red\n",
            Self::JoinBlue => "cmd team blue\n",
            Self::JoinGame => "cmd team free\n",
            Self::Spectate => "cmd team spectator\n",
        }
    }
}

/// Positioned entry in [`TeamSelectMenuState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TeamMenuEntry {
    /// Logical team choice.
    pub choice: TeamMenuChoice,
    /// Virtual 640x480 X coordinate (`320`).
    pub x: i32,
    /// Virtual 640x480 Y coordinate (`194`, stepping by `20`).
    pub y: i32,
    /// Display string (`"JOIN RED"`, `"JOIN BLUE"`, `"JOIN GAME"`, `"SPECTATE"`).
    pub label: &'static str,
    /// Interactive availability (`Enabled` or `Grayed`).
    pub state: ItemState,
}

/// Team mode classification for [`TeamSelectMenuState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TeamRuleSet {
    /// Non-team game (`GT_FFA`, `GT_TOURNAMENT`, `GT_SINGLE_PLAYER`): Red/Blue grayed.
    Individual,
    /// Team game (`GT_TEAM`, `GT_CTF`): `JoinGame` grayed.
    TeamBased,
}

/// State of the Quake III Arena team selection overlay (`code/q3_ui/ui_team.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamSelectMenuState {
    entries: [TeamMenuEntry; 4],
    cursor: usize,
}

impl TeamSelectMenuState {
    /// Creates a team selection menu with item states configured for `gametype`.
    ///
    /// Enables `JoinRed`/`JoinBlue` only for Team Deathmatch and Capture the Flag,
    /// and enables `JoinGame` only for Free For All and Tournament; `Spectate` is
    /// always enabled.
    #[must_use]
    pub fn new(gametype: GameType) -> Self {
        let rules = match gametype {
            GameType::FreeForAll | GameType::Tournament => TeamRuleSet::Individual,
            GameType::TeamDeathmatch | GameType::CaptureTheFlag => TeamRuleSet::TeamBased,
        };
        Self::from_rules(rules)
    }

    /// Creates a team selection menu from a raw `g_gametype` integer (`GT_*`),
    /// including `GT_SINGLE_PLAYER` (`2`) as non-team.
    #[must_use]
    pub fn from_gametype_cvar(g_gametype: i32) -> Self {
        let rules = match g_gametype {
            0 | 1 | GT_SINGLE_PLAYER => TeamRuleSet::Individual,
            _ => TeamRuleSet::TeamBased,
        };
        Self::from_rules(rules)
    }

    /// Creates a team selection menu from a `CS_SERVERINFO` info string (`TeamMain_MenuInit`).
    #[must_use]
    pub fn from_server_info(server_info: &[u8]) -> Self {
        let gametype = info_string_field(server_info, b"g_gametype")
            .parse::<i32>()
            .unwrap_or(0);
        Self::from_gametype_cvar(gametype)
    }

    fn from_rules(rules: TeamRuleSet) -> Self {
        let state_for = |choice: TeamMenuChoice| match (rules, choice) {
            (TeamRuleSet::Individual, TeamMenuChoice::JoinRed | TeamMenuChoice::JoinBlue)
            | (TeamRuleSet::TeamBased, TeamMenuChoice::JoinGame) => ItemState::Grayed,
            _ => ItemState::Enabled,
        };

        let entries = [
            TeamMenuEntry {
                choice: TeamMenuChoice::JoinRed,
                x: 320,
                y: 194,
                label: TeamMenuChoice::JoinRed.label(),
                state: state_for(TeamMenuChoice::JoinRed),
            },
            TeamMenuEntry {
                choice: TeamMenuChoice::JoinBlue,
                x: 320,
                y: 214,
                label: TeamMenuChoice::JoinBlue.label(),
                state: state_for(TeamMenuChoice::JoinBlue),
            },
            TeamMenuEntry {
                choice: TeamMenuChoice::JoinGame,
                x: 320,
                y: 234,
                label: TeamMenuChoice::JoinGame.label(),
                state: state_for(TeamMenuChoice::JoinGame),
            },
            TeamMenuEntry {
                choice: TeamMenuChoice::Spectate,
                x: 320,
                y: 254,
                label: TeamMenuChoice::Spectate.label(),
                state: state_for(TeamMenuChoice::Spectate),
            },
        ];

        let cursor = entries
            .iter()
            .position(|entry| entry.state == ItemState::Enabled)
            .unwrap_or(0);

        Self { entries, cursor }
    }

    /// Returns all four team entries in top-to-bottom layout order.
    pub const fn entries(&self) -> &[TeamMenuEntry; 4] {
        &self.entries
    }

    /// Returns whether `choice` is [`ItemState::Enabled`] or [`ItemState::Grayed`].
    pub const fn item_state(&self, choice: TeamMenuChoice) -> ItemState {
        self.entries[choice_index(choice)].state
    }

    /// Returns `true` when `choice` can be selected and activated in the current gametype.
    pub const fn is_enabled(&self, choice: TeamMenuChoice) -> bool {
        matches!(self.item_state(choice), ItemState::Enabled)
    }

    /// Returns the currently highlighted [`TeamMenuChoice`].
    pub const fn selected(&self) -> TeamMenuChoice {
        self.entries[self.cursor].choice
    }

    /// Moves focus to `choice` if enabled, returning [`MenuSound::Move`] or [`MenuSound::Buzz`].
    pub const fn select(&mut self, choice: TeamMenuChoice) -> MenuSound {
        let idx = choice_index(choice);
        if matches!(self.entries[idx].state, ItemState::Grayed) {
            return MenuSound::Buzz;
        }
        self.cursor = idx;
        MenuSound::Move
    }

    /// Returns the console command for `choice` if it is enabled in this gametype, else `None`.
    pub const fn command_for(&self, choice: TeamMenuChoice) -> Option<&'static str> {
        if self.is_enabled(choice) {
            Some(choice.command())
        } else {
            None
        }
    }

    /// Returns the console command for the currently highlighted choice, if enabled.
    pub const fn selected_command(&self) -> Option<&'static str> {
        self.command_for(self.selected())
    }

    /// Activates the currently highlighted team option.
    #[must_use]
    pub fn activate_selected(&self) -> MenuAction {
        self.selected_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd.to_string())
            })
    }

    /// Handles keyboard/mouse navigation, skipping grayed entries with wrap-around.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up => self.step_cursor(StepDirection::Backward),
            MenuInputKey::Down => self.step_cursor(StepDirection::Forward),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.activate_selected(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Left | MenuInputKey::Right | MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    /// Builds a non-fullscreen [`MenuFramework`] mirroring `TeamMain_MenuInit`.
    #[must_use]
    pub fn to_menu_framework(&self) -> MenuFramework {
        let mut framework = MenuFramework::new(false, false, true);
        let style = UI_CENTER | UI_SMALLFONT;
        for entry in &self.entries {
            let mut flags = QMF_CENTER_JUSTIFY | QMF_PULSEIFFOCUS;
            if entry.state == ItemState::Grayed {
                flags |= QMF_GRAYED;
            }
            let item = MenuItem {
                common: MenuCommon {
                    id: entry.choice.id(),
                    name: String::new(),
                    x: entry.x,
                    y: entry.y,
                    flags,
                    ..MenuCommon::default()
                },
                kind: MenuKind::Text {
                    string: entry.label.to_string(),
                    style,
                    color: COLOR_RED,
                    text_kind: TextKind::Proportional,
                },
                callback: None,
                statusbar: None,
            };
            let _ = framework.add_item(item);
        }
        if let Ok(cursor) = i32::try_from(self.cursor) {
            let _ = framework.set_cursor(cursor);
        }
        framework
    }

    fn step_cursor(&mut self, direction: StepDirection) -> MenuAction {
        let len = self.entries.len();
        for offset in 1..=len {
            let candidate = match direction {
                StepDirection::Forward => (self.cursor + offset) % len,
                StepDirection::Backward => (self.cursor + len - offset) % len,
            };
            if self.entries[candidate].state == ItemState::Enabled {
                if candidate == self.cursor {
                    return MenuAction::None;
                }
                self.cursor = candidate;
                return MenuAction::PlaySound(MenuSound::Move);
            }
        }
        MenuAction::None
    }
}

const fn choice_index(choice: TeamMenuChoice) -> usize {
    match choice {
        TeamMenuChoice::JoinRed => 0,
        TeamMenuChoice::JoinBlue => 1,
        TeamMenuChoice::JoinGame => 2,
        TeamMenuChoice::Spectate => 3,
    }
}

// ---------------------------------------------------------------------------
// 5. Add / Remove Bot Menus (`code/q3_ui/ui_addbots.c`, `ui_removebots.c`)
// ---------------------------------------------------------------------------

/// Campaign tier role tagged on bots in `scripts/bots.txt`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BotRole {
    /// Standard arena opponent.
    #[default]
    Challenger,
    /// Tier boss marked with `arenaLord 1` (Sarge, Hunter, Klesk, Anarki, Uriel, Xaero).
    ArenaLord,
}

/// Parsed bot character entry from `scripts/bots.txt` or `scripts/*.bot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotEntry {
    /// Bot roster name passed to `addbot` (e.g. `"Sarge"`, `"Visor"`, `"Xaero"`).
    pub name: String,
    /// Player model/skin identifier (e.g. `"sarge"`, `"major/daemia"`).
    pub model: String,
    /// Bot AI character definition file (e.g. `"bots/sarge_c.c"`).
    pub aifile: String,
    /// Optional color-coded fun display name (`funname`, e.g. `"^1A^2n^3a^4r^5k^6i"`).
    pub funname: Option<String>,
    /// Whether this bot is tagged as an arena lord (`arenaLord 1`).
    pub role: BotRole,
}

/// Team assignment selectable when adding a bot (`ui_addbots.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BotTeam {
    /// Non-team game (`"Free"` / `"free"`).
    #[default]
    Free,
    /// Red team (`"Red"` / `"red"`).
    Red,
    /// Blue team (`"Blue"` / `"blue"`).
    Blue,
}

impl BotTeam {
    /// Returns the display label from `teamNames1` / `teamNames2` in `ui_addbots.c`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::Red => "Red",
            Self::Blue => "Blue",
        }
    }

    /// Returns the lowercase team token passed to the `addbot` console command.
    pub const fn command_token(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Red => "red",
            Self::Blue => "blue",
        }
    }
}

/// Parses bot definitions from raw `scripts/bots.txt` or `scripts/*.bot` bytes
/// using [`UiMemoryPool::ui_parse_infos`].
#[must_use]
pub fn parse_bots_script(buf: &[u8]) -> Vec<BotEntry> {
    let mut pool = UiMemoryPool::new();
    let _ = pool.ui_parse_infos(buf, MAX_BOTS);
    let mut bots = Vec::with_capacity(pool.infos.len());
    for info in &pool.infos {
        let name = info_string_field(info, b"name");
        if name.is_empty() {
            continue;
        }
        let model = info_string_field(info, b"model");
        let aifile = info_string_field(info, b"aifile");
        let fun_raw = info_string_field(info, b"funname");
        let funname = (!fun_raw.is_empty()).then_some(fun_raw);
        let role = if info_string_field(info, b"arenaLord")
            .parse::<i32>()
            .unwrap_or(0)
            != 0
        {
            BotRole::ArenaLord
        } else {
            BotRole::Challenger
        };
        bots.push(BotEntry {
            name,
            model,
            aifile,
            funname,
            role,
        });
    }
    bots
}

/// State of the in-game Add Bots menu (`code/q3_ui/ui_addbots.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddBotsMenuState {
    bots: Vec<BotEntry>,
    gametype: GameType,
    skill: SpSkillLevel,
    team: BotTeam,
    base_index: usize,
    selected_slot: usize,
}

impl AddBotsMenuState {
    /// Creates an Add Bots menu with `bots` sorted alphabetically (case-insensitive),
    /// matching `UI_AddBotsMenu_GetSortedBotNums`.
    #[must_use]
    pub fn new(mut bots: Vec<BotEntry>, gametype: GameType) -> Self {
        bots.sort_by(|a, b| {
            cmp_ascii_ignore_case(&a.name, &b.name).then_with(|| a.name.cmp(&b.name))
        });
        let mut seen: BTreeSet<String> = BTreeSet::new();
        bots.retain(|bot| seen.insert(bot.name.to_ascii_lowercase()));
        bots.truncate(MAX_BOTS);

        let team = default_bot_team(gametype);
        Self {
            bots,
            gametype,
            skill: SpSkillLevel::default(),
            team,
            base_index: 0,
            selected_slot: 0,
        }
    }

    /// Parses raw `scripts/bots.txt` bytes into an [`AddBotsMenuState`].
    #[must_use]
    pub fn from_bots_script(buf: &[u8], gametype: GameType) -> Self {
        Self::new(parse_bots_script(buf), gametype)
    }

    /// Loads `scripts/bots.txt` and `scripts/*.bot` from `paks`, matching `UI_LoadBots`.
    #[must_use]
    pub fn from_pak_set(paks: &PakSet, gametype: GameType) -> Self {
        let mut bots = Vec::new();
        if let Ok(Some(bytes)) = paks.read_file("scripts/bots.txt") {
            bots.extend(parse_bots_script(&bytes));
        }
        for file in paks.file_list("scripts", ".bot") {
            let path = format!("scripts/{file}");
            if let Ok(Some(bytes)) = paks.read_file(&path) {
                bots.extend(parse_bots_script(&bytes));
            }
        }
        Self::new(bots, gametype)
    }

    /// Returns all sorted bot entries.
    pub fn bots(&self) -> &[BotEntry] {
        &self.bots
    }

    /// Returns the total number of loaded bots.
    pub fn len(&self) -> usize {
        self.bots.len()
    }

    /// Returns `true` when no bots were loaded.
    pub fn is_empty(&self) -> bool {
        self.bots.is_empty()
    }

    /// Returns the match gametype governing team selection (`Free` vs `Red`/`Blue`).
    pub const fn gametype(&self) -> GameType {
        self.gametype
    }

    /// Updates the match gametype and normalizes the selected [`BotTeam`] to match.
    pub const fn set_gametype(&mut self, gametype: GameType) {
        self.gametype = gametype;
        match (is_team_gametype(gametype), self.team) {
            (true, BotTeam::Free) => self.team = BotTeam::Red,
            (false, BotTeam::Red | BotTeam::Blue) => self.team = BotTeam::Free,
            _ => {}
        }
    }

    /// Returns `true` when the team selector is active (`TeamDeathmatch` or `CaptureTheFlag`).
    pub const fn is_team_selectable(&self) -> bool {
        is_team_gametype(self.gametype)
    }

    /// Returns the currently selected bot difficulty.
    pub const fn skill(&self) -> SpSkillLevel {
        self.skill
    }

    /// Sets the bot difficulty.
    pub const fn set_skill(&mut self, skill: SpSkillLevel) {
        self.skill = skill;
    }

    /// Cycles to the next higher bot difficulty.
    pub const fn next_skill(&mut self) -> MenuSound {
        self.skill = self.skill.next();
        MenuSound::Move
    }

    /// Cycles to the previous lower bot difficulty.
    pub const fn prev_skill(&mut self) -> MenuSound {
        self.skill = self.skill.prev();
        MenuSound::Move
    }

    /// Returns the currently selected [`BotTeam`].
    pub const fn team(&self) -> BotTeam {
        self.team
    }

    /// Sets the bot team if valid for the active gametype, returning [`MenuSound::Move`] or
    /// [`MenuSound::Buzz`].
    pub const fn set_team(&mut self, team: BotTeam) -> MenuSound {
        let allowed = match (self.is_team_selectable(), team) {
            (true, BotTeam::Red | BotTeam::Blue) | (false, BotTeam::Free) => true,
            (true, BotTeam::Free) | (false, BotTeam::Red | BotTeam::Blue) => false,
        };
        if allowed {
            self.team = team;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Toggles between [`BotTeam::Red`] and [`BotTeam::Blue`] in team gametypes; buzzes in
    /// non-team gametypes where the team spin control is grayed (`ui_addbots.c`).
    pub const fn cycle_team(&mut self) -> MenuSound {
        if !self.is_team_selectable() {
            return MenuSound::Buzz;
        }
        self.team = match self.team {
            BotTeam::Red => BotTeam::Blue,
            BotTeam::Blue | BotTeam::Free => BotTeam::Red,
        };
        MenuSound::Move
    }

    /// Returns the 0-based scroll offset of the visible 7-bot window (`baseBotNum`).
    pub const fn base_index(&self) -> usize {
        self.base_index
    }

    /// Returns the 0-based page index (`base_index / BOTS_PER_PAGE`).
    pub const fn current_page(&self) -> usize {
        self.base_index / BOTS_PER_PAGE
    }

    /// Returns the total number of 7-bot pages (`ceil(len / 7)`).
    pub fn page_count(&self) -> usize {
        self.bots.len().div_ceil(BOTS_PER_PAGE)
    }

    /// Returns the slice of up to [`BOTS_PER_PAGE`] (7) bots currently visible.
    pub fn visible_bots(&self) -> &[BotEntry] {
        let start = self.base_index.min(self.bots.len());
        let end = start.saturating_add(BOTS_PER_PAGE).min(self.bots.len());
        &self.bots[start..end]
    }

    /// Returns the 0-based slot (`0..7`) selected within [`Self::visible_bots`].
    pub fn selected_slot(&self) -> Option<usize> {
        (!self.visible_bots().is_empty()).then_some(self.selected_slot)
    }

    /// Returns the global 0-based index of the selected bot, if any.
    pub fn selected_index(&self) -> Option<usize> {
        let idx = self.base_index.saturating_add(self.selected_slot);
        (idx < self.bots.len()).then_some(idx)
    }

    /// Returns the currently selected [`BotEntry`], if any.
    pub fn selected_bot(&self) -> Option<&BotEntry> {
        self.selected_index().and_then(|idx| self.bots.get(idx))
    }

    /// Selects a visible slot `0..7` on the current window (`UI_AddBotsMenu_BotEvent`).
    pub fn select_slot(&mut self, slot: usize) -> MenuSound {
        if slot < self.visible_bots().len() {
            self.selected_slot = slot;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects a bot by global index, adjusting the active page to contain it.
    pub fn select_index(&mut self, index: usize) -> MenuSound {
        if index >= self.bots.len() {
            return MenuSound::Buzz;
        }
        self.base_index = (index / BOTS_PER_PAGE) * BOTS_PER_PAGE;
        self.selected_slot = index % BOTS_PER_PAGE;
        MenuSound::Move
    }

    /// Selects a bot by roster name (ASCII case-insensitive), jumping to its page.
    pub fn select_bot_by_name(&mut self, name: &str) -> Option<usize> {
        let idx = self
            .bots
            .iter()
            .position(|bot| bot.name.eq_ignore_ascii_case(name))?;
        let _ = self.select_index(idx);
        Some(idx)
    }

    /// Scrolls the 7-bot window up by one row (`UI_AddBotsMenu_UpEvent`).
    pub fn scroll_up(&mut self) -> MenuSound {
        if self.base_index > 0 {
            self.base_index -= 1;
            self.clamp_selected_slot();
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Scrolls the 7-bot window down by one row (`UI_AddBotsMenu_DownEvent`).
    pub fn scroll_down(&mut self) -> MenuSound {
        if self.base_index.saturating_add(BOTS_PER_PAGE) < self.bots.len() {
            self.base_index += 1;
            self.clamp_selected_slot();
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Advances to the next 7-bot page if available.
    pub fn next_page(&mut self) -> MenuSound {
        let next_base = (self.current_page() + 1).saturating_mul(BOTS_PER_PAGE);
        if next_base < self.bots.len() {
            self.base_index = next_base;
            self.clamp_selected_slot();
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Moves to the previous 7-bot page if available.
    pub fn prev_page(&mut self) -> MenuSound {
        if self.base_index == 0 {
            return MenuSound::Buzz;
        }
        self.base_index = self.base_index.saturating_sub(BOTS_PER_PAGE);
        self.clamp_selected_slot();
        MenuSound::Move
    }

    /// Emits `addbot <name> <skill> <team> 0\n` for the currently selected bot.
    #[must_use]
    pub fn add_bot_command(&self) -> Option<String> {
        self.add_bot_command_with_delay(0)
    }

    /// Emits `addbot <name> <skill> <team> <delay_ms>\n` for the currently selected bot.
    #[must_use]
    pub fn add_bot_command_with_delay(&self, delay_ms: u32) -> Option<String> {
        let bot = self.selected_bot()?;
        Some(format!(
            "addbot {} {} {} {delay_ms}\n",
            bot.name,
            self.skill.cvar_value(),
            self.team.command_token()
        ))
    }

    /// Produces the [`MenuAction`] for adding the currently selected bot.
    #[must_use]
    pub fn add_selected(&self) -> MenuAction {
        self.add_bot_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd)
            })
    }

    /// Handles keyboard/mouse navigation in the Add Bots menu.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up => {
                if let Some(prev) = self.selected_slot.checked_sub(1) {
                    self.selected_slot = prev;
                    MenuAction::PlaySound(MenuSound::Move)
                } else {
                    MenuAction::PlaySound(self.scroll_up())
                }
            }
            MenuInputKey::Down => {
                let visible = self.visible_bots().len();
                if self.selected_slot + 1 < visible {
                    self.selected_slot += 1;
                    MenuAction::PlaySound(MenuSound::Move)
                } else {
                    MenuAction::PlaySound(self.scroll_down())
                }
            }
            MenuInputKey::Left => MenuAction::PlaySound(self.prev_page()),
            MenuInputKey::Right => MenuAction::PlaySound(self.next_page()),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.add_selected(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    fn clamp_selected_slot(&mut self) {
        let visible = self.visible_bots().len();
        if visible == 0 {
            self.selected_slot = 0;
        } else if self.selected_slot >= visible {
            self.selected_slot = visible - 1;
        }
    }
}

/// An active bot connected to the current server (`code/q3_ui/ui_removebots.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveBotEntry {
    /// Server client slot number passed to `clientkick <client_num>`.
    pub client_num: usize,
    /// Cleaned bot display name (`Q_CleanStr` applied to `n` in `CS_PLAYERS`).
    pub name: String,
}

/// State of the in-game Remove Bots menu (`code/q3_ui/ui_removebots.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoveBotsMenuState {
    bots: Vec<ActiveBotEntry>,
    base_index: usize,
    selected_slot: usize,
}

impl RemoveBotsMenuState {
    /// Creates a Remove Bots menu from active bot entries.
    #[must_use]
    pub fn new(mut bots: Vec<ActiveBotEntry>) -> Self {
        bots.truncate(MAX_BOTS);
        Self {
            bots,
            base_index: 0,
            selected_slot: 0,
        }
    }

    /// Populates active bots from `(client_num, CS_PLAYERS info string)` pairs,
    /// mirroring `UI_RemoveBotsMenu_GetBots` and `UI_RemoveBotsMenu_SetBotNames`.
    ///
    /// Keeps entries with non-zero `skill` and strips Quake III color escapes from `n`.
    #[must_use]
    pub fn from_player_configstrings(players: &[(usize, &[u8])]) -> Self {
        let mut bots = Vec::new();
        for &(client_num, info) in players {
            let skill = info_string_field(info, b"skill")
                .parse::<i32>()
                .unwrap_or(0);
            if skill == 0 {
                continue;
            }
            let name = clean_info_text(&info_bytes_field(info, b"n"));
            bots.push(ActiveBotEntry { client_num, name });
        }
        Self::new(bots)
    }

    /// Returns all active bots in server client order.
    pub fn bots(&self) -> &[ActiveBotEntry] {
        &self.bots
    }

    /// Returns the number of active bots.
    pub fn len(&self) -> usize {
        self.bots.len()
    }

    /// Returns `true` when no bots are connected.
    pub fn is_empty(&self) -> bool {
        self.bots.is_empty()
    }

    /// Returns the 0-based scroll offset of the visible 7-bot window (`baseBotNum`).
    pub const fn base_index(&self) -> usize {
        self.base_index
    }

    /// Returns the 0-based current page index (`base_index / BOTS_PER_PAGE`).
    pub const fn current_page(&self) -> usize {
        self.base_index / BOTS_PER_PAGE
    }

    /// Returns the total number of 7-bot pages (`ceil(len / 7)`).
    pub fn page_count(&self) -> usize {
        self.bots.len().div_ceil(BOTS_PER_PAGE)
    }

    /// Returns the slice of up to [`BOTS_PER_PAGE`] (7) active bots currently visible.
    pub fn visible_bots(&self) -> &[ActiveBotEntry] {
        let start = self.base_index.min(self.bots.len());
        let end = start.saturating_add(BOTS_PER_PAGE).min(self.bots.len());
        &self.bots[start..end]
    }

    /// Returns the 0-based slot (`0..7`) selected within [`Self::visible_bots`].
    pub fn selected_slot(&self) -> Option<usize> {
        (!self.visible_bots().is_empty()).then_some(self.selected_slot)
    }

    /// Returns the global 0-based index of the selected bot, if any.
    pub fn selected_index(&self) -> Option<usize> {
        let idx = self.base_index.saturating_add(self.selected_slot);
        (idx < self.bots.len()).then_some(idx)
    }

    /// Returns the currently selected active bot entry, if any.
    pub fn selected_bot(&self) -> Option<&ActiveBotEntry> {
        self.selected_index().and_then(|idx| self.bots.get(idx))
    }

    /// Selects a visible slot `0..7` (`UI_RemoveBotsMenu_BotEvent`).
    pub fn select_slot(&mut self, slot: usize) -> MenuSound {
        if slot < self.visible_bots().len() {
            self.selected_slot = slot;
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Selects an active bot by global index, adjusting the active page to contain it.
    pub fn select_index(&mut self, index: usize) -> MenuSound {
        if index >= self.bots.len() {
            return MenuSound::Buzz;
        }
        self.base_index = (index / BOTS_PER_PAGE) * BOTS_PER_PAGE;
        self.selected_slot = index % BOTS_PER_PAGE;
        MenuSound::Move
    }

    /// Selects an active bot by its server `client_num`.
    pub fn select_by_client_num(&mut self, client_num: usize) -> Option<usize> {
        let idx = self
            .bots
            .iter()
            .position(|bot| bot.client_num == client_num)?;
        let _ = self.select_index(idx);
        Some(idx)
    }

    /// Selects an active bot by cleaned display name (ASCII case-insensitive).
    pub fn select_by_name(&mut self, name: &str) -> Option<usize> {
        let idx = self
            .bots
            .iter()
            .position(|bot| bot.name.eq_ignore_ascii_case(name))?;
        let _ = self.select_index(idx);
        Some(idx)
    }

    /// Scrolls the 7-bot window up by one row (`UI_RemoveBotsMenu_UpEvent`).
    pub fn scroll_up(&mut self) -> MenuSound {
        if self.base_index > 0 {
            self.base_index -= 1;
            self.clamp_selection();
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Scrolls the 7-bot window down by one row (`UI_RemoveBotsMenu_DownEvent`).
    pub fn scroll_down(&mut self) -> MenuSound {
        if self.base_index.saturating_add(BOTS_PER_PAGE) < self.bots.len() {
            self.base_index += 1;
            self.clamp_selection();
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Advances to the next 7-bot page if available.
    pub fn next_page(&mut self) -> MenuSound {
        let next_base = (self.current_page() + 1).saturating_mul(BOTS_PER_PAGE);
        if next_base < self.bots.len() {
            self.base_index = next_base;
            self.clamp_selection();
            MenuSound::Move
        } else {
            MenuSound::Buzz
        }
    }

    /// Moves to the previous 7-bot page if available.
    pub fn prev_page(&mut self) -> MenuSound {
        if self.base_index == 0 {
            return MenuSound::Buzz;
        }
        self.base_index = self.base_index.saturating_sub(BOTS_PER_PAGE);
        self.clamp_selection();
        MenuSound::Move
    }

    /// Emits `clientkick <client_num>\n` for the currently selected active bot
    /// (`UI_RemoveBotsMenu_DeleteEvent`).
    #[must_use]
    pub fn kick_command(&self) -> Option<String> {
        self.selected_bot()
            .map(|bot| format!("clientkick {}\n", bot.client_num))
    }

    /// Produces the [`MenuAction`] for kicking the currently selected bot.
    #[must_use]
    pub fn kick_action(&self) -> MenuAction {
        self.kick_command()
            .map_or(MenuAction::PlaySound(MenuSound::Buzz), |cmd| {
                MenuAction::ExecCommand(cmd)
            })
    }

    /// Removes the currently selected bot from the list and returns its `clientkick` command.
    pub fn remove_selected(&mut self) -> Option<String> {
        let idx = self.selected_index()?;
        let removed = self.bots.remove(idx);
        self.clamp_selection();
        Some(format!("clientkick {}\n", removed.client_num))
    }

    /// Handles keyboard/mouse navigation in the Remove Bots menu.
    pub fn handle_key(&mut self, key: MenuInputKey) -> MenuAction {
        match key {
            MenuInputKey::Up => {
                if let Some(prev) = self.selected_slot.checked_sub(1) {
                    self.selected_slot = prev;
                    MenuAction::PlaySound(MenuSound::Move)
                } else {
                    MenuAction::PlaySound(self.scroll_up())
                }
            }
            MenuInputKey::Down => {
                let visible = self.visible_bots().len();
                if self.selected_slot + 1 < visible {
                    self.selected_slot += 1;
                    MenuAction::PlaySound(MenuSound::Move)
                } else {
                    MenuAction::PlaySound(self.scroll_down())
                }
            }
            MenuInputKey::Left => MenuAction::PlaySound(self.prev_page()),
            MenuInputKey::Right => MenuAction::PlaySound(self.next_page()),
            MenuInputKey::Enter | MenuInputKey::Mouse1 => self.kick_action(),
            MenuInputKey::Escape => MenuAction::Pop,
            MenuInputKey::Char(_) => MenuAction::None,
        }
    }

    fn clamp_selection(&mut self) {
        if self.bots.is_empty() {
            self.base_index = 0;
            self.selected_slot = 0;
            return;
        }
        if self.base_index >= self.bots.len() {
            let last_page = (self.bots.len() - 1) / BOTS_PER_PAGE;
            self.base_index = last_page * BOTS_PER_PAGE;
        }
        let visible = self.visible_bots().len();
        if self.selected_slot >= visible {
            self.selected_slot = visible - 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepDirection {
    Forward,
    Backward,
}

const fn is_team_gametype(gametype: GameType) -> bool {
    matches!(
        gametype,
        GameType::TeamDeathmatch | GameType::CaptureTheFlag
    )
}

const fn default_bot_team(gametype: GameType) -> BotTeam {
    if is_team_gametype(gametype) {
        BotTeam::Red
    } else {
        BotTeam::Free
    }
}

fn iter_info_pairs(cvar: &str) -> impl Iterator<Item = (&str, &str)> {
    let trimmed = cvar.strip_prefix('\\').unwrap_or(cvar);
    let mut parts = trimmed.split('\\');
    std::iter::from_fn(move || {
        if trimmed.is_empty() {
            return None;
        }
        let key = parts.next()?;
        let value = parts.next()?;
        Some((key, value))
    })
}

fn cmp_ascii_ignore_case(lhs: &str, rhs: &str) -> Ordering {
    for (a, b) in lhs.bytes().zip(rhs.bytes()) {
        let ord = a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    lhs.len().cmp(&rhs.len())
}

fn cmp_protocol_str(lhs: &str, rhs: &str) -> Ordering {
    match (lhs.parse::<u32>(), rhs.parse::<u32>()) {
        (Ok(a), Ok(b)) => a.cmp(&b).then_with(|| lhs.cmp(rhs)),
        _ => lhs.cmp(rhs),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn dir_has_pk3(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        path.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pk3"))
    })
}

fn info_bytes_field(info: &[u8], key: &[u8]) -> Vec<u8> {
    info_value_for_key(info, key).unwrap_or_default()
}

fn info_string_field(info: &[u8], key: &[u8]) -> String {
    let bytes = info_bytes_field(info, key);
    String::from_utf8_lossy(&bytes).into_owned()
}

fn clean_info_text(raw: &[u8]) -> String {
    let mut buf = Vec::with_capacity(raw.len() + 1);
    buf.extend_from_slice(raw);
    buf.push(0);
    let len = q_clean_str(&mut buf);
    buf.truncate(len);
    String::from_utf8_lossy(&buf).into_owned()
}
