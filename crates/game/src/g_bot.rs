//! Bot roster, arena roster, `addbot` planning, minimum-player balancing,
//! and single-player tournament progression ported from `code/game/g_bot.c`
//! and `code/game/g_arenas.c`.

use std::fmt::Write as _;

use ioq3_qcommon::pak::{AssetError, PakSet};
use ioq3_qcommon::q_math::{angle_vectors, q_rand, vectoangles, vector_ma, vector_subtract};
use ioq3_qcommon::q_shared::{
    MAX_INFO_STRING, Parser, com_clamp, info_set_value_for_key, info_value_for_key,
};

use crate::bg_public::{
    ARENAS_PER_TIER, GT_1FCTF, GT_CTF, GT_FFA, GT_HARVESTER, GT_OBELISK, GT_SINGLE_PLAYER, GT_TEAM,
    GT_TOURNAMENT, MAX_ARENAS, MAX_BOTS, RANK_TIED_FLAG, TEAM_BLUE, TEAM_FREE, TEAM_RED,
    TEAM_SPECTATOR,
};

/// Base delay in milliseconds before bots begin in single-player matches
/// (`BOT_BEGIN_DELAY_BASE`).
pub const BOT_BEGIN_DELAY_BASE: i32 = 2000;

/// Additional delay in milliseconds between consecutive single-player bot spawns
/// (`BOT_BEGIN_DELAY_INCREMENT`).
pub const BOT_BEGIN_DELAY_INCREMENT: i32 = 1500;

/// Extra base delay applied to the single-player training arena (`q3dm0`).
pub const TRAINING_DELAY_BONUS: i32 = 10_000;

/// Maximum number of delayed bot spawn entries (`BOT_SPAWN_QUEUE_DEPTH`).
pub const BOT_SPAWN_QUEUE_DEPTH: usize = 16;

/// Minimum allowed bot skill level.
pub const MIN_BOT_SKILL: f32 = 1.0;

/// Maximum allowed bot skill level.
pub const MAX_BOT_SKILL: f32 = 5.0;

/// Default bot skill level when omitted from `addbot`.
pub const DEFAULT_BOT_SKILL: f32 = 4.0;

/// Fallback model when a bot definition omits `model`.
pub const DEFAULT_BOT_MODEL: &str = "visor/default";

/// Fallback AI file name displayed by `Svcmd_BotList_f`.
pub const DEFAULT_BOT_AIFILE: &str = "bots/default_c.c";

/// Single-player victory podium model path (`SP_PODIUM_MODEL`).
pub const SP_PODIUM_MODEL: &str = "models/mapobjects/podium/podium4.md3";

/// Duration in milliseconds of the victory pad celebration gesture (`TIMER_GESTURE`).
pub const TIMER_GESTURE: i32 = 34 * 66 + 50;

/// Victory pad offset for 1st place (`offsetFirst`).
pub const PODIUM_OFFSET_FIRST: [f32; 3] = [0.0, 0.0, 74.0];

/// Victory pad offset for 2nd place (`offsetSecond`).
pub const PODIUM_OFFSET_SECOND: [f32; 3] = [-10.0, 60.0, 54.0];

/// Victory pad offset for 3rd place (`offsetThird`).
pub const PODIUM_OFFSET_THIRD: [f32; 3] = [-19.0, -60.0, 45.0];

/// Maximum byte length of a `postgame` console command (`MAX_STRING_CHARS`).
const MAX_POSTGAME_MSG_LEN: usize = 1024;

/// Number of regular single-player arenas per tier as `usize`.
const ARENAS_PER_TIER_USIZE: usize = 4;

/// Maximum number of bot roster entries as `usize`.
const MAX_BOTS_USIZE: usize = 1024;

/// Maximum number of arena roster entries as `usize`.
const MAX_ARENAS_USIZE: usize = 1024;

const _: () = {
    assert!(ARENAS_PER_TIER == 4, "ARENAS_PER_TIER mismatch");
    assert!(MAX_BOTS == 1024, "MAX_BOTS mismatch");
    assert!(MAX_ARENAS == 1024, "MAX_ARENAS mismatch");
};

/// Looks up a key case-insensitively inside a Q3 `\key\value` info string.
///
/// Returns `None` if the key is absent, its value is empty, or the info string
/// exceeds `BIG_INFO_STRING`.
#[must_use]
pub fn info_value(info: &str, key: &str) -> Option<String> {
    let bytes = info_value_for_key(info.as_bytes(), key.as_bytes()).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Parses `{ key "value" ... }` script blocks into Q3 `\key\value` info strings
/// (`G_ParseInfos`).
///
/// Handles `//` line comments, `/* ... */` block comments, quoted and unquoted
/// values, missing same-line values (stored as `"<NULL>"`), and enforces the
/// `MAX_INFO_STRING` bound per block via `info_set_value_for_key`.
#[must_use]
pub fn parse_info_blocks(text: &str) -> Vec<String> {
    parse_info_blocks_limited(text, usize::MAX)
}

/// Parses up to `max` `{ key "value" ... }` script blocks into Q3 `\key\value`
/// info strings (`G_ParseInfos(buf, max, infos)`).
#[must_use]
pub fn parse_info_blocks_limited(text: &str, max: usize) -> Vec<String> {
    let mut parser = Parser::new();
    let mut cursor: Option<&[u8]> = Some(text.as_bytes());
    let mut blocks = Vec::new();

    loop {
        let token = parser.parse(&mut cursor);
        if token.is_empty() {
            break;
        }
        if token != b"{" {
            break;
        }
        if blocks.len() >= max {
            break;
        }

        let mut info_buf: Vec<u8> = Vec::new();
        loop {
            let key = parser.parse_ext(&mut cursor, true);
            if key.is_empty() || key == b"}" {
                break;
            }
            let mut val = parser.parse_ext(&mut cursor, false);
            if val.is_empty() {
                val.extend_from_slice(b"<NULL>");
            }
            // Mirrors C `Info_SetValueForKey`: rejects blacklisted characters
            // and leaves `info_buf` unchanged if adding the pair would reach or
            // exceed `MAX_INFO_STRING`.
            let _ = info_set_value_for_key(&mut info_buf, &key, &val);
        }

        debug_assert!(
            info_buf.len() < MAX_INFO_STRING,
            "info_set_value_for_key must maintain length < MAX_INFO_STRING"
        );
        blocks.push(String::from_utf8_lossy(&info_buf).into_owned());
    }

    blocks
}

/// Parsed bot definition from `scripts/bots.txt` or `scripts/*.bot`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotInfo {
    /// Canonical bot name (`name` key).
    pub name: String,
    /// Optional colorized display name (`funname` key).
    pub funname: Option<String>,
    /// Player model/skin path (`model` key, e.g. `"visor"` or `"major/daemia"`).
    pub model: String,
    /// Bot character AI file path (`aifile` key, e.g. `"bots/sarge_c.c"`).
    pub aifile: String,
    /// Raw Q3 `\key\value` info string produced by [`parse_info_blocks`].
    pub raw_info: String,
}

impl BotInfo {
    /// Builds a [`BotInfo`] from a raw Q3 `\key\value` info string.
    #[must_use]
    pub fn from_raw_info(raw_info: String) -> Self {
        let name = info_value(&raw_info, "name").unwrap_or_default();
        let funname = info_value(&raw_info, "funname");
        let model = info_value(&raw_info, "model").unwrap_or_default();
        let aifile = info_value(&raw_info, "aifile").unwrap_or_default();
        Self {
            name,
            funname,
            model,
            aifile,
            raw_info,
        }
    }

    /// Returns `funname` if present and non-empty, otherwise `name`.
    #[must_use]
    pub fn display_name(&self) -> &str {
        self.funname
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    /// Looks up any key case-insensitively inside `raw_info`.
    #[must_use]
    pub fn value_for_key(&self, key: &str) -> Option<String> {
        info_value(&self.raw_info, key)
    }

    /// Returns `true` if `arenaLord` is set to a non-zero integer.
    #[must_use]
    pub fn is_arena_lord(&self) -> bool {
        self.value_for_key("arenaLord")
            .and_then(|v| v.trim().parse::<i32>().ok())
            .is_some_and(|v| v != 0)
    }
}

/// Collection of parsed bot definitions (`g_botInfos` / `g_numBots`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotRoster {
    bots: Vec<BotInfo>,
}

impl BotRoster {
    /// Creates an empty bot roster.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses a bot script string into a new [`BotRoster`].
    #[must_use]
    pub fn load_from_text(text: &str) -> Self {
        let mut roster = Self::new();
        let _ = roster.append_from_text(text);
        roster
    }

    /// Appends bot definitions parsed from `text` up to `MAX_BOTS`, returning
    /// the number of bots added (`G_LoadBotsFromFile`).
    pub fn append_from_text(&mut self, text: &str) -> usize {
        let remaining = MAX_BOTS_USIZE.saturating_sub(self.bots.len());
        if remaining == 0 {
            return 0;
        }
        let blocks = parse_info_blocks_limited(text, remaining);
        let added = blocks.len();
        self.bots
            .extend(blocks.into_iter().map(BotInfo::from_raw_info));
        added
    }

    /// Loads `scripts/bots.txt` and all `scripts/*.bot` files from `paks`
    /// (`G_LoadBots`).
    ///
    /// # Errors
    ///
    /// Returns an [`AssetError`] if reading or decompressing a `.pk3` entry fails.
    pub fn load_from_pak_set(paks: &PakSet) -> Result<Self, AssetError> {
        let mut roster = Self::new();
        if let Some(bytes) = paks.read_file("scripts/bots.txt")? {
            let text = String::from_utf8_lossy(&bytes);
            let _ = roster.append_from_text(&text);
        }
        for filename in paks.file_list("scripts", ".bot") {
            let path = format!("scripts/{filename}");
            if let Some(bytes) = paks.read_file(&path)? {
                let text = String::from_utf8_lossy(&bytes);
                let _ = roster.append_from_text(&text);
            }
        }
        Ok(roster)
    }

    /// Looks up a bot by canonical `name` case-insensitively (`G_GetBotInfoByName`).
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&BotInfo> {
        self.bots
            .iter()
            .find(|bot| bot.name.eq_ignore_ascii_case(name))
    }

    /// Looks up a bot by zero-based index (`G_GetBotInfoByNumber`).
    #[must_use]
    pub fn by_number(&self, index: usize) -> Option<&BotInfo> {
        self.bots.get(index)
    }

    /// Number of loaded bots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bots.len()
    }

    /// Returns `true` if no bots have been loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bots.is_empty()
    }

    /// Iterates over all bots in load order.
    pub fn iter(&self) -> std::slice::Iter<'_, BotInfo> {
        self.bots.iter()
    }

    /// Selects a random least-used bot index against `active_bot_names`
    /// (`G_SelectRandomBotInfo`).
    pub fn select_random_bot_index(
        &self,
        active_bot_names: &[&str],
        seed: &mut i32,
    ) -> Option<usize> {
        if self.bots.is_empty() {
            return None;
        }
        let mut best_count = usize::MAX;
        let mut selection = Vec::new();
        for (idx, bot) in self.bots.iter().enumerate() {
            let display = bot.display_name();
            let count = active_bot_names
                .iter()
                .filter(|active| active.eq_ignore_ascii_case(display))
                .count();
            if count < best_count {
                best_count = count;
                selection.clear();
            }
            if count == best_count {
                selection.push(idx);
            }
        }
        if selection.is_empty() {
            return None;
        }
        let r = q_rand(seed).unsigned_abs();
        let chosen = usize::try_from(r).unwrap_or(0) % selection.len();
        selection.get(chosen).copied()
    }
}

impl<'a> IntoIterator for &'a BotRoster {
    type Item = &'a BotInfo;
    type IntoIter = std::slice::Iter<'a, BotInfo>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Parsed arena definition from `scripts/arenas.txt` or `scripts/*.arena`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArenaInfo {
    /// Map BSP name (`map` key, e.g. `"q3dm17"`).
    pub map: String,
    /// Display title (`longname` key, e.g. `"The Longest Yard"`).
    pub longname: String,
    /// Space-separated single-player bot names (`bots` key).
    pub bots: Vec<String>,
    /// Optional frag limit (`fraglimit` key).
    pub fraglimit: Option<i32>,
    /// Optional time limit (`timelimit` key).
    pub timelimit: Option<i32>,
    /// Space-separated gametype tokens (`type` key, e.g. `["single", "ffa", "tourney"]`).
    pub gametypes: Vec<String>,
    /// Optional special arena tag (`special` key, e.g. `Some("Training")` or `Some("Final")`).
    pub special: Option<String>,
    /// Raw Q3 `\key\value` info string produced by [`parse_info_blocks`].
    pub raw_info: String,
}

impl ArenaInfo {
    /// Builds an [`ArenaInfo`] from a raw Q3 `\key\value` info string.
    #[must_use]
    pub fn from_raw_info(raw_info: String) -> Self {
        let map = info_value(&raw_info, "map").unwrap_or_default();
        let longname = info_value(&raw_info, "longname").unwrap_or_default();
        let bots = info_value(&raw_info, "bots")
            .map_or_default(|s| s.split_ascii_whitespace().map(str::to_owned).collect());
        let fraglimit =
            info_value(&raw_info, "fraglimit").and_then(|s| s.trim().parse::<i32>().ok());
        let timelimit =
            info_value(&raw_info, "timelimit").and_then(|s| s.trim().parse::<i32>().ok());
        let gametypes = info_value(&raw_info, "type")
            .map_or_default(|s| s.split_ascii_whitespace().map(str::to_owned).collect());
        let special = info_value(&raw_info, "special");
        Self {
            map,
            longname,
            bots,
            fraglimit,
            timelimit,
            gametypes,
            special,
            raw_info,
        }
    }

    /// Returns `true` if this arena supports `gametype` (case-insensitive).
    ///
    /// Matches `UI_LoadArenas`: when `type` is omitted, the arena defaults to `"ffa"`.
    #[must_use]
    pub fn supports_gametype(&self, gametype: &str) -> bool {
        if self.gametypes.is_empty() {
            return gametype.eq_ignore_ascii_case("ffa");
        }
        self.gametypes
            .iter()
            .any(|gt| gt.eq_ignore_ascii_case(gametype))
    }

    /// Computes the bitmask of supported `GT_*` gametypes (`GametypeBits`).
    #[must_use]
    pub fn gametype_bits(&self) -> u32 {
        if self.gametypes.is_empty() {
            return 1_u32 << GT_FFA.unsigned_abs();
        }
        let mut bits = 0_u32;
        for token in &self.gametypes {
            let gt = if token.eq_ignore_ascii_case("ffa") {
                Some(GT_FFA)
            } else if token.eq_ignore_ascii_case("tourney") {
                Some(GT_TOURNAMENT)
            } else if token.eq_ignore_ascii_case("single") {
                Some(GT_SINGLE_PLAYER)
            } else if token.eq_ignore_ascii_case("team") {
                Some(GT_TEAM)
            } else if token.eq_ignore_ascii_case("ctf") {
                Some(GT_CTF)
            } else if token.eq_ignore_ascii_case("oneflag") {
                Some(GT_1FCTF)
            } else if token.eq_ignore_ascii_case("overload") {
                Some(GT_OBELISK)
            } else if token.eq_ignore_ascii_case("harvester") {
                Some(GT_HARVESTER)
            } else {
                None
            };
            if let Some(gt) = gt {
                bits |= 1_u32 << gt.unsigned_abs();
            }
        }
        bits
    }

    /// Returns `true` if this arena lists `"single"` in `gametypes`.
    #[must_use]
    pub fn is_single_player(&self) -> bool {
        self.gametypes
            .iter()
            .any(|gt| gt.eq_ignore_ascii_case("single"))
    }

    /// Returns `true` if this arena is part of the regular single-player ladder
    /// (supports `"single"` and has no `special` tag like `"Training"` or `"Final"`).
    #[must_use]
    pub fn is_regular_single_player(&self) -> bool {
        self.is_single_player() && self.special.is_none()
    }

    /// Returns `(fraglimit, timelimit)` for single-player setup (`G_InitBots`).
    ///
    /// When both `fraglimit` and `timelimit` are absent or zero, Q3A defaults
    /// `fraglimit` to `10` and `timelimit` to `0`.
    #[must_use]
    pub fn single_player_limits(&self) -> (i32, i32) {
        let frag = self.fraglimit.unwrap_or(0);
        let time = self.timelimit.unwrap_or(0);
        if frag == 0 && time == 0 {
            (10, 0)
        } else {
            (frag, time)
        }
    }

    /// Returns the single-player initial bot spawn delay in milliseconds
    /// (`G_InitBots`: `BOT_BEGIN_DELAY_BASE`, plus `10000` for `"training"`).
    #[must_use]
    pub fn single_player_base_delay(&self) -> i32 {
        if self
            .special
            .as_deref()
            .is_some_and(|tag| tag.eq_ignore_ascii_case("training"))
        {
            BOT_BEGIN_DELAY_BASE + TRAINING_DELAY_BONUS
        } else {
            BOT_BEGIN_DELAY_BASE
        }
    }

    /// Looks up any key case-insensitively inside `raw_info`.
    #[must_use]
    pub fn value_for_key(&self, key: &str) -> Option<String> {
        info_value(&self.raw_info, key)
    }
}

/// Collection of parsed arena definitions (`g_arenaInfos` / `g_numArenas`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArenaRoster {
    arenas: Vec<ArenaInfo>,
}

impl ArenaRoster {
    /// Creates an empty arena roster.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses an arena script string into a new [`ArenaRoster`].
    #[must_use]
    pub fn load_from_text(text: &str) -> Self {
        let mut roster = Self::new();
        let _ = roster.append_from_text(text);
        roster
    }

    /// Appends arena definitions parsed from `text` up to `MAX_ARENAS`, tagging
    /// each entry's `raw_info` with its `\num\<index>` (`G_LoadArenasFromFile`
    /// + `G_LoadArenas`), and returning the number of arenas added.
    pub fn append_from_text(&mut self, text: &str) -> usize {
        let remaining = MAX_ARENAS_USIZE.saturating_sub(self.arenas.len());
        if remaining == 0 {
            return 0;
        }
        let blocks = parse_info_blocks_limited(text, remaining);
        let added = blocks.len();
        for block in blocks {
            let num = self.arenas.len();
            let mut raw_bytes = block.into_bytes();
            let num_str = num.to_string();
            let _ = info_set_value_for_key(&mut raw_bytes, b"num", num_str.as_bytes());
            let raw_info = String::from_utf8_lossy(&raw_bytes).into_owned();
            self.arenas.push(ArenaInfo::from_raw_info(raw_info));
        }
        added
    }

    /// Loads `scripts/arenas.txt` and all `scripts/*.arena` files from `paks`
    /// (`G_LoadArenas`).
    ///
    /// # Errors
    ///
    /// Returns an [`AssetError`] if reading or decompressing a `.pk3` entry fails.
    pub fn load_from_pak_set(paks: &PakSet) -> Result<Self, AssetError> {
        let mut roster = Self::new();
        if let Some(bytes) = paks.read_file("scripts/arenas.txt")? {
            let text = String::from_utf8_lossy(&bytes);
            let _ = roster.append_from_text(&text);
        }
        for filename in paks.file_list("scripts", ".arena") {
            let path = format!("scripts/{filename}");
            if let Some(bytes) = paks.read_file(&path)? {
                let text = String::from_utf8_lossy(&bytes);
                let _ = roster.append_from_text(&text);
            }
        }
        Ok(roster)
    }

    /// Looks up an arena by `map` name case-insensitively (`G_GetArenaInfoByMap`).
    #[must_use]
    pub fn by_map(&self, map: &str) -> Option<&ArenaInfo> {
        self.arenas
            .iter()
            .find(|arena| arena.map.eq_ignore_ascii_case(map))
    }

    /// Looks up an arena by zero-based index (`UI_GetArenaInfoByNumber`).
    #[must_use]
    pub fn by_number(&self, index: usize) -> Option<&ArenaInfo> {
        self.arenas.get(index)
    }

    /// Looks up a special single-player arena by `special` tag case-insensitively
    /// (`UI_GetSpecialArenaInfo`, e.g. `"training"` or `"final"`).
    #[must_use]
    pub fn special_arena(&self, tag: &str) -> Option<&ArenaInfo> {
        self.arenas.iter().find(|arena| {
            arena
                .special
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(tag))
        })
    }

    /// Returns `true` if `map` exists in the roster and supports `gametype`.
    #[must_use]
    pub fn supports_gametype(&self, map: &str, gametype: &str) -> bool {
        self.by_map(map)
            .is_some_and(|arena| arena.supports_gametype(gametype))
    }

    /// Returns all arenas in load order that support `gametype`.
    #[must_use]
    pub fn for_gametype(&self, gametype: &str) -> Vec<&ArenaInfo> {
        self.arenas
            .iter()
            .filter(|arena| arena.supports_gametype(gametype))
            .collect()
    }

    /// Groups regular single-player arenas into Q3A's 4-per-tier ladder
    /// (`ARENAS_PER_TIER = 4`), matching `UI_LoadArenas` / `UI_GetNumSPTiers`.
    ///
    /// Special arenas (`special` set, such as `"Training"` and `"Final"`) are
    /// excluded and accessed via [`Self::special_arena`]; trailing arenas beyond
    /// a full multiple of `ARENAS_PER_TIER` are omitted just as in Q3A.
    #[must_use]
    pub fn single_player_tiers(&self) -> Vec<Vec<&ArenaInfo>> {
        let regular: Vec<&ArenaInfo> = self
            .arenas
            .iter()
            .filter(|arena| arena.is_regular_single_player())
            .collect();
        regular
            .as_chunks::<ARENAS_PER_TIER_USIZE>()
            .0
            .iter()
            .map(|chunk| chunk.to_vec())
            .collect()
    }

    /// Checks whether winning `level_won` completed its single-player tier
    /// (`UI_TierCompleted`).
    ///
    /// `best_ranks` maps regular single-player level index `0..tiers*4` to the
    /// player's best rank (`1` = 1st place win, `0` = unplayed). Returns:
    /// - `Some(0)` if `level_won` is the `"training"` special arena index.
    /// - `Some(tier + 1)` if all 4 levels in `tier` have rank `1` (or `level_won`
    ///   is the `"final"` special arena).
    /// - `None` if the tier is not yet complete.
    #[must_use]
    pub fn tier_completed(&self, level_won: usize, best_ranks: &[i32]) -> Option<usize> {
        let num_tiers = self.single_player_tiers().len();
        let num_sp = num_tiers * ARENAS_PER_TIER_USIZE;
        if level_won >= num_sp {
            let special_offset = level_won - num_sp;
            let specials: Vec<&ArenaInfo> = self
                .arenas
                .iter()
                .filter(|arena| arena.is_single_player() && arena.special.is_some())
                .collect();
            let arena = specials.get(special_offset)?;
            if arena
                .special
                .as_deref()
                .is_some_and(|tag| tag.eq_ignore_ascii_case("training"))
            {
                return Some(0);
            }
            if arena
                .special
                .as_deref()
                .is_some_and(|tag| tag.eq_ignore_ascii_case("final"))
            {
                return Some(num_tiers + 1);
            }
            return None;
        }
        let tier = level_won / ARENAS_PER_TIER_USIZE;
        let start = tier * ARENAS_PER_TIER_USIZE;
        let tier_ranks = best_ranks.get(start..start + ARENAS_PER_TIER_USIZE)?;
        if tier_ranks.iter().all(|&rank| rank == 1) {
            Some(tier + 1)
        } else {
            None
        }
    }

    /// Number of loaded arenas.
    #[must_use]
    pub fn len(&self) -> usize {
        self.arenas.len()
    }

    /// Returns `true` if no arenas have been loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.arenas.is_empty()
    }

    /// Iterates over all arenas in load order.
    pub fn iter(&self) -> std::slice::Iter<'_, ArenaInfo> {
        self.arenas.iter()
    }
}

impl<'a> IntoIterator for &'a ArenaRoster {
    type Item = &'a ArenaInfo;
    type IntoIter = std::slice::Iter<'a, ArenaInfo>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Planned bot addition specification produced by [`plan_add_bot`].
#[derive(Clone, Debug, PartialEq)]
pub struct AddBotSpec {
    /// Canonical bot name from the matched [`BotInfo`].
    pub name: String,
    /// Clamped skill level in `1.0..=5.0`.
    pub skill: f32,
    /// Resolved team preference string (defaults to `"free"`).
    pub team: String,
    /// Spawn delay in milliseconds (`0` for immediate spawn).
    pub delay_ms: i32,
    /// Optional non-empty alternate display name.
    pub alt_name: Option<String>,
    /// Full Q3 `\key\value` bot userinfo string (`G_AddBot`).
    pub userinfo: String,
}

/// Clamps a bot skill value to `1.0..=5.0`, substituting `DEFAULT_BOT_SKILL`
/// when `skill` is `NaN`.
#[must_use]
pub fn clamp_bot_skill(skill: f32) -> f32 {
    if skill.is_nan() {
        DEFAULT_BOT_SKILL
    } else {
        com_clamp(MIN_BOT_SKILL, MAX_BOT_SKILL, skill)
    }
}

/// Builds a bot `userinfo` string from `bot` matching `G_AddBot` in `g_bot.c`.
fn build_bot_userinfo(
    bot: &BotInfo,
    skill: f32,
    team: &str,
    alt_name: Option<&str>,
) -> Option<String> {
    if bot.aifile.is_empty() {
        return None;
    }

    let mut buf: Vec<u8> = Vec::new();

    let display_name = alt_name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| bot.display_name());
    let _ = info_set_value_for_key(&mut buf, b"name", display_name.as_bytes());
    let _ = info_set_value_for_key(&mut buf, b"rate", b"25000");
    let _ = info_set_value_for_key(&mut buf, b"snaps", b"20");
    let skill_str = format!("{skill:.2}");
    let _ = info_set_value_for_key(&mut buf, b"skill", skill_str.as_bytes());
    let _ = info_set_value_for_key(&mut buf, b"teampref", team.as_bytes());

    if (1.0..2.0).contains(&skill) {
        let _ = info_set_value_for_key(&mut buf, b"handicap", b"50");
    } else if (2.0..3.0).contains(&skill) {
        let _ = info_set_value_for_key(&mut buf, b"handicap", b"70");
    } else if (3.0..4.0).contains(&skill) {
        let _ = info_set_value_for_key(&mut buf, b"handicap", b"90");
    }

    let model = if bot.model.is_empty() {
        DEFAULT_BOT_MODEL
    } else {
        bot.model.as_str()
    };
    let _ = info_set_value_for_key(&mut buf, b"model", model.as_bytes());
    let _ = info_set_value_for_key(&mut buf, b"team_model", model.as_bytes());

    let headmodel_owned = bot.value_for_key("headmodel");
    let headmodel = headmodel_owned.as_deref().unwrap_or(model);
    let _ = info_set_value_for_key(&mut buf, b"headmodel", headmodel.as_bytes());
    let _ = info_set_value_for_key(&mut buf, b"team_headmodel", headmodel.as_bytes());

    let gender_owned = bot.value_for_key("gender");
    let gender = gender_owned.as_deref().unwrap_or("male");
    let _ = info_set_value_for_key(&mut buf, b"sex", gender.as_bytes());

    let color1_owned = bot.value_for_key("color1");
    let color1 = color1_owned.as_deref().unwrap_or("4");
    let _ = info_set_value_for_key(&mut buf, b"color1", color1.as_bytes());

    let color2_owned = bot.value_for_key("color2");
    let color2 = color2_owned.as_deref().unwrap_or("5");
    let _ = info_set_value_for_key(&mut buf, b"color2", color2.as_bytes());

    let _ = info_set_value_for_key(&mut buf, b"characterfile", bot.aifile.as_bytes());
    let _ = info_set_value_for_key(&mut buf, b"teamoverlay", b"0");

    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Plans an `addbot` command against `roster` (`G_AddBot` + `Svcmd_AddBot_f`).
///
/// Clamps `skill` to `1.0..=5.0`, defaults an empty `team` to `"free"`,
/// rejects unknown bots or bots missing an `aifile`, and builds the full Q3
/// bot `userinfo` string (`\name\...\model\...\headmodel\...\skill\...`).
#[must_use]
pub fn plan_add_bot(
    roster: &BotRoster,
    name: &str,
    skill: f32,
    team: &str,
    delay_ms: i32,
    alt_name: Option<&str>,
) -> Option<AddBotSpec> {
    let bot = roster.by_name(name)?;
    let clamped_skill = clamp_bot_skill(skill);
    let resolved_team = if team.is_empty() { "free" } else { team };
    let clean_alt = alt_name.filter(|s| !s.is_empty());
    let userinfo = build_bot_userinfo(bot, clamped_skill, resolved_team, clean_alt)?;

    Some(AddBotSpec {
        name: bot.name.clone(),
        skill: clamped_skill,
        team: resolved_team.to_owned(),
        delay_ms,
        alt_name: clean_alt.map(str::to_owned),
        userinfo,
    })
}

/// Plans adding a random least-used bot from `roster` (`G_AddRandomBot` +
/// `G_SelectRandomBotInfo`).
pub fn plan_add_random_bot(
    roster: &BotRoster,
    active_bot_names: &[&str],
    skill: f32,
    team: &str,
    delay_ms: i32,
    seed: &mut i32,
) -> Option<AddBotSpec> {
    let idx = roster.select_random_bot_index(active_bot_names, seed)?;
    let bot = roster.by_number(idx)?;
    plan_add_bot(roster, &bot.name, skill, team, delay_ms, None)
}

/// Plans all single-player bot spawns for `arena` with staggered delays
/// (`G_InitBots` + `G_SpawnBots`).
#[must_use]
pub fn plan_arena_bots(roster: &BotRoster, arena: &ArenaInfo, skill: f32) -> Vec<AddBotSpec> {
    let clamped_skill = clamp_bot_skill(skill);
    let mut delay = arena.single_player_base_delay();
    let mut specs = Vec::new();
    for bot_name in &arena.bots {
        if let Some(spec) = plan_add_bot(roster, bot_name, clamped_skill, "free", delay, None) {
            specs.push(spec);
        }
        delay = delay.saturating_add(BOT_BEGIN_DELAY_INCREMENT);
    }
    specs
}

/// Maps a `TEAM_*` constant to the `addbot` team argument string
/// (`G_AddRandomBot`).
#[must_use]
pub const fn team_to_addbot_str(team: i32) -> &'static str {
    match team {
        TEAM_RED => "red",
        TEAM_BLUE => "blue",
        _ => "free",
    }
}

/// Formats the console command queued by `G_AddRandomBot`.
#[must_use]
pub fn format_add_random_bot_cmd(skill: f32, team: i32) -> String {
    let clamped = clamp_bot_skill(skill);
    let team_str = team_to_addbot_str(team);
    format!("addbot random {clamped:.2} {team_str} 0\n")
}

/// Computes the announcer sound path played when a bot joins in single-player
/// (`PlayerIntroSound`).
#[must_use]
pub fn player_intro_sound_path(model_and_skin: &str) -> String {
    let (model, skin) = match model_and_skin.rsplit_once('/') {
        Some((m, s)) => (m, s),
        None => (model_and_skin, model_and_skin),
    };
    let announce = if skin.eq_ignore_ascii_case("default") {
        model
    } else {
        skin
    };
    format!("sound/player/announce/{announce}.wav")
}

/// Action returned by [`check_minimum_players`] and team-aware variants
/// (`G_CheckMinimumPlayers`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinimumPlayersAction {
    /// No bot needs to be added or removed.
    #[default]
    None,
    /// Add a random bot to `team`.
    AddBot {
        /// `TEAM_*` constant from `bg_public`.
        team: i32,
    },
    /// Remove a random bot from `team`.
    RemoveBot {
        /// `TEAM_*` constant from `bg_public`.
        team: i32,
    },
}

/// Decides whether to add or remove a bot on `team` to maintain `min_players`
/// (`G_CheckMinimumPlayers` core balance check).
#[must_use]
pub const fn check_minimum_players_for_team(
    min_players: usize,
    human_count: usize,
    bot_count: usize,
    team: i32,
) -> MinimumPlayersAction {
    if min_players == 0 {
        return MinimumPlayersAction::None;
    }
    let total = human_count.saturating_add(bot_count);
    if total < min_players {
        MinimumPlayersAction::AddBot { team }
    } else if total > min_players && bot_count > 0 {
        MinimumPlayersAction::RemoveBot { team }
    } else {
        MinimumPlayersAction::None
    }
}

/// Decides whether to add or remove a bot in an FFA / single-pool match
/// (`G_CheckMinimumPlayers`).
#[must_use]
pub const fn check_minimum_players(
    min_players: usize,
    human_count: usize,
    bot_count: usize,
) -> MinimumPlayersAction {
    check_minimum_players_for_team(min_players, human_count, bot_count, TEAM_FREE)
}

/// `G_CheckMinimumPlayers` for `GT_FFA`, clamping `min_players` below `max_clients`.
#[must_use]
pub const fn check_minimum_players_ffa(
    min_players: usize,
    max_clients: usize,
    human_count: usize,
    bot_count: usize,
) -> MinimumPlayersAction {
    if min_players == 0 {
        return MinimumPlayersAction::None;
    }
    let effective_min = if min_players >= max_clients {
        max_clients.saturating_sub(1)
    } else {
        min_players
    };
    check_minimum_players_for_team(effective_min, human_count, bot_count, TEAM_FREE)
}

/// `G_CheckMinimumPlayers` for `GT_TEAM` and above (CTF/1FCTF/Obelisk/Harvester).
///
/// Clamps `min_players` below `max_clients / 2` and evaluates `(red, blue)`
/// independently.
#[must_use]
pub const fn check_minimum_players_team_game(
    min_players: usize,
    max_clients: usize,
    red_humans: usize,
    red_bots: usize,
    blue_humans: usize,
    blue_bots: usize,
) -> (MinimumPlayersAction, MinimumPlayersAction) {
    if min_players == 0 {
        return (MinimumPlayersAction::None, MinimumPlayersAction::None);
    }
    let half = max_clients / 2;
    let effective_min = if min_players >= half {
        half.saturating_sub(1)
    } else {
        min_players
    };
    (
        check_minimum_players_for_team(effective_min, red_humans, red_bots, TEAM_RED),
        check_minimum_players_for_team(effective_min, blue_humans, blue_bots, TEAM_BLUE),
    )
}

/// `G_CheckMinimumPlayers` for `GT_TOURNAMENT`, preferring to remove spectator
/// bots before active bots.
#[must_use]
pub const fn check_minimum_players_tournament(
    min_players: usize,
    max_clients: usize,
    human_count: usize,
    active_bots: usize,
    spectator_bots: usize,
) -> MinimumPlayersAction {
    if min_players == 0 {
        return MinimumPlayersAction::None;
    }
    let effective_min = if min_players >= max_clients {
        max_clients.saturating_sub(1)
    } else {
        min_players
    };
    let total_bots = active_bots.saturating_add(spectator_bots);
    let total = human_count.saturating_add(total_bots);
    if total < effective_min {
        MinimumPlayersAction::AddBot { team: TEAM_FREE }
    } else if total > effective_min && total_bots > 0 {
        if spectator_bots > 0 {
            MinimumPlayersAction::RemoveBot {
                team: TEAM_SPECTATOR,
            }
        } else {
            MinimumPlayersAction::RemoveBot { team: TEAM_FREE }
        }
    } else {
        MinimumPlayersAction::None
    }
}

/// Whether a client slot represents a human player or a bot (`SVF_BOT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientKind {
    /// Human client.
    #[default]
    Human,
    /// Server-side bot client.
    Bot,
}

/// Connection state mirrored from `clientConnected_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientConnection {
    /// Slot is empty (`CON_DISCONNECTED`).
    #[default]
    Disconnected,
    /// Client is connecting or waiting in the bot spawn queue (`CON_CONNECTING`).
    Connecting,
    /// Client is active in the match (`CON_CONNECTED`).
    Connected,
}

/// Lightweight client slot snapshot used by bot-counting and bot-removal helpers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotClientSlot {
    /// Current connection state.
    pub connection: ClientConnection,
    /// Human or bot kind.
    pub kind: ClientKind,
    /// `TEAM_*` session team.
    pub team: i32,
    /// Player netname (`pers.netname`).
    pub netname: String,
}

/// Counts connected human players, optionally filtered to a single `team`
/// (`G_CountHumanPlayers`).
#[must_use]
pub fn count_human_players(clients: &[BotClientSlot], team: Option<i32>) -> usize {
    clients
        .iter()
        .filter(|cl| {
            cl.connection == ClientConnection::Connected
                && cl.kind == ClientKind::Human
                && team.is_none_or(|t| cl.team == t)
        })
        .count()
}

/// Counts connected and connecting bots, optionally filtered to `team`
/// (`G_CountBotPlayers`).
#[must_use]
pub fn count_bot_players(clients: &[BotClientSlot], team: Option<i32>) -> usize {
    clients
        .iter()
        .filter(|cl| {
            cl.connection != ClientConnection::Disconnected
                && cl.kind == ClientKind::Bot
                && team.is_none_or(|t| cl.team == t)
        })
        .count()
}

/// Counts connected and connecting bots matching optional `name` and `team`
/// (`G_CountBotPlayersByName`).
#[must_use]
pub fn count_bot_players_by_name(
    clients: &[BotClientSlot],
    name: Option<&str>,
    team: Option<i32>,
) -> usize {
    clients
        .iter()
        .filter(|cl| {
            cl.connection != ClientConnection::Disconnected
                && cl.kind == ClientKind::Bot
                && team.is_none_or(|t| cl.team == t)
                && name.is_none_or(|n| cl.netname.eq_ignore_ascii_case(n))
        })
        .count()
}

/// Selects the first connected bot slot to kick (`G_RemoveRandomBot`).
#[must_use]
pub fn remove_random_bot_client(clients: &[BotClientSlot], team: Option<i32>) -> Option<usize> {
    clients.iter().position(|cl| {
        cl.connection == ClientConnection::Connected
            && cl.kind == ClientKind::Bot
            && team.is_none_or(|t| cl.team == t)
    })
}

/// Single entry in [`BotSpawnQueue`] (`botSpawnQueue_t`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BotSpawnEntry {
    client_num: i32,
    spawn_time: i32,
}

/// Fixed-depth delayed bot spawn queue (`botSpawnQueue` in `g_bot.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BotSpawnQueue {
    entries: [BotSpawnEntry; BOT_SPAWN_QUEUE_DEPTH],
}

impl BotSpawnQueue {
    /// Creates an empty spawn queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueues `client_num` to spawn at `level_time + delay_ms`
    /// (`AddBotToSpawnQueue`).
    ///
    /// Returns `Some(client_num)` when the queue is full (or `delay_ms <= 0`)
    /// so the caller can spawn the bot immediately, or `None` when queued.
    pub fn enqueue(&mut self, client_num: i32, level_time: i32, delay_ms: i32) -> Option<i32> {
        if delay_ms <= 0 {
            return Some(client_num);
        }
        let target_time = level_time.saturating_add(delay_ms).max(1);
        for entry in &mut self.entries {
            if entry.spawn_time == 0 {
                entry.client_num = client_num;
                entry.spawn_time = target_time;
                return None;
            }
        }
        Some(client_num)
    }

    /// Removes a pending spawn entry for `client_num` on disconnect
    /// (`G_RemoveQueuedBotBegin`).
    pub fn remove(&mut self, client_num: i32) {
        for entry in &mut self.entries {
            if entry.spawn_time != 0 && entry.client_num == client_num {
                entry.spawn_time = 0;
                return;
            }
        }
    }

    /// Drains all client numbers whose `spawn_time <= level_time`
    /// (`G_CheckBotSpawn`).
    pub fn poll_ready(&mut self, level_time: i32) -> Vec<i32> {
        let mut ready = Vec::new();
        for entry in &mut self.entries {
            if entry.spawn_time != 0 && entry.spawn_time <= level_time {
                ready.push(entry.client_num);
                entry.spawn_time = 0;
            }
        }
        ready
    }

    /// Number of bots currently waiting in the spawn queue.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.entries.iter().filter(|e| e.spawn_time != 0).count()
    }
}

/// Human player's end-of-match statistics for `UpdateTournamentInfo` (`g_arenas.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TournamentPlayerStats {
    /// Client slot index of the human player.
    pub client_num: i32,
    /// `TEAM_*` session team.
    pub team: i32,
    /// Total weapon shots fired (`accuracy_shots`).
    pub accuracy_shots: i32,
    /// Total weapon hits (`accuracy_hits`).
    pub accuracy_hits: i32,
    /// `PERS_IMPRESSIVE_COUNT`.
    pub impressive: i32,
    /// `PERS_EXCELLENT_COUNT`.
    pub excellent: i32,
    /// `PERS_GAUNTLET_FRAG_COUNT`.
    pub gauntlet: i32,
    /// `PERS_SCORE`.
    pub score: i32,
    /// `PERS_RANK`.
    pub rank: i32,
    /// `PERS_KILLED`.
    pub killed: i32,
}

/// Ranked client entry appended to the `postgame` command (`UpdateTournamentInfo`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TournamentRankEntry {
    /// Client slot index.
    pub client_num: i32,
    /// `PERS_RANK` (may include `RANK_TIED_FLAG`).
    pub rank: i32,
    /// `PERS_SCORE`.
    pub score: i32,
}

/// Formats the `postgame ...` command emitted by `UpdateTournamentInfo` in
/// `code/game/g_arenas.c`.
#[must_use]
pub fn format_tournament_postgame(
    player: TournamentPlayerStats,
    sorted_clients: &[TournamentRankEntry],
) -> String {
    let num_non_spectators = sorted_clients.len();
    let mut msg = if player.team == TEAM_SPECTATOR {
        format!(
            "postgame {num_non_spectators} {} 0 0 0 0 0 0",
            player.client_num
        )
    } else {
        let accuracy = if player.accuracy_shots > 0 {
            player.accuracy_hits.saturating_mul(100) / player.accuracy_shots
        } else {
            0
        };
        let perfect = i32::from(player.rank == 0 && player.killed == 0);
        format!(
            "postgame {num_non_spectators} {} {accuracy} {} {} {} {} {perfect}",
            player.client_num, player.impressive, player.excellent, player.gauntlet, player.score
        )
    };

    for entry in sorted_clients {
        let mut suffix = String::new();
        let _ = write!(
            suffix,
            " {} {} {}",
            entry.client_num, entry.rank, entry.score
        );
        if msg.len() + suffix.len() >= MAX_POSTGAME_MSG_LEN {
            break;
        }
        msg.push_str(&suffix);
    }

    msg
}

/// One player placement on the single-player victory podium
/// (`SpawnModelOnVictoryPad` in `code/game/g_arenas.c`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VictoryPadSlot {
    /// Client slot index placed on this pad.
    pub client_num: i32,
    /// Normalized place index (`rank & !RANK_TIED_FLAG`).
    pub place: i32,
    /// World origin of the podium player model.
    pub origin: [f32; 3],
    /// Facing Euler angles `[pitch, yaw, roll]` (pitch and roll cleared to `0.0`).
    pub angles: [f32; 3],
}

/// Full podium geometry computed by [`compute_victory_pads`]
/// (`SpawnModelsOnVictoryPads` + `SpawnPodium` in `code/game/g_arenas.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct VictoryPodiumLayout {
    /// World origin of the podium base model.
    pub podium_origin: [f32; 3],
    /// Yaw angle of the podium base facing the intermission camera.
    pub podium_yaw: f32,
    /// Up to 3 victory pad placements (1st, 2nd, and 3rd when > 2 players).
    pub slots: Vec<VictoryPadSlot>,
}

/// Computes the podium base transform and up to three victory pad player
/// placements (`SpawnModelsOnVictoryPads` in `code/game/g_arenas.c`).
#[must_use]
pub fn compute_victory_pads(
    intermission_origin: [f32; 3],
    intermission_angle: [f32; 3],
    podium_dist: f32,
    podium_drop: f32,
    sorted_clients: &[TournamentRankEntry],
) -> VictoryPodiumLayout {
    let (forward, _, _) = angle_vectors(&intermission_angle);
    let mut podium_origin = vector_ma(&intermission_origin, podium_dist, &forward);
    podium_origin[2] -= podium_drop;

    let to_camera = vector_subtract(&intermission_origin, &podium_origin);
    let mut facing = vectoangles(&to_camera);
    let podium_yaw = facing[1];
    facing[0] = 0.0;
    facing[2] = 0.0;

    let (pad_f, pad_r, pad_u) = angle_vectors(&facing);
    let offsets = [
        PODIUM_OFFSET_FIRST,
        PODIUM_OFFSET_SECOND,
        PODIUM_OFFSET_THIRD,
    ];

    let mut slots = Vec::new();
    for (entry, offset) in sorted_clients.iter().zip(offsets) {
        let mut origin = vector_ma(&podium_origin, offset[0], &pad_f);
        origin = vector_ma(&origin, offset[1], &pad_r);
        origin = vector_ma(&origin, offset[2], &pad_u);
        slots.push(VictoryPadSlot {
            client_num: entry.client_num,
            place: entry.rank & !RANK_TIED_FLAG,
            origin,
            angles: facing,
        });
    }

    VictoryPodiumLayout {
        podium_origin,
        podium_yaw,
        slots,
    }
}
