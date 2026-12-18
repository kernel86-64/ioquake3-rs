//! Botlib goal selection, item configuration, and level item tracking (`be_ai_goal.c`).
//!
//! Ported from `code/botlib/be_ai_goal.c` and `code/botlib/be_ai_goal.h`:
//!
//! * [`ItemInfo`] (`iteminfo_t`) and [`ItemConfig`] (`itemconfig_t`) parse
//!   Quake III Arena `botfiles/items.c` scripts through
//!   [`crate::precomp::Precompiler`] with virtual file loader / `PakSet`
//!   support (`#include "inv.h"`, macros, and `iteminfo "<classname>" { ... }`
//!   blocks).
//! * [`BotGoal`] (`bot_goal_t`), [`LevelItem`] (`levelitem_t`),
//!   [`MapLocation`] (`maplocation_t`), [`CampSpot`] (`campspot_t`),
//!   [`AvoidGoal`], [`BotGoalState`] (`bot_goalstate_t`), and [`GoalAi`]
//!   provide safe, context-owned equivalents of the C goal AI without global
//!   mutable state.
//! * [`init_level_items`] and [`update_entity_items`] scan BSP entities and
//!   dynamic `ET_ITEM` entities against [`ItemConfig`], resolve reachable AAS
//!   areas via [`crate::aas_world::AasWorld`], and track dropped item timeouts.
//! * [`choose_ltg_item`] and [`choose_nbg_item`] evaluate fuzzy item weights
//!   via [`crate::ai_weight::WeightConfig`] combined with AAS routing travel
//!   times from [`crate::aas_route::AasRouting`], avoid-goal expiry, game-type
//!   filtering, dropped-item bonus weights, and roam weights.
//!
//! Deliberate C bug fix in [`item_goal_in_vis_but_not_visible`]: C
//! `be_ai_goal.c` wrote `VectorAdd(goal->mins, goal->mins, middle)` before
//! scaling by `0.5`, which evaluated to `goal->origin + goal->mins` instead of
//! the bounding-box midpoint. This port computes the true midpoint
//! `goal.origin + (goal.mins + goal.maxs) * 0.5`.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use ioq3_qcommon::cm_load::{CONTENTS_PLAYERCLIP, CONTENTS_SOLID, CONTENTS_WATER, ClipMap};
use ioq3_qcommon::cm_trace::box_trace;
use ioq3_qcommon::pak::PakSet;
use ioq3_qcommon::q_math::{
    VEC3_ORIGIN, cross_product, dot_product, vector_add, vector_length, vector_normalize,
    vector_scale, vector_subtract,
};

use crate::aas_entity::{AasEntityManager, best_reachable_link_area};
use crate::aas_move::{
    AasMoveSettings, GroundState, PredictMovementInput, aas_client_movement_hit_bbox,
    aas_drop_to_floor, aas_drop_to_floor_with_clipmap, aas_point_contents, trace_client_bbox,
};
use crate::aas_route::AasRouting;
use crate::aas_world::{AasWorld, AreaId, PRESENCE_CROUCH, PRESENCE_NORMAL};
use crate::ai_weight::{WeightConfig, WeightError, interbreed_weight_configs, read_weight_config};
use crate::precomp::{PrecompError, Precompiler, SourceHandle, TT_FLOAT, TokenType};
use crate::structs::MAX_STRINGFIELD;

/// Maximum number of avoid-goal slots per [`BotGoalState`] (`MAX_AVOIDGOALS`).
pub const MAX_AVOIDGOALS: usize = 256;
/// Goal stack storage size (`MAX_GOALSTACK` in `be_ai_goal.h`).
///
/// Matches C's 1-based stack array of length 8, which holds up to
/// [`MAX_GOALSTACK_DEPTH`] (`MAX_GOALSTACK - 1 = 7`) active pushed goals.
pub const MAX_GOALSTACK: usize = 8;
/// Maximum number of active goals that can be pushed onto a goal stack
/// (`MAX_GOALSTACK - 1` in `be_ai_goal.c`).
pub const MAX_GOALSTACK_DEPTH: usize = MAX_GOALSTACK - 1;
/// Default maximum number of tracked level items (`max_levelitems` default).
pub const MAX_LEVELITEMS: usize = 256;
/// Default maximum number of item definitions (`max_iteminfo` default).
pub const MAX_ITEMINFO: usize = 256;
/// Maximum number of concurrent bot goal states (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;

/// Base folder inside Q3A pak archives for bot scripts (`BOTFILESBASEFOLDER`).
pub const BOTFILES_BASE_FOLDER: &str = "botfiles";
/// Default item configuration filename (`itemconfig` libvar default).
pub const DEFAULT_ITEM_CONFIG: &str = "items.c";
/// Default extra desirability weight added to dropped items (`droppedweight`).
pub const DEFAULT_DROPPED_WEIGHT: f32 = 1000.0;

/// Goal flag: none (`GFL_NONE`).
pub const GFL_NONE: i32 = 0;
/// Goal flag: item pickup goal (`GFL_ITEM`).
pub const GFL_ITEM: i32 = 1;
/// Goal flag: bot roam goal (`GFL_ROAM`).
pub const GFL_ROAM: i32 = 2;
/// Goal flag: dynamically dropped item (`GFL_DROPPED`).
pub const GFL_DROPPED: i32 = 4;

/// Level item flag: excluded in free-for-all (`IFL_NOTFREE`).
pub const IFL_NOTFREE: i32 = 1;
/// Level item flag: excluded in team games (`IFL_NOTTEAM`).
pub const IFL_NOTTEAM: i32 = 2;
/// Level item flag: excluded in single player (`IFL_NOTSINGLE`).
pub const IFL_NOTSINGLE: i32 = 4;
/// Level item flag: bots should never pick this item (`IFL_NOTBOT`).
pub const IFL_NOTBOT: i32 = 8;
/// Level item flag: bot roam goal (`IFL_ROAM`).
pub const IFL_ROAM: i32 = 16;

/// Minimum avoid-goal duration in seconds (`AVOID_MINIMUM_TIME`).
pub const AVOID_MINIMUM_TIME: f32 = 10.0;
/// Default avoid-goal duration when an item has `respawntime == 0` (`AVOID_DEFAULT_TIME`).
pub const AVOID_DEFAULT_TIME: f32 = 30.0;
/// Avoid-goal duration for dynamically dropped items (`AVOID_DROPPED_TIME`).
pub const AVOID_DROPPED_TIME: f32 = 10.0;
/// Lifetime in seconds for dynamically dropped level items before timeout.
pub const DROPPED_ITEM_TIMEOUT: f32 = 30.0;
/// Scale converting AAS travel time (hundredths of a second) to seconds (`TRAVELTIME_SCALE`).
pub const TRAVELTIME_SCALE: f32 = 0.01;

/// Game type: free for all (`GT_FFA`).
pub const GT_FFA: i32 = 0;
/// Game type: 1v1 tournament (`GT_TOURNAMENT`).
pub const GT_TOURNAMENT: i32 = 1;
/// Game type: single player (`GT_SINGLE_PLAYER`).
pub const GT_SINGLE_PLAYER: i32 = 2;
/// Game type: team deathmatch (`GT_TEAM`).
pub const GT_TEAM: i32 = 3;
/// Game type: capture the flag (`GT_CTF`).
pub const GT_CTF: i32 = 4;
/// Game type: one-flag CTF (`GT_1FCTF`).
pub const GT_1FCTF: i32 = 5;
/// Game type: overload / obelisk (`GT_OBELISK`).
pub const GT_OBELISK: i32 = 6;
/// Game type: harvester (`GT_HARVESTER`).
pub const GT_HARVESTER: i32 = 7;

/// Item category: none / misc (`ITEM_NONE` in `botfiles/items.c`).
pub const ITEM_NONE: i32 = 0;
/// Item category: ammunition (`ITEM_AMMO` in `botfiles/items.c`).
pub const ITEM_AMMO: i32 = 1;
/// Item category: weapon (`ITEM_WEAPON` in `botfiles/items.c`).
pub const ITEM_WEAPON: i32 = 2;
/// Item category: health (`ITEM_HEALTH` in `botfiles/items.c`).
pub const ITEM_HEALTH: i32 = 3;
/// Item category: armor (`ITEM_ARMOR` in `botfiles/items.c`).
pub const ITEM_ARMOR: i32 = 4;
/// Item category: powerup / holdable (`ITEM_POWERUP` in `botfiles/items.c`).
pub const ITEM_POWERUP: i32 = 5;
/// Item category: key (`ITEM_KEY` in `botfiles/items.c`).
pub const ITEM_KEY: i32 = 6;
/// Item category: flag / skull (`ITEM_FLAG` in `botfiles/items.c`).
pub const ITEM_FLAG: i32 = 7;
/// Item category: bot roam waypoint (`ITEM_ROAM` in `botfiles/items.c`).
pub const ITEM_ROAM: i32 = 8;

/// Entity type constant for pickup items (`ET_ITEM` in `bg_public.h`).
pub const ET_ITEM: i32 = crate::aas_entity::ET_ITEM;

const MAX_CLASSNAME_BYTES: usize = 32;
const MAX_BSP_ENTITIES: usize = 2048;
const AVOID_TRAVELTIME_SCALE: f64 = 0.009;
const TRAVELTIME_SCALE_F64: f64 = 0.01;
const LINK_ENTITY_MAX_DIST: f32 = 30.0;
const STALE_ENTITY_THRESHOLD: f32 = 0.5;
const C_TRACE_STACK_LIMIT: usize = 127;
const DEFAULT_LOCATION_MINS: [f32; 3] = [-8.0, -8.0, -8.0];
const DEFAULT_LOCATION_MAXS: [f32; 3] = [8.0, 8.0, 8.0];
const DEFAULT_NORMAL_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const DEFAULT_NORMAL_MAXS: [f32; 3] = [15.0, 15.0, 32.0];
const DEFAULT_CROUCH_MINS: [f32; 3] = [-15.0, -15.0, -24.0];
const DEFAULT_CROUCH_MAXS: [f32; 3] = [15.0, 15.0, 8.0];

/// Error returned by item configuration loading or goal state operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalError {
    /// Item or weight configuration file could not be opened.
    FileNotFound {
        /// Requested file path.
        filename: String,
        /// Underlying loader or I/O error detail.
        message: String,
    },
    /// Error emitted by [`Precompiler`] during preprocessing or tokenization.
    Precomp(PrecompError),
    /// Error emitted while loading fuzzy item weights.
    Weight(WeightError),
    /// Syntax, type, or unknown-field error while parsing an item config.
    Parse {
        /// File name where the error occurred.
        filename: String,
        /// 1-based line number where the error occurred.
        line: u32,
        /// Human-readable error message.
        message: String,
    },
    /// More than `max_iteminfo` `iteminfo` blocks were defined.
    TooManyItems {
        /// Item config file name.
        filename: String,
        /// Configured `max_iteminfo` limit.
        max_iteminfo: usize,
    },
    /// Goal state handle did not refer to an allocated [`BotGoalState`].
    InvalidGoalState {
        /// Numeric handle value.
        handle: i32,
    },
    /// Operation required a loaded [`ItemConfig`], but none was configured.
    ConfigNotLoaded,
    /// Pushing a goal would exceed [`MAX_GOALSTACK_DEPTH`].
    GoalStackOverflow,
}

impl fmt::Display for GoalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileNotFound { filename, message } => {
                write!(f, "couldn't load {filename}: {message}")
            }
            Self::Precomp(err) => write!(f, "{err}"),
            Self::Weight(err) => write!(f, "{err}"),
            Self::Parse {
                filename,
                line,
                message,
            } => {
                if filename.is_empty() {
                    write!(f, "line {line}: {message}")
                } else {
                    write!(f, "file {filename}, line {line}: {message}")
                }
            }
            Self::TooManyItems {
                filename,
                max_iteminfo,
            } => write!(
                f,
                "more than {max_iteminfo} item info defined in {filename}"
            ),
            Self::InvalidGoalState { handle } => write!(f, "invalid goal state {handle}"),
            Self::ConfigNotLoaded => f.write_str("item config not loaded"),
            Self::GoalStackOverflow => f.write_str("goal stack overflow"),
        }
    }
}

impl std::error::Error for GoalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Precomp(err) => Some(err),
            Self::Weight(err) => Some(err),
            Self::FileNotFound { .. }
            | Self::Parse { .. }
            | Self::TooManyItems { .. }
            | Self::InvalidGoalState { .. }
            | Self::ConfigNotLoaded
            | Self::GoalStackOverflow => None,
        }
    }
}

impl From<PrecompError> for GoalError {
    fn from(err: PrecompError) -> Self {
        Self::Precomp(err)
    }
}

impl From<WeightError> for GoalError {
    fn from(err: WeightError) -> Self {
        Self::Weight(err)
    }
}

/// Opaque 1-based handle identifying an allocated [`BotGoalState`]
/// (`1..=MAX_CLIENTS`, matching C's `int goalstate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GoalStateHandle(i32);

impl GoalStateHandle {
    /// Construct a handle from a C-style 1-based integer, returning `None` if
    /// outside `1..=MAX_CLIENTS`.
    #[must_use]
    pub fn from_raw(handle: i32) -> Option<Self> {
        let index = usize::try_from(handle).ok()?;
        (1..=MAX_CLIENTS).contains(&index).then_some(Self(handle))
    }

    /// 1-based slot index matching C's `botgoalstates[handle]`.
    #[must_use]
    pub fn index(self) -> usize {
        usize::try_from(self.0).unwrap_or(0)
    }

    /// Underlying C-style `i32` handle value (`1..=MAX_CLIENTS`).
    #[must_use]
    pub const fn as_raw(self) -> i32 {
        self.0
    }
}

/// Item definition parsed from an `iteminfo "<classname>" { ... }` block
/// (`iteminfo_t` in `be_ai_goal.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemInfo {
    /// Entity classname of the item (e.g. `"weapon_rocketlauncher"`).
    pub classname: String,
    /// Display / lookup name of the item (e.g. `"Rocket Launcher"`).
    pub name: String,
    /// Pickup model path (e.g. `"models/weapons2/rocketl/rocketl.md3"`).
    pub model: String,
    /// Network model index matching `botfiles/inv.h` (`MODELINDEX_*`).
    pub modelindex: i32,
    /// Item category (`ITEM_*` from `botfiles/items.c`, C field `type`).
    pub item_type: i32,
    /// Inventory slot index matching `botfiles/inv.h` (`INVENTORY_*`).
    pub index: i32,
    /// Respawn interval in seconds (`0.0` if unspecified).
    pub respawntime: f32,
    /// Pickup bounding box minimum.
    pub mins: [f32; 3],
    /// Pickup bounding box maximum.
    pub maxs: [f32; 3],
    /// 0-based sequential number in [`ItemConfig::items`].
    pub number: i32,
}

/// Parsed item configuration (`itemconfig_t` in `be_ai_goal.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemConfig {
    /// Item definitions in declaration order.
    pub items: Vec<ItemInfo>,
}

impl ItemConfig {
    /// Load and parse an item configuration file using a virtual file `loader`
    /// (`LoadItemConfig` in `be_ai_goal.c`) with the default [`MAX_ITEMINFO`]
    /// capacity (`256`).
    ///
    /// Configures [`Precompiler`] with `botfiles` as an include path and wraps
    /// `loader` so `"items.c"`, `"botfiles/items.c"`, and `#include "inv.h"`
    /// resolve transparently against `PakSet` archives and in-memory maps.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if the file cannot be opened, preprocessing fails,
    /// more than [`MAX_ITEMINFO`] items are defined, or any block is malformed.
    pub fn load<F>(filename: &str, loader: F) -> Result<Self, GoalError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        Self::load_with_max_items(filename, MAX_ITEMINFO, loader)
    }

    /// Load and parse an item configuration file with an explicit `max_iteminfo`
    /// capacity limit.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if the file cannot be opened, preprocessing fails,
    /// more than `max_iteminfo` items are defined, or any block is malformed.
    pub fn load_with_max_items<F>(
        filename: &str,
        max_iteminfo: usize,
        loader: F,
    ) -> Result<Self, GoalError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = Precompiler::new();
        pc.add_include_path(BOTFILES_BASE_FOLDER);
        pc.set_loader(wrap_botfiles_loader(loader));
        Self::load_with_precompiler_and_max(&mut pc, filename, max_iteminfo)
    }

    /// Load and parse an item configuration directly from a shared [`PakSet`].
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if `filename` or its `#include` targets are
    /// missing from `paks`, or if preprocessing/parsing fails.
    pub fn load_from_pak(paks: &Arc<PakSet>, filename: &str) -> Result<Self, GoalError> {
        let paks = Arc::clone(paks);
        Self::load(filename, move |path| paks.read_file(path).ok().flatten())
    }

    /// Load and parse an item configuration using an already-configured
    /// [`Precompiler`] with the default [`MAX_ITEMINFO`] capacity.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if the file cannot be opened, preprocessing fails,
    /// or any item block is malformed.
    pub fn load_with_precompiler(pc: &mut Precompiler, filename: &str) -> Result<Self, GoalError> {
        Self::load_with_precompiler_and_max(pc, filename, MAX_ITEMINFO)
    }

    /// Load and parse an item configuration using an already-configured
    /// [`Precompiler`] and explicit `max_iteminfo` limit.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if the file cannot be opened, preprocessing fails,
    /// more than `max_iteminfo` items are defined, or any block is malformed.
    pub fn load_with_precompiler_and_max(
        pc: &mut Precompiler,
        filename: &str,
        max_iteminfo: usize,
    ) -> Result<Self, GoalError> {
        let handle = open_botfile_source(pc, filename)?;
        let result = parse_item_config_handle(pc, handle, filename, max_iteminfo);
        pc.free_source(handle);
        result
    }

    /// Parse an item configuration directly from an in-memory string.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if preprocessing or item parsing fails.
    pub fn load_from_str(name: &str, source: &str) -> Result<Self, GoalError> {
        Self::load_from_memory_with_max(name, source.as_bytes(), MAX_ITEMINFO)
    }

    /// Parse an item configuration directly from an in-memory byte slice.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if preprocessing or item parsing fails.
    pub fn load_from_memory(name: &str, bytes: &[u8]) -> Result<Self, GoalError> {
        Self::load_from_memory_with_max(name, bytes, MAX_ITEMINFO)
    }

    /// Parse an item configuration from an in-memory byte slice with an
    /// explicit `max_iteminfo` capacity limit.
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if preprocessing or item parsing fails, or if
    /// more than `max_iteminfo` items are defined.
    pub fn load_from_memory_with_max(
        name: &str,
        bytes: &[u8],
        max_iteminfo: usize,
    ) -> Result<Self, GoalError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(name, bytes)?;
        let result = parse_item_config_handle(&mut pc, handle, name, max_iteminfo);
        pc.free_source(handle);
        result
    }

    /// Number of loaded [`ItemInfo`] definitions (`numiteminfo`).
    #[must_use]
    pub fn num_items(&self) -> usize {
        self.items.len()
    }

    /// Look up an [`ItemInfo`] by 0-based index.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&ItemInfo> {
        self.items.get(index)
    }

    /// Find the first [`ItemInfo`] matching `classname` exactly (C `strcmp`).
    #[must_use]
    pub fn item_by_classname(&self, classname: &str) -> Option<(usize, &ItemInfo)> {
        self.items
            .iter()
            .enumerate()
            .find(|(_, item)| item.classname == classname)
    }

    /// Find the first [`ItemInfo`] whose display [`ItemInfo::name`] matches
    /// `name` case-insensitively (C `Q_stricmp`).
    #[must_use]
    pub fn item_by_name(&self, name: &str) -> Option<(usize, &ItemInfo)> {
        self.items
            .iter()
            .enumerate()
            .find(|(_, item)| item.name.eq_ignore_ascii_case(name))
    }

    /// Find the first [`ItemInfo`] with the given non-zero `modelindex`.
    #[must_use]
    pub fn item_by_modelindex(&self, modelindex: i32) -> Option<(usize, &ItemInfo)> {
        if modelindex == 0 {
            return None;
        }
        self.items
            .iter()
            .enumerate()
            .find(|(_, item)| item.modelindex == modelindex)
    }

    /// Build the item-to-fuzzy-weight lookup table (`ItemWeightIndex` in
    /// `be_ai_goal.c`).
    #[must_use]
    pub fn item_weight_index(&self, weights: &WeightConfig) -> Vec<Option<usize>> {
        item_weight_index(weights, self)
    }
}

/// Convenience wrapper for [`ItemConfig::load`] (`LoadItemConfig` in
/// `be_ai_goal.c`).
///
/// # Errors
///
/// Returns [`GoalError`] if `filename` cannot be opened, preprocessing fails,
/// or any item definition is invalid.
pub fn load_item_config<F>(filename: &str, loader: F) -> Result<ItemConfig, GoalError>
where
    F: FnMut(&str) -> Option<Vec<u8>> + 'static,
{
    ItemConfig::load(filename, loader)
}

/// Map each item in `config` to its fuzzy weight index in `weights` by exact
/// [`ItemInfo::classname`] (`ItemWeightIndex` in `be_ai_goal.c`).
#[must_use]
pub fn item_weight_index(weights: &WeightConfig, config: &ItemConfig) -> Vec<Option<usize>> {
    config
        .items
        .iter()
        .map(|item| weights.find_fuzzy_weight(&item.classname))
        .collect()
}

/// A bot navigation / pickup goal (`bot_goal_t` in `be_ai_goal.h`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BotGoal {
    /// World origin of the goal.
    pub origin: [f32; 3],
    /// AAS area number of the goal (`0` if unknown/invalid).
    pub areanum: i32,
    /// Bounding box minimum relative to `origin`.
    pub mins: [f32; 3],
    /// Bounding box maximum relative to `origin`.
    pub maxs: [f32; 3],
    /// Linked entity number (`0` if none).
    pub entitynum: i32,
    /// Unique goal / level item number (`0` for non-item goals).
    pub number: i32,
    /// Goal flags bitmask (`GFL_*`).
    pub flags: i32,
    /// Index into [`ItemConfig::items`] (`0` for non-item goals).
    pub iteminfo: i32,
}

/// A static map pickup or dynamically dropped item (`levelitem_t` in
/// `be_ai_goal.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LevelItem {
    /// Unique level item number (`1..=numlevelitems`, or `numlevelitems + ent` for dropped items).
    pub number: i32,
    /// Index into [`ItemConfig::items`].
    pub iteminfo: usize,
    /// Item flags bitmask (`IFL_*`).
    pub flags: i32,
    /// Fixed weight multiplier for `item_botroam` entities.
    pub weight: f32,
    /// World origin of the item (after floor drop for static non-floating items).
    pub origin: [f32; 3],
    /// Reachable AAS area number (`0` if unreachable).
    pub goalareanum: i32,
    /// Goal origin within [`Self::goalareanum`].
    pub goalorigin: [f32; 3],
    /// Linked runtime entity number (`0` if unlinked).
    pub entitynum: i32,
    /// Absolute AAS timestamp after which a dropped item expires (`0.0` for static items).
    pub timeout: f32,
}

/// Named map location parsed from a `target_location` BSP entity
/// (`maplocation_t` in `be_ai_goal.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapLocation {
    /// World origin of the location.
    pub origin: [f32; 3],
    /// AAS area containing `origin` (`0` if in solid).
    pub areanum: i32,
    /// Location name from the BSP `"message"` key.
    pub name: String,
}

/// Camp spot parsed from an `info_camp` BSP entity (`campspot_t` in
/// `be_ai_goal.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CampSpot {
    /// World origin of the camp spot.
    pub origin: [f32; 3],
    /// AAS area containing `origin` (always `> 0`; spots in solid are skipped).
    pub areanum: i32,
    /// Camp spot name from the BSP `"message"` key.
    pub name: String,
    /// Camp range from the BSP `"range"` key.
    pub range: f32,
    /// Camp weight from the BSP `"weight"` key.
    pub weight: f32,
    /// Camp wait duration from the BSP `"wait"` key.
    pub wait: f32,
    /// Camp randomization factor from the BSP `"random"` key.
    pub random: f32,
}

/// Entry in a bot's avoid-goal table (`avoidgoals[i]` + `avoidgoaltimes[i]`
/// in `be_ai_goal.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AvoidGoal {
    /// Goal number being avoided.
    pub number: i32,
    /// Absolute AAS timestamp until which this goal should be avoided.
    pub time: f32,
}

/// Parsed BSP entity key-value pairs (`bsp_entity_t` in `be_aas_bspq3.c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BspEntity {
    /// Key-value epairs in source order.
    pub epairs: Vec<(String, String)>,
}

impl BspEntity {
    /// Return the value for `key`, matching C's prepended epair list (last
    /// occurrence wins when a key appears more than once).
    #[must_use]
    pub fn value(&self, key: &str) -> Option<&str> {
        self.epairs
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Return the entity's `"classname"` epair, if present.
    #[must_use]
    pub fn classname(&self) -> Option<&str> {
        self.value("classname")
    }

    /// Parse an integer epair using C `atoi`-style leading-integer parsing
    /// (`AAS_IntForBSPEpairKey`).
    #[must_use]
    pub fn int_value(&self, key: &str) -> Option<i32> {
        self.value(key).map(parse_c_int)
    }

    /// Parse a floating-point epair (`AAS_FloatForBSPEpairKey`).
    #[must_use]
    pub fn float_value(&self, key: &str) -> Option<f32> {
        self.value(key).map(parse_c_float)
    }

    /// Parse a 3-component vector epair (`AAS_VectorForBSPEpairKey`).
    #[must_use]
    pub fn vec3_value(&self, key: &str) -> Option<[f32; 3]> {
        let raw = self.value(key)?;
        let mut out = [0.0_f32; 3];
        for (slot, part) in out.iter_mut().zip(raw.split_ascii_whitespace()) {
            *slot = parse_c_float(part);
        }
        Some(out)
    }
}

/// Parse a Quake III BSP entity lump string into [`BspEntity`] records
/// (`AAS_ParseBSPEntities` in `be_aas_bspq3.c`).
///
/// Mirrors C's `SCFL_NOSTRINGWHITESPACES | SCFL_NOSTRINGESCAPECHARS`
/// tokenization so Windows-style backslashes inside values (such as
/// `"music\sonic5.wav"`) are preserved verbatim without escape decoding.
#[must_use]
pub fn parse_bsp_entities(entity_string: &str) -> Vec<BspEntity> {
    let bytes = entity_string.as_bytes();
    let mut pos = 0_usize;
    let mut entities = Vec::new();

    while entities.len() < MAX_BSP_ENTITIES {
        skip_bsp_ws_and_comments(bytes, &mut pos);
        if pos >= bytes.len() {
            break;
        }
        if bytes[pos] != b'{' {
            // Malformed entity lump: C frees all parsed entities and aborts.
            return Vec::new();
        }
        pos += 1;

        let mut epairs = Vec::new();
        let mut closed = false;
        while pos < bytes.len() {
            skip_bsp_ws_and_comments(bytes, &mut pos);
            if pos >= bytes.len() {
                break;
            }
            if bytes[pos] == b'}' {
                pos += 1;
                closed = true;
                break;
            }
            let Some(key) = read_bsp_quoted_string(bytes, &mut pos) else {
                return Vec::new();
            };
            skip_bsp_ws_and_comments(bytes, &mut pos);
            let Some(val) = read_bsp_quoted_string(bytes, &mut pos) else {
                return Vec::new();
            };
            epairs.push((key, val));
        }

        if !closed {
            return Vec::new();
        }
        entities.push(BspEntity { epairs });
    }

    entities
}

/// Per-bot goal AI state (`bot_goalstate_t` in `be_ai_goal.c`).
#[derive(Clone, Debug, Default)]
pub struct BotGoalState {
    /// Loaded fuzzy item weight configuration (`itemweightconfig`).
    pub itemweightconfig: Option<WeightConfig>,
    /// Index mapping [`ItemInfo::number`] (`0..num_items`) to a weight index
    /// inside [`Self::itemweightconfig`] (`None` matches C's `-1`).
    pub itemweightindex: Vec<Option<usize>>,
    /// Client number owning this goal state (`client`).
    pub client: i32,
    /// Last AAS area with outgoing reachabilities the bot occupied
    /// (`lastreachabilityarea`).
    pub lastreachabilityarea: i32,
    /// Active goal stack; the last element is the top goal (capacity
    /// [`MAX_GOALSTACK_DEPTH`] = `MAX_GOALSTACK - 1`).
    pub goalstack: Vec<BotGoal>,
    /// Avoid-goal entries (capacity [`MAX_AVOIDGOALS`]).
    pub avoidgoals: Vec<AvoidGoal>,
}

impl BotGoalState {
    /// Create a fresh goal state for `client` with an empty stack, no avoid
    /// goals, and no item weights loaded.
    #[must_use]
    pub fn new(client: i32) -> Self {
        Self {
            client,
            ..Self::default()
        }
    }

    /// Reset the goal stack and avoid-goal table while keeping loaded item
    /// weights (`BotResetGoalState` in `be_ai_goal.c`).
    pub fn reset(&mut self) {
        self.goalstack.clear();
        self.avoidgoals.clear();
    }

    /// Attach a [`WeightConfig`] and build [`Self::itemweightindex`] against
    /// `config` (`BotLoadItemWeights` + `ItemWeightIndex`).
    pub fn set_item_weights(&mut self, config: &ItemConfig, weights: WeightConfig) {
        self.itemweightindex = item_weight_index(&weights, config);
        self.itemweightconfig = Some(weights);
    }

    /// Release installed item weights and clear [`Self::itemweightindex`]
    /// (`BotFreeItemWeights`).
    pub fn free_item_weights(&mut self) {
        self.itemweightconfig = None;
        self.itemweightindex.clear();
    }

    /// Push `goal` onto the top of the goal stack (`BotPushGoal`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::GoalStackOverflow`] if the stack already contains
    /// [`MAX_GOALSTACK_DEPTH`] goals.
    pub fn push_goal(&mut self, goal: BotGoal) -> Result<(), GoalError> {
        if self.goalstack.len() >= MAX_GOALSTACK_DEPTH {
            return Err(GoalError::GoalStackOverflow);
        }
        self.goalstack.push(goal);
        Ok(())
    }

    /// Pop the top goal off the goal stack (`BotPopGoal`).
    pub fn pop_goal(&mut self) -> Option<BotGoal> {
        self.goalstack.pop()
    }

    /// Clear all goals from the goal stack (`BotEmptyGoalStack`).
    pub fn empty_goal_stack(&mut self) {
        self.goalstack.clear();
    }

    /// Return a copy of the top goal without popping it (`BotGetTopGoal`).
    #[must_use]
    pub fn get_top_goal(&self) -> Option<BotGoal> {
        self.goalstack.last().copied()
    }

    /// Return a copy of the second goal from the top (`BotGetSecondGoal`).
    #[must_use]
    pub fn get_second_goal(&self) -> Option<BotGoal> {
        let len = self.goalstack.len();
        if len < 2 {
            None
        } else {
            self.goalstack.get(len - 2).copied()
        }
    }

    /// Clear all avoid goals (`BotResetAvoidGoals`).
    pub fn reset_avoid_goals(&mut self) {
        self.avoidgoals.clear();
    }

    /// Add or refresh an avoid-goal entry expiring at `aas_time + avoidtime`
    /// (`BotAddToAvoidGoals` in `be_ai_goal.c`).
    ///
    /// If `number` is already stored, its expiry is updated in place; otherwise
    /// the first expired slot (`entry.time < aas_time`) is reused, or a new
    /// entry is appended up to [`MAX_AVOIDGOALS`].
    pub fn add_avoid_goal_time(&mut self, number: i32, avoidtime: f32, aas_time: f32) {
        let expiry = aas_time + avoidtime;
        if let Some(existing) = self
            .avoidgoals
            .iter_mut()
            .find(|entry| entry.number == number)
        {
            existing.time = expiry;
            return;
        }
        if let Some(expired) = self
            .avoidgoals
            .iter_mut()
            .find(|entry| entry.time < aas_time)
        {
            expired.number = number;
            expired.time = expiry;
            return;
        }
        if self.avoidgoals.len() < MAX_AVOIDGOALS {
            self.avoidgoals.push(AvoidGoal {
                number,
                time: expiry,
            });
        }
    }

    /// Remove an active avoid-goal entry for `number` (`BotRemoveFromAvoidGoals`).
    pub fn remove_from_avoid_goals(&mut self, number: i32, aas_time: f32) {
        if let Some(idx) = self
            .avoidgoals
            .iter()
            .position(|entry| entry.number == number && entry.time >= aas_time)
        {
            self.avoidgoals.remove(idx);
        }
    }

    /// Remaining avoid duration in seconds for `number` at `aas_time`, or
    /// `0.0` if not avoided or expired (`BotAvoidGoalTime`).
    #[must_use]
    pub fn avoid_goal_time(&self, number: i32, aas_time: f32) -> f32 {
        for entry in &self.avoidgoals {
            if entry.number == number && entry.time >= aas_time {
                return entry.time - aas_time;
            }
        }
        0.0
    }

    /// Set the avoid duration for `number` (`BotSetAvoidGoalTime`).
    ///
    /// When `avoidtime < 0.0`, resolves the respawn time from `levelitems` and
    /// `config` (falling back to [`AVOID_DEFAULT_TIME`] if `0.0`, clamped up to
    /// [`AVOID_MINIMUM_TIME`]). Otherwise sets `aas_time + avoidtime` directly.
    pub fn set_avoid_goal_time(
        &mut self,
        number: i32,
        avoidtime: f32,
        aas_time: f32,
        config: Option<&ItemConfig>,
        levelitems: &[LevelItem],
    ) {
        if avoidtime < 0.0 {
            let Some(ic) = config else {
                return;
            };
            let Some(li) = levelitems.iter().find(|li| li.number == number) else {
                return;
            };
            let Some(info) = ic.items.get(li.iteminfo) else {
                return;
            };
            let resolved = resolve_respawn_avoid_time(info.respawntime);
            self.add_avoid_goal_time(number, resolved, aas_time);
        } else {
            self.add_avoid_goal_time(number, avoidtime, aas_time);
        }
    }
}

/// Selection mode for fuzzy weight evaluation in [`GoalAi`] item selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FuzzyMode {
    Deterministic,
    Undecided,
}

/// Safe, context-owned goal AI manager replacing the file-scope globals in
/// `code/botlib/be_ai_goal.c` (`itemconfig`, `levelitems`, `maplocations`,
/// `campspots`, `g_gametype`, `droppedweight`, and `botgoalstates`).
#[derive(Debug)]
pub struct GoalAi {
    itemconfig: Option<ItemConfig>,
    levelitems: Vec<LevelItem>,
    numlevelitems: i32,
    max_levelitems: usize,
    maplocations: Vec<MapLocation>,
    campspots: Vec<CampSpot>,
    gametype: i32,
    dropped_weight: f32,
    states: Vec<Option<BotGoalState>>,
}

impl Default for GoalAi {
    fn default() -> Self {
        Self::new()
    }
}

impl GoalAi {
    /// Create an empty goal AI manager with default limits ([`MAX_LEVELITEMS`],
    /// [`GT_FFA`], [`DEFAULT_DROPPED_WEIGHT`]) and [`MAX_CLIENTS`] free goal
    /// state slots.
    #[must_use]
    pub fn new() -> Self {
        let mut states = Vec::with_capacity(MAX_CLIENTS + 1);
        states.resize_with(MAX_CLIENTS + 1, || None);
        Self {
            itemconfig: None,
            levelitems: Vec::new(),
            numlevelitems: 0,
            max_levelitems: MAX_LEVELITEMS,
            maplocations: Vec::new(),
            campspots: Vec::new(),
            gametype: GT_FFA,
            dropped_weight: DEFAULT_DROPPED_WEIGHT,
            states,
        }
    }

    /// Create a goal AI manager pre-initialized with `config`.
    #[must_use]
    pub fn with_config(config: ItemConfig) -> Self {
        let mut ai = Self::new();
        ai.itemconfig = Some(config);
        ai
    }

    /// Load an [`ItemConfig`] using a virtual file loader (`BotSetupGoalAI`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if loading or parsing `filename` fails.
    pub fn setup_with_loader<F>(&mut self, filename: &str, loader: F) -> Result<(), GoalError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        self.itemconfig = Some(ItemConfig::load(filename, loader)?);
        Ok(())
    }

    /// Load an [`ItemConfig`] directly from a shared [`PakSet`].
    ///
    /// # Errors
    ///
    /// Returns [`GoalError`] if loading or parsing `filename` fails.
    pub fn setup_from_pak(&mut self, paks: &Arc<PakSet>, filename: &str) -> Result<(), GoalError> {
        self.itemconfig = Some(ItemConfig::load_from_pak(paks, filename)?);
        Ok(())
    }

    /// Install a pre-loaded [`ItemConfig`].
    pub fn set_config(&mut self, config: ItemConfig) {
        self.itemconfig = Some(config);
    }

    /// Currently loaded [`ItemConfig`], if any.
    #[must_use]
    pub fn config(&self) -> Option<&ItemConfig> {
        self.itemconfig.as_ref()
    }

    /// Active game type (`GT_*`, matching `g_gametype` in `be_ai_goal.c`).
    #[must_use]
    pub const fn gametype(&self) -> i32 {
        self.gametype
    }

    /// Set the active game type (`GT_*`).
    pub fn set_gametype(&mut self, gametype: i32) {
        self.gametype = gametype;
    }

    /// Extra desirability weight added to dynamically dropped items
    /// (`droppedweight`, default [`DEFAULT_DROPPED_WEIGHT`]).
    #[must_use]
    pub const fn dropped_weight(&self) -> f32 {
        self.dropped_weight
    }

    /// Configure the extra desirability weight added to dropped items.
    pub fn set_dropped_weight(&mut self, weight: f32) {
        self.dropped_weight = weight;
    }

    /// Maximum number of simultaneously tracked level items (`max_levelitems`).
    #[must_use]
    pub const fn max_levelitems(&self) -> usize {
        self.max_levelitems
    }

    /// Configure the maximum number of simultaneously tracked level items.
    pub fn set_max_levelitems(&mut self, max_levelitems: usize) {
        self.max_levelitems = max_levelitems;
    }

    /// All currently tracked static and dropped [`LevelItem`]s in C list order
    /// (most recently added first).
    #[must_use]
    pub fn level_items(&self) -> &[LevelItem] {
        &self.levelitems
    }

    /// Mutable access to tracked [`LevelItem`]s (e.g. for tests or custom
    /// entity linking).
    pub fn level_items_mut(&mut self) -> &mut [LevelItem] {
        &mut self.levelitems
    }

    /// Number of static level items discovered by the last
    /// [`Self::init_level_items`] (`numlevelitems`).
    #[must_use]
    pub const fn num_level_items(&self) -> i32 {
        self.numlevelitems
    }

    /// Parsed `target_location` map locations in C list order.
    #[must_use]
    pub fn map_locations(&self) -> &[MapLocation] {
        &self.maplocations
    }

    /// Parsed `info_camp` camp spots in C list order.
    #[must_use]
    pub fn camp_spots(&self) -> &[CampSpot] {
        &self.campspots
    }

    /// Shut down goal AI, clearing the loaded config, level items, info
    /// entities, and all allocated goal states (`BotShutdownGoalAI`).
    pub fn shutdown(&mut self) {
        self.itemconfig = None;
        self.levelitems.clear();
        self.numlevelitems = 0;
        self.maplocations.clear();
        self.campspots.clear();
        for slot in self.states.iter_mut().skip(1) {
            *slot = None;
        }
    }

    /// Scan BSP entities against [`Self::config`] and `world` to initialize
    /// `target_location`s, `info_camp` spots, and static map [`LevelItem`]s
    /// (`BotInitLevelItems` + `BotInitInfoEntities`).
    ///
    /// Pass `clip_map = Some(cm)` when BSP collision data is loaded for exact
    /// item floor dropping, water checks, and jump-pad reachability checks;
    /// pass `None` to fall back to AAS-only geometry queries.
    pub fn init_level_items(
        &mut self,
        entity_string: &str,
        world: &AasWorld,
        clip_map: Option<&ClipMap>,
    ) {
        let entities = parse_bsp_entities(entity_string);
        self.init_level_items_from_entities(&entities, world, clip_map);
    }

    /// Initialize info entities and level items from pre-parsed [`BspEntity`]
    /// records.
    pub fn init_level_items_from_entities(
        &mut self,
        entities: &[BspEntity],
        world: &AasWorld,
        clip_map: Option<&ClipMap>,
    ) {
        self.init_info_entities(entities, world);
        self.levelitems.clear();
        self.numlevelitems = 0;

        let Some(ic) = self.itemconfig.as_ref() else {
            return;
        };

        for ent in entities {
            let Some(classname) = ent.classname() else {
                continue;
            };
            let spawnflags = ent.int_value("spawnflags").unwrap_or(0);
            let Some((item_idx, item)) = ic.item_by_classname(classname) else {
                continue;
            };
            let Some(mut origin) = ent.vec3_value("origin") else {
                continue;
            };

            let mut goalareanum = 0_i32;
            if (spawnflags & 1) != 0 {
                let contents = point_contents_env(world, clip_map, origin);
                if (contents & CONTENTS_WATER) == 0 {
                    let end = [origin[0], origin[1], origin[2] - 32.0];
                    let fraction = trace_floating_item_down(
                        world, clip_map, origin, end, item.mins, item.maxs,
                    );
                    if fraction >= 1.0 {
                        goalareanum = best_reachable_from_jump_pad_area(
                            world, clip_map, entities, origin, item.mins, item.maxs,
                        );
                        if goalareanum == 0 {
                            continue;
                        }
                    }
                }
            }

            if self.levelitems.len() >= self.max_levelitems {
                return;
            }

            self.numlevelitems = self.numlevelitems.saturating_add(1);
            let mut flags = 0_i32;
            if ent.int_value("notfree").unwrap_or(0) != 0 {
                flags |= IFL_NOTFREE;
            }
            if ent.int_value("notteam").unwrap_or(0) != 0 {
                flags |= IFL_NOTTEAM;
            }
            if ent.int_value("notsingle").unwrap_or(0) != 0 {
                flags |= IFL_NOTSINGLE;
            }
            if ent.int_value("notbot").unwrap_or(0) != 0 {
                flags |= IFL_NOTBOT;
            }
            let mut weight = 0.0_f32;
            if classname == "item_botroam" {
                flags |= IFL_ROAM;
                weight = ent.float_value("weight").unwrap_or(0.0);
            }

            if (spawnflags & 1) == 0 {
                let dropped = match clip_map {
                    Some(cm) => aas_drop_to_floor_with_clipmap(cm, origin, item.mins, item.maxs),
                    None => aas_drop_to_floor(world, origin, item.mins, item.maxs),
                };
                if let Some(landed) = dropped {
                    origin = landed;
                }
            }

            let (resolved_area, goalorigin) = if goalareanum != 0 {
                (goalareanum, origin)
            } else {
                best_reachable_area(world, origin, item.mins, item.maxs)
            };

            let li = LevelItem {
                number: self.numlevelitems,
                iteminfo: item_idx,
                flags,
                weight,
                origin,
                goalareanum: resolved_area,
                goalorigin,
                entitynum: 0,
                timeout: 0.0,
            };
            // Prepend to match C `AddLevelItemToList` head-insertion order.
            self.levelitems.insert(0, li);
        }
    }

    fn init_info_entities(&mut self, entities: &[BspEntity], world: &AasWorld) {
        self.maplocations.clear();
        self.campspots.clear();

        for ent in entities {
            let Some(classname) = ent.classname() else {
                continue;
            };
            if classname == "target_location" {
                let origin = ent.vec3_value("origin").unwrap_or(VEC3_ORIGIN);
                let name = ent.value("message").unwrap_or_default().to_string();
                let areanum = world.point_area_num(origin).map_or(0, AreaId::as_i32);
                self.maplocations.insert(
                    0,
                    MapLocation {
                        origin,
                        areanum,
                        name,
                    },
                );
            } else if classname == "info_camp" {
                let origin = ent.vec3_value("origin").unwrap_or(VEC3_ORIGIN);
                let areanum = world.point_area_num(origin).map_or(0, AreaId::as_i32);
                if areanum == 0 {
                    continue;
                }
                self.campspots.insert(
                    0,
                    CampSpot {
                        origin,
                        areanum,
                        name: ent.value("message").unwrap_or_default().to_string(),
                        range: ent.float_value("range").unwrap_or(0.0),
                        weight: ent.float_value("weight").unwrap_or(0.0),
                        wait: ent.float_value("wait").unwrap_or(0.0),
                        random: ent.float_value("random").unwrap_or(0.0),
                    },
                );
            }
        }
    }

    /// Update dynamic item entities: expire timed-out dropped items, link
    /// stationary `ET_ITEM` entities to nearby static [`LevelItem`]s, handle
    /// reused entity slots, and register newly dropped items
    /// (`BotUpdateEntityItems` in `be_ai_goal.c`).
    pub fn update_entity_items(
        &mut self,
        world: &AasWorld,
        entities: &AasEntityManager,
        aas_time: f32,
    ) {
        // Expire timed-out dynamically dropped items.
        self.levelitems
            .retain(|li| li.timeout == 0.0 || li.timeout >= aas_time);

        let Some(ic) = self.itemconfig.as_ref() else {
            return;
        };

        let mut next_ent = entities.next_entity(0);
        while let Some(ent) = next_ent {
            next_ent = entities.next_entity(ent);

            if entities.entity_type(ent) != ET_ITEM {
                continue;
            }
            let modelindex = entities.entity_model_index(ent);
            if modelindex == 0 {
                continue;
            }
            let Some(entinfo) = entities.entity_info(ent) else {
                continue;
            };
            // Skip entities that are still moving.
            if !vector_equal(entinfo.origin, entinfo.last_vis_origin) {
                continue;
            }
            let Ok(ent_i32) = i32::try_from(ent) else {
                continue;
            };

            // 1. Check whether `ent` is already linked to a level item.
            if update_existing_entity_item(
                &mut self.levelitems,
                ic,
                world,
                ent_i32,
                modelindex,
                entinfo.origin,
            ) {
                continue;
            }

            // 2. Try to link `ent` to an unlinked static level item within 30 units.
            if link_static_entity_item(
                &mut self.levelitems,
                self.gametype,
                ic,
                world,
                ent_i32,
                modelindex,
                entinfo.origin,
            ) {
                continue;
            }

            // 3. Otherwise register as a dynamically dropped item (30s timeout).
            add_dropped_entity_item(
                &mut self.levelitems,
                self.numlevelitems,
                self.max_levelitems,
                ic,
                world,
                ent_i32,
                modelindex,
                entinfo.origin,
                aas_time,
            );
        }
    }

    /// Return the display name of the level item with `number` (`BotGoalName`).
    #[must_use]
    pub fn goal_name(&self, number: i32) -> Option<&str> {
        let ic = self.itemconfig.as_ref()?;
        let li = self.levelitems.iter().find(|li| li.number == number)?;
        ic.items.get(li.iteminfo).map(|info| info.name.as_str())
    }

    /// Search for a level item goal whose [`ItemInfo::name`] matches `name`
    /// case-insensitively (`BotGetLevelItemGoal`).
    ///
    /// Pass `index < 0` to start at the head of [`Self::level_items`], or pass
    /// the previously returned [`BotGoal::number`] to continue after that item.
    #[must_use]
    pub fn get_level_item_goal(&self, index: i32, name: &str) -> Option<BotGoal> {
        let ic = self.itemconfig.as_ref()?;
        let start = if index >= 0 {
            let pos = self.levelitems.iter().position(|li| li.number == index)?;
            pos.saturating_add(1)
        } else {
            0
        };

        for li in self.levelitems.get(start..)? {
            if !item_allowed_for_gametype(li.flags, self.gametype) {
                continue;
            }
            if (li.flags & IFL_NOTBOT) != 0 {
                continue;
            }
            let Some(info) = ic.items.get(li.iteminfo) else {
                continue;
            };
            if info.name.eq_ignore_ascii_case(name) {
                let flags = if li.timeout == 0.0 {
                    GFL_ITEM
                } else {
                    GFL_ITEM | GFL_DROPPED
                };
                return Some(BotGoal {
                    origin: li.goalorigin,
                    areanum: li.goalareanum,
                    mins: info.mins,
                    maxs: info.maxs,
                    entitynum: li.entitynum,
                    number: li.number,
                    flags,
                    iteminfo: i32::try_from(li.iteminfo).unwrap_or(0),
                });
            }
        }
        None
    }

    /// Look up a `target_location` goal by case-insensitive `name`
    /// (`BotGetMapLocationGoal`).
    #[must_use]
    pub fn get_map_location_goal(&self, name: &str) -> Option<BotGoal> {
        self.maplocations
            .iter()
            .find(|ml| ml.name.eq_ignore_ascii_case(name))
            .map(|ml| BotGoal {
                origin: ml.origin,
                areanum: ml.areanum,
                mins: DEFAULT_LOCATION_MINS,
                maxs: DEFAULT_LOCATION_MAXS,
                entitynum: 0,
                number: 0,
                flags: GFL_NONE,
                iteminfo: 0,
            })
    }

    /// Iterate `info_camp` camp spots starting at 0-based cursor `num`
    /// (`BotGetNextCampSpotGoal`).
    ///
    /// Negative `num` is clamped to `0`. Returns `Some((next_num, goal))` when
    /// a camp spot exists at `num.max(0)`, or `None` when exhausted.
    #[must_use]
    pub fn get_next_camp_spot_goal(&self, num: i32) -> Option<(i32, BotGoal)> {
        let clamped = num.max(0);
        let idx = usize::try_from(clamped).ok()?;
        let cs = self.campspots.get(idx)?;
        let goal = BotGoal {
            origin: cs.origin,
            areanum: cs.areanum,
            mins: DEFAULT_LOCATION_MINS,
            maxs: DEFAULT_LOCATION_MAXS,
            entitynum: 0,
            number: 0,
            flags: GFL_NONE,
            iteminfo: 0,
        };
        Some((clamped.saturating_add(1), goal))
    }

    /// Allocate a new [`BotGoalState`] for `client` and return its 1-based
    /// handle (`BotAllocGoalState`).
    pub fn alloc_goal_state(&mut self, client: i32) -> Option<GoalStateHandle> {
        for slot_idx in 1..=MAX_CLIENTS {
            if let Some(slot) = self.states.get_mut(slot_idx)
                && slot.is_none()
            {
                let raw = i32::try_from(slot_idx).ok()?;
                let handle = GoalStateHandle::from_raw(raw)?;
                *slot = Some(BotGoalState::new(client));
                return Some(handle);
            }
        }
        None
    }

    /// Free an allocated [`BotGoalState`] and its item weights
    /// (`BotFreeGoalState`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if `handle` is not allocated.
    pub fn free_goal_state(&mut self, handle: GoalStateHandle) -> Result<(), GoalError> {
        let index = handle.index();
        let Some(slot) = self.states.get_mut(index) else {
            return Err(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            });
        };
        let Some(mut state) = slot.take() else {
            return Err(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            });
        };
        state.free_item_weights();
        Ok(())
    }

    /// Reset an allocated [`BotGoalState`]'s stack and avoid goals while
    /// preserving its item weights (`BotResetGoalState`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if `handle` is not allocated.
    pub fn reset_goal_state(&mut self, handle: GoalStateHandle) -> Result<(), GoalError> {
        let state = self
            .goal_state_mut(handle)
            .ok_or(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            })?;
        state.reset();
        Ok(())
    }

    /// Borrow an allocated [`BotGoalState`] (`BotGoalStateFromHandle`).
    #[must_use]
    pub fn goal_state(&self, handle: GoalStateHandle) -> Option<&BotGoalState> {
        self.states.get(handle.index()).and_then(Option::as_ref)
    }

    /// Mutably borrow an allocated [`BotGoalState`].
    pub fn goal_state_mut(&mut self, handle: GoalStateHandle) -> Option<&mut BotGoalState> {
        self.states.get_mut(handle.index()).and_then(Option::as_mut)
    }

    /// Number of currently allocated goal states.
    #[must_use]
    pub fn active_goal_state_count(&self) -> usize {
        self.states
            .iter()
            .skip(1)
            .filter(|slot| slot.is_some())
            .count()
    }

    /// Load item fuzzy weights from `filename` using `loader` and install them
    /// onto `handle` (`BotLoadItemWeights`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if `handle` is not allocated,
    /// [`GoalError::ConfigNotLoaded`] if no [`ItemConfig`] is loaded, or
    /// [`GoalError::Weight`] if parsing the weight file fails.
    pub fn load_item_weights<F>(
        &mut self,
        handle: GoalStateHandle,
        filename: &str,
        loader: F,
    ) -> Result<(), GoalError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        if self.goal_state(handle).is_none() {
            return Err(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            });
        }
        let weights = read_weight_config(filename, loader)?;
        self.set_item_weights(handle, weights)
    }

    /// Install an already-parsed [`WeightConfig`] onto `handle` and build its
    /// `itemweightindex` against [`Self::config`].
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if `handle` is not allocated,
    /// or [`GoalError::ConfigNotLoaded`] if no [`ItemConfig`] is loaded.
    pub fn set_item_weights(
        &mut self,
        handle: GoalStateHandle,
        weights: WeightConfig,
    ) -> Result<(), GoalError> {
        let Some(ic) = self.itemconfig.as_ref() else {
            return Err(GoalError::ConfigNotLoaded);
        };
        let index = item_weight_index(&weights, ic);
        let state = self
            .goal_state_mut(handle)
            .ok_or(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            })?;
        state.itemweightconfig = Some(weights);
        state.itemweightindex = index;
        Ok(())
    }

    /// Free the installed item weights on `handle` (`BotFreeItemWeights`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if `handle` is not allocated.
    pub fn free_item_weights(&mut self, handle: GoalStateHandle) -> Result<(), GoalError> {
        let state = self
            .goal_state_mut(handle)
            .ok_or(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            })?;
        state.free_item_weights();
        Ok(())
    }

    /// Interbreed item weight configs from `parent1` and `parent2` into `child`
    /// (`BotInterbreedGoalFuzzyLogic`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if any handle is not allocated
    /// or [`GoalError::ConfigNotLoaded`] if no [`ItemConfig`] is loaded.
    pub fn interbreed_goal_fuzzy_logic(
        &mut self,
        parent1: GoalStateHandle,
        parent2: GoalStateHandle,
        child: GoalStateHandle,
        prng: &mut i32,
    ) -> Result<(), GoalError> {
        let p1 = self
            .goal_state(parent1)
            .ok_or(GoalError::InvalidGoalState {
                handle: parent1.as_raw(),
            })?
            .itemweightconfig
            .clone();
        let p2 = self
            .goal_state(parent2)
            .ok_or(GoalError::InvalidGoalState {
                handle: parent2.as_raw(),
            })?
            .itemweightconfig
            .clone();
        if self.goal_state(child).is_none() {
            return Err(GoalError::InvalidGoalState {
                handle: child.as_raw(),
            });
        }
        if let (Some(c1), Some(c2)) = (p1, p2) {
            let bred = interbreed_weight_configs(&c1, &c2, prng);
            self.set_item_weights(child, bred)?;
        }
        Ok(())
    }

    /// Mutate the item weight config on `handle` (`BotMutateGoalFuzzyLogic`).
    ///
    /// Matches C `be_ai_goal.c`, which calls `EvolveWeightConfig` (ignoring
    /// `range`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] if `handle` is not allocated.
    pub fn mutate_goal_fuzzy_logic(
        &mut self,
        handle: GoalStateHandle,
        range: f32,
        prng: &mut i32,
    ) -> Result<(), GoalError> {
        let _ = range;
        let state = self
            .goal_state_mut(handle)
            .ok_or(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            })?;
        if let Some(weights) = state.itemweightconfig.as_mut() {
            weights.evolve_weight_config(prng);
        }
        Ok(())
    }

    /// Push `goal` onto `handle`'s goal stack (`BotPushGoal`).
    ///
    /// # Errors
    ///
    /// Returns [`GoalError::InvalidGoalState`] or [`GoalError::GoalStackOverflow`].
    pub fn push_goal(&mut self, handle: GoalStateHandle, goal: BotGoal) -> Result<(), GoalError> {
        let state = self
            .goal_state_mut(handle)
            .ok_or(GoalError::InvalidGoalState {
                handle: handle.as_raw(),
            })?;
        state.push_goal(goal)
    }

    /// Pop the top goal off `handle`'s goal stack (`BotPopGoal`).
    pub fn pop_goal(&mut self, handle: GoalStateHandle) -> Option<BotGoal> {
        self.goal_state_mut(handle).and_then(BotGoalState::pop_goal)
    }

    /// Empty `handle`'s goal stack (`BotEmptyGoalStack`).
    pub fn empty_goal_stack(&mut self, handle: GoalStateHandle) {
        if let Some(state) = self.goal_state_mut(handle) {
            state.empty_goal_stack();
        }
    }

    /// Return the top goal of `handle`'s stack (`BotGetTopGoal`).
    #[must_use]
    pub fn get_top_goal(&self, handle: GoalStateHandle) -> Option<BotGoal> {
        self.goal_state(handle).and_then(BotGoalState::get_top_goal)
    }

    /// Return the second goal on `handle`'s stack (`BotGetSecondGoal`).
    #[must_use]
    pub fn get_second_goal(&self, handle: GoalStateHandle) -> Option<BotGoal> {
        self.goal_state(handle)
            .and_then(BotGoalState::get_second_goal)
    }

    /// Clear `handle`'s avoid-goal table (`BotResetAvoidGoals`).
    pub fn reset_avoid_goals(&mut self, handle: GoalStateHandle) {
        if let Some(state) = self.goal_state_mut(handle) {
            state.reset_avoid_goals();
        }
    }

    /// Add or update an avoid-goal timer on `handle` (`BotAddToAvoidGoals`).
    pub fn add_avoid_goal_time(
        &mut self,
        handle: GoalStateHandle,
        number: i32,
        avoidtime: f32,
        aas_time: f32,
    ) {
        if let Some(state) = self.goal_state_mut(handle) {
            state.add_avoid_goal_time(number, avoidtime, aas_time);
        }
    }

    /// Remove `number` from `handle`'s avoid-goal table (`BotRemoveFromAvoidGoals`).
    pub fn remove_from_avoid_goals(&mut self, handle: GoalStateHandle, number: i32, aas_time: f32) {
        if let Some(state) = self.goal_state_mut(handle) {
            state.remove_from_avoid_goals(number, aas_time);
        }
    }

    /// Query remaining avoid time for `number` on `handle` (`BotAvoidGoalTime`).
    #[must_use]
    pub fn avoid_goal_time(&self, handle: GoalStateHandle, number: i32, aas_time: f32) -> f32 {
        self.goal_state(handle)
            .map_or(0.0, |state| state.avoid_goal_time(number, aas_time))
    }

    /// Set avoid-goal time for `number` on `handle` (`BotSetAvoidGoalTime`).
    pub fn set_avoid_goal_time(
        &mut self,
        handle: GoalStateHandle,
        number: i32,
        avoidtime: f32,
        aas_time: f32,
    ) {
        let index = handle.index();
        let Some(Some(state)) = self.states.get_mut(index) else {
            return;
        };
        state.set_avoid_goal_time(
            number,
            avoidtime,
            aas_time,
            self.itemconfig.as_ref(),
            &self.levelitems,
        );
    }

    /// Return `(1-based stack depth, item name)` entries for `handle`'s goal
    /// stack (`BotDumpGoalStack`).
    #[must_use]
    pub fn dump_goal_stack(&self, handle: GoalStateHandle) -> Vec<(usize, String)> {
        let Some(state) = self.goal_state(handle) else {
            return Vec::new();
        };
        state
            .goalstack
            .iter()
            .enumerate()
            .map(|(idx, goal)| {
                (
                    idx + 1,
                    self.goal_name(goal.number).unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// Return active `(item name, number, remaining_seconds)` avoid-goal
    /// entries for `handle` at `aas_time` (`BotDumpAvoidGoals`).
    #[must_use]
    pub fn dump_avoid_goals(
        &self,
        handle: GoalStateHandle,
        aas_time: f32,
    ) -> Vec<(String, i32, f32)> {
        let Some(state) = self.goal_state(handle) else {
            return Vec::new();
        };
        state
            .avoidgoals
            .iter()
            .filter(|entry| entry.time >= aas_time)
            .map(|entry| {
                (
                    self.goal_name(entry.number).unwrap_or_default().to_string(),
                    entry.number,
                    entry.time - aas_time,
                )
            })
            .collect()
    }

    /// Choose the best long-term goal item for `handle` and push it onto the
    /// goal stack (`BotChooseLTGItem` in `be_ai_goal.c`).
    ///
    /// Returns `true` if a reachable item with positive score was chosen.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors C BotChooseLTGItem with explicit world, routing, and time context"
    )]
    pub fn choose_ltg_item(
        &mut self,
        handle: GoalStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        origin: [f32; 3],
        inventory: &[i32],
        travelflags: i32,
        aas_time: f32,
    ) -> bool {
        let index = handle.index();
        let Some(Some(state)) = self.states.get_mut(index) else {
            return false;
        };
        let mut dummy_prng = 0_i32;
        choose_ltg_item_inner(
            self.itemconfig.as_ref(),
            &self.levelitems,
            self.gametype,
            self.dropped_weight,
            state,
            world,
            routing,
            origin,
            inventory,
            travelflags,
            aas_time,
            FuzzyMode::Deterministic,
            &mut dummy_prng,
        )
    }

    /// Randomized counterpart to [`Self::choose_ltg_item`] using
    /// [`WeightConfig::fuzzy_weight_undecided`] (`UNDECIDEDFUZZY` build).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors C BotChooseLTGItem with explicit world, routing, time, and PRNG state"
    )]
    pub fn choose_ltg_item_undecided(
        &mut self,
        handle: GoalStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        origin: [f32; 3],
        inventory: &[i32],
        travelflags: i32,
        aas_time: f32,
        prng: &mut i32,
    ) -> bool {
        let index = handle.index();
        let Some(Some(state)) = self.states.get_mut(index) else {
            return false;
        };
        choose_ltg_item_inner(
            self.itemconfig.as_ref(),
            &self.levelitems,
            self.gametype,
            self.dropped_weight,
            state,
            world,
            routing,
            origin,
            inventory,
            travelflags,
            aas_time,
            FuzzyMode::Undecided,
            prng,
        )
    }

    /// Choose the best nearby goal item for `handle` within `maxtime` (in AAS
    /// travel-time units, hundredths of a second) that does not increase travel
    /// time toward `ltg`, and push it onto the goal stack (`BotChooseNBGItem`).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors C BotChooseNBGItem with explicit world, routing, and time context"
    )]
    pub fn choose_nbg_item(
        &mut self,
        handle: GoalStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        origin: [f32; 3],
        inventory: &[i32],
        travelflags: i32,
        ltg: Option<&BotGoal>,
        maxtime: f32,
        aas_time: f32,
    ) -> bool {
        let index = handle.index();
        let Some(Some(state)) = self.states.get_mut(index) else {
            return false;
        };
        let mut dummy_prng = 0_i32;
        choose_nbg_item_inner(
            self.itemconfig.as_ref(),
            &self.levelitems,
            self.gametype,
            self.dropped_weight,
            state,
            world,
            routing,
            origin,
            inventory,
            travelflags,
            ltg,
            maxtime,
            aas_time,
            FuzzyMode::Deterministic,
            &mut dummy_prng,
        )
    }

    /// Randomized counterpart to [`Self::choose_nbg_item`] using
    /// [`WeightConfig::fuzzy_weight_undecided`] (`UNDECIDEDFUZZY` build).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors C BotChooseNBGItem with explicit world, routing, time, and PRNG state"
    )]
    pub fn choose_nbg_item_undecided(
        &mut self,
        handle: GoalStateHandle,
        world: &AasWorld,
        routing: &mut AasRouting<'_>,
        origin: [f32; 3],
        inventory: &[i32],
        travelflags: i32,
        ltg: Option<&BotGoal>,
        maxtime: f32,
        aas_time: f32,
        prng: &mut i32,
    ) -> bool {
        let index = handle.index();
        let Some(Some(state)) = self.states.get_mut(index) else {
            return false;
        };
        choose_nbg_item_inner(
            self.itemconfig.as_ref(),
            &self.levelitems,
            self.gametype,
            self.dropped_weight,
            state,
            world,
            routing,
            origin,
            inventory,
            travelflags,
            ltg,
            maxtime,
            aas_time,
            FuzzyMode::Undecided,
            prng,
        )
    }
}

// ============================================================================
// Standalone / module-level API mirroring `be_ai_goal.h`
// ============================================================================

/// Scan BSP entities against `ai`'s [`ItemConfig`] and `world`
/// (`BotInitLevelItems`).
pub fn init_level_items(
    ai: &mut GoalAi,
    entity_string: &str,
    world: &AasWorld,
    clip_map: Option<&ClipMap>,
) {
    ai.init_level_items(entity_string, world, clip_map);
}

/// Update dynamic entity items in `ai` from `entities` at `aas_time`
/// (`BotUpdateEntityItems`).
pub fn update_entity_items(
    ai: &mut GoalAi,
    world: &AasWorld,
    entities: &AasEntityManager,
    aas_time: f32,
) {
    ai.update_entity_items(world, entities, aas_time);
}

/// Push `goal` onto `state`'s goal stack (`BotPushGoal`).
///
/// # Errors
///
/// Returns [`GoalError::GoalStackOverflow`] when the stack is full.
pub fn push_goal(state: &mut BotGoalState, goal: BotGoal) -> Result<(), GoalError> {
    state.push_goal(goal)
}

/// Pop the top goal from `state`'s goal stack (`BotPopGoal`).
pub fn pop_goal(state: &mut BotGoalState) -> Option<BotGoal> {
    state.pop_goal()
}

/// Clear `state`'s goal stack (`BotEmptyGoalStack`).
pub fn empty_goal_stack(state: &mut BotGoalState) {
    state.empty_goal_stack();
}

/// Inspect the top goal on `state`'s stack (`BotGetTopGoal`).
#[must_use]
pub fn get_top_goal(state: &BotGoalState) -> Option<BotGoal> {
    state.get_top_goal()
}

/// Inspect the second goal on `state`'s stack (`BotGetSecondGoal`).
#[must_use]
pub fn get_second_goal(state: &BotGoalState) -> Option<BotGoal> {
    state.get_second_goal()
}

/// Add or refresh an avoid-goal timer on `state` (`BotAddToAvoidGoals`).
pub fn add_avoid_goal_time(state: &mut BotGoalState, number: i32, avoidtime: f32, aas_time: f32) {
    state.add_avoid_goal_time(number, avoidtime, aas_time);
}

/// Return remaining avoid duration in seconds for `number` (`BotAvoidGoalTime`).
#[must_use]
pub fn avoid_goal_time(state: &BotGoalState, number: i32, aas_time: f32) -> f32 {
    state.avoid_goal_time(number, aas_time)
}

/// Set avoid duration for `number` on `state`, resolving item respawn time from
/// `ai` when `avoidtime < 0.0` (`BotSetAvoidGoalTime`).
pub fn set_avoid_goal_time(
    ai: &GoalAi,
    state: &mut BotGoalState,
    number: i32,
    avoidtime: f32,
    aas_time: f32,
) {
    state.set_avoid_goal_time(number, avoidtime, aas_time, ai.config(), ai.level_items());
}

/// Clear all avoid goals on `state` (`BotResetAvoidGoals`).
pub fn reset_avoid_goals(state: &mut BotGoalState) {
    state.reset_avoid_goals();
}

/// Remove an active avoid goal for `number` on `state`
/// (`BotRemoveFromAvoidGoals`).
pub fn remove_from_avoid_goals(state: &mut BotGoalState, number: i32, aas_time: f32) {
    state.remove_from_avoid_goals(number, aas_time);
}

/// Return `true` when a bot with `PRESENCE_NORMAL` bounding box at `origin`
/// overlaps `goal`'s pickup bounding box (`BotTouchingGoal` in `be_ai_goal.c`).
#[must_use]
pub fn touching_goal(origin: [f32; 3], goal: &BotGoal) -> bool {
    let (box_mins, box_maxs) = AasWorld::presence_type_bounding_box(PRESENCE_NORMAL)
        .unwrap_or((DEFAULT_NORMAL_MINS, DEFAULT_NORMAL_MAXS));

    let abs_mins = vector_add(&vector_subtract(&goal.mins, &box_maxs), &goal.origin);
    let abs_maxs = vector_add(&vector_subtract(&goal.maxs, &box_mins), &goal.origin);

    for axis in 0..3 {
        if !origin[axis].is_finite()
            || origin[axis] < abs_mins[axis]
            || origin[axis] > abs_maxs[axis]
        {
            return false;
        }
    }
    true
}

/// Return `true` when an item goal has an unobstructed line of sight from
/// `eye`, yet its linked entity has not been updated within the last `0.5`
/// seconds (`BotItemGoalInVisButNotVisible` in `be_ai_goal.c`).
///
/// Uses exact BSP point-ray collision when `clip_map` is `Some`, falling back
/// to an AAS BSP solid-leaf ray trace when `clip_map` is `None`. Computes the
/// true bounding-box midpoint `goal.origin + (goal.mins + goal.maxs) * 0.5`
/// (fixing C's `goal->mins + goal->mins` typo).
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors C BotItemGoalInVisButNotVisible with explicit world, clip_map, entities, and time"
)]
#[must_use]
pub fn item_goal_in_vis_but_not_visible(
    viewer: i32,
    eye: [f32; 3],
    viewangles: [f32; 3],
    goal: &BotGoal,
    world: &AasWorld,
    clip_map: Option<&ClipMap>,
    entities: &AasEntityManager,
    aas_time: f32,
) -> bool {
    let _ = (viewer, viewangles);
    if (goal.flags & GFL_ITEM) == 0 {
        return false;
    }

    let half_sum = vector_scale(&vector_add(&goal.mins, &goal.maxs), 0.5);
    let middle = vector_add(&goal.origin, &half_sum);

    let clear = match clip_map {
        Some(cm) => {
            let trace = box_trace(
                cm,
                eye,
                middle,
                VEC3_ORIGIN,
                VEC3_ORIGIN,
                0,
                CONTENTS_SOLID,
                false,
            );
            trace.fraction >= 1.0
        }
        None => aas_point_ray_clear(world, eye, middle),
    };

    if clear {
        if goal.entitynum <= 0 {
            return false;
        }
        let Ok(ent_idx) = usize::try_from(goal.entitynum) else {
            return false;
        };
        let ltime = entities.entity_info(ent_idx).map_or(0.0, |info| info.ltime);
        if ltime < aas_time - STALE_ENTITY_THRESHOLD {
            return true;
        }
    }
    false
}

/// Search `ai`'s level items for an item whose display name matches `name`
/// case-insensitively (`BotGetLevelItemGoal`).
#[must_use]
pub fn get_level_item_goal(ai: &GoalAi, index: i32, name: &str) -> Option<BotGoal> {
    ai.get_level_item_goal(index, name)
}

/// Iterate `ai`'s `info_camp` camp spots starting at `num`
/// (`BotGetNextCampSpotGoal`).
#[must_use]
pub fn get_next_camp_spot_goal(ai: &GoalAi, num: i32) -> Option<(i32, BotGoal)> {
    ai.get_next_camp_spot_goal(num)
}

/// Look up a `target_location` goal in `ai` by case-insensitive `name`
/// (`BotGetMapLocationGoal`).
#[must_use]
pub fn get_map_location_goal(ai: &GoalAi, name: &str) -> Option<BotGoal> {
    ai.get_map_location_goal(name)
}

/// Choose the best long-term goal item from `ai` for `state` and push it onto
/// `state.goalstack` (`BotChooseLTGItem`).
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors C BotChooseLTGItem with explicit GoalAi, state, world, routing, and time"
)]
pub fn choose_ltg_item(
    ai: &GoalAi,
    state: &mut BotGoalState,
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    origin: [f32; 3],
    inventory: &[i32],
    travelflags: i32,
    aas_time: f32,
) -> bool {
    let mut dummy_prng = 0_i32;
    choose_ltg_item_inner(
        ai.config(),
        ai.level_items(),
        ai.gametype(),
        ai.dropped_weight(),
        state,
        world,
        routing,
        origin,
        inventory,
        travelflags,
        aas_time,
        FuzzyMode::Deterministic,
        &mut dummy_prng,
    )
}

/// Choose the best nearby goal item from `ai` for `state` within `maxtime`
/// (in AAS travel-time units) without increasing travel time to `ltg`, and push
/// it onto `state.goalstack` (`BotChooseNBGItem`).
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors C BotChooseNBGItem with explicit GoalAi, state, world, routing, and time"
)]
pub fn choose_nbg_item(
    ai: &GoalAi,
    state: &mut BotGoalState,
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    origin: [f32; 3],
    inventory: &[i32],
    travelflags: i32,
    ltg: Option<&BotGoal>,
    maxtime: f32,
    aas_time: f32,
) -> bool {
    let mut dummy_prng = 0_i32;
    choose_nbg_item_inner(
        ai.config(),
        ai.level_items(),
        ai.gametype(),
        ai.dropped_weight(),
        state,
        world,
        routing,
        origin,
        inventory,
        travelflags,
        ltg,
        maxtime,
        aas_time,
        FuzzyMode::Deterministic,
        &mut dummy_prng,
    )
}

// ============================================================================
// Core selection & AAS spatial helpers
// ============================================================================

#[expect(
    clippy::too_many_arguments,
    reason = "shared implementation for deterministic and undecided LTG selection"
)]
fn choose_ltg_item_inner(
    itemconfig: Option<&ItemConfig>,
    levelitems: &[LevelItem],
    gametype: i32,
    dropped_weight: f32,
    gs: &mut BotGoalState,
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    origin: [f32; 3],
    inventory: &[i32],
    travelflags: i32,
    aas_time: f32,
    mode: FuzzyMode,
    prng: &mut i32,
) -> bool {
    let Some(ic) = itemconfig else {
        return false;
    };
    if gs.itemweightconfig.is_none() {
        return false;
    }

    let Some(area) = resolve_bot_reachability_area(world, gs, origin) else {
        return false;
    };
    let Some(weights) = gs.itemweightconfig.as_ref() else {
        return false;
    };

    let mut best_weight = 0.0_f32;
    let mut best_item: Option<&LevelItem> = None;

    for li in levelitems {
        let Some(goal_area) = filter_candidate_level_item(li, gametype, world) else {
            continue;
        };
        let Some(weight) = evaluate_item_weight(
            ic,
            weights,
            &gs.itemweightindex,
            li,
            inventory,
            dropped_weight,
            mode,
            prng,
        ) else {
            continue;
        };
        if weight <= 0.0 {
            continue;
        }
        let travel_time =
            routing.area_travel_time_to_goal_area(area, origin, goal_area, travelflags);
        if travel_time <= 0 {
            continue;
        }
        let avoidtime = gs.avoid_goal_time(li.number, aas_time);
        if f64::from(avoidtime) - f64::from(travel_time) * AVOID_TRAVELTIME_SCALE > 0.0 {
            continue;
        }
        let scaled = scale_weight_by_travel_time(weight, travel_time);
        if scaled > best_weight {
            best_weight = scaled;
            best_item = Some(li);
        }
    }

    let Some(chosen) = best_item else {
        return false;
    };
    commit_chosen_item(ic, gs, chosen, aas_time);
    true
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared implementation for deterministic and undecided NBG selection"
)]
fn choose_nbg_item_inner(
    itemconfig: Option<&ItemConfig>,
    levelitems: &[LevelItem],
    gametype: i32,
    dropped_weight: f32,
    gs: &mut BotGoalState,
    world: &AasWorld,
    routing: &mut AasRouting<'_>,
    origin: [f32; 3],
    inventory: &[i32],
    travelflags: i32,
    ltg: Option<&BotGoal>,
    maxtime: f32,
    aas_time: f32,
    mode: FuzzyMode,
    prng: &mut i32,
) -> bool {
    let Some(ic) = itemconfig else {
        return false;
    };
    if gs.itemweightconfig.is_none() {
        return false;
    }

    let Some(area) = resolve_bot_reachability_area(world, gs, origin) else {
        return false;
    };
    let Some(weights) = gs.itemweightconfig.as_ref() else {
        return false;
    };

    let ltg_area = ltg.and_then(|goal| world.area_id(goal.areanum));
    let ltg_time = match ltg {
        Some(_) => ltg_area.map_or(0, |goal_area| {
            routing.area_travel_time_to_goal_area(area, origin, goal_area, travelflags)
        }),
        None => 99_999,
    };

    let mut best_weight = 0.0_f32;
    let mut best_item: Option<&LevelItem> = None;

    for li in levelitems {
        let Some(goal_area) = filter_candidate_level_item(li, gametype, world) else {
            continue;
        };
        let Some(weight) = evaluate_item_weight(
            ic,
            weights,
            &gs.itemweightindex,
            li,
            inventory,
            dropped_weight,
            mode,
            prng,
        ) else {
            continue;
        };
        if weight <= 0.0 {
            continue;
        }
        let travel_time =
            routing.area_travel_time_to_goal_area(area, origin, goal_area, travelflags);
        if travel_time <= 0 || f64::from(travel_time) >= f64::from(maxtime) {
            continue;
        }
        let avoidtime = gs.avoid_goal_time(li.number, aas_time);
        if f64::from(avoidtime) - f64::from(travel_time) * AVOID_TRAVELTIME_SCALE > 0.0 {
            continue;
        }
        let scaled = scale_weight_by_travel_time(weight, travel_time);
        if scaled > best_weight {
            let is_permanent = li.timeout == 0.0;
            let detour_time = if ltg.is_some() && is_permanent {
                ltg_area.map_or(0, |target| {
                    routing.area_travel_time_to_goal_area(
                        goal_area,
                        li.goalorigin,
                        target,
                        travelflags,
                    )
                })
            } else {
                0
            };
            if detour_time <= ltg_time {
                best_weight = scaled;
                best_item = Some(li);
            }
        }
    }

    let Some(chosen) = best_item else {
        return false;
    };
    commit_chosen_item(ic, gs, chosen, aas_time);
    true
}

fn update_existing_entity_item(
    levelitems: &mut Vec<LevelItem>,
    ic: &ItemConfig,
    world: &AasWorld,
    ent_i32: i32,
    modelindex: i32,
    origin: [f32; 3],
) -> bool {
    let Some(idx) = levelitems
        .iter()
        .position(|li| li.entitynum != 0 && li.entitynum == ent_i32)
    else {
        return false;
    };

    let item_idx = levelitems[idx].iteminfo;
    let same_model = ic
        .items
        .get(item_idx)
        .is_some_and(|info| info.modelindex == modelindex);

    if !same_model {
        // Entity slot was reused for a different item: remove stale link
        // and fall through to link/add the new item (matching C).
        levelitems.remove(idx);
        return false;
    }

    if let Some(info) = ic.items.get(item_idx)
        && !vector_equal(origin, levelitems[idx].origin)
    {
        levelitems[idx].origin = origin;
        let (goalareanum, goalorigin) = best_reachable_area(world, origin, info.mins, info.maxs);
        levelitems[idx].goalareanum = goalareanum;
        levelitems[idx].goalorigin = goalorigin;
    }
    true
}

fn link_static_entity_item(
    levelitems: &mut [LevelItem],
    gametype: i32,
    ic: &ItemConfig,
    world: &AasWorld,
    ent_i32: i32,
    modelindex: i32,
    origin: [f32; 3],
) -> bool {
    for li in levelitems {
        if li.entitynum != 0 {
            continue;
        }
        if !item_allowed_for_gametype(li.flags, gametype) {
            continue;
        }
        let Some(info) = ic.items.get(li.iteminfo) else {
            continue;
        };
        if info.modelindex != modelindex {
            continue;
        }
        let dir = vector_subtract(&li.origin, &origin);
        if vector_length(&dir) < LINK_ENTITY_MAX_DIST {
            li.entitynum = ent_i32;
            if !vector_equal(origin, li.origin) {
                li.origin = origin;
                let (goalareanum, goalorigin) =
                    best_reachable_area(world, origin, info.mins, info.maxs);
                li.goalareanum = goalareanum;
                li.goalorigin = goalorigin;
            }
            return true;
        }
    }
    false
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper split out of GoalAi::update_entity_items to satisfy split borrows"
)]
fn add_dropped_entity_item(
    levelitems: &mut Vec<LevelItem>,
    numlevelitems: i32,
    max_levelitems: usize,
    ic: &ItemConfig,
    world: &AasWorld,
    ent_i32: i32,
    modelindex: i32,
    origin: [f32; 3],
    aas_time: f32,
) {
    let Some((item_idx, info)) = ic.item_by_modelindex(modelindex) else {
        return;
    };
    if levelitems.len() >= max_levelitems {
        return;
    }
    let (goalareanum, goalorigin) = best_reachable_area(world, origin, info.mins, info.maxs);
    // Never go for items dropped into jump pads (C line 1162).
    if world
        .area_id(goalareanum)
        .is_some_and(|area_id| world.area_jump_pad(area_id))
    {
        return;
    }
    let li = LevelItem {
        number: numlevelitems.saturating_add(ent_i32),
        iteminfo: item_idx,
        flags: 0,
        weight: 0.0,
        origin,
        goalareanum,
        goalorigin,
        entitynum: ent_i32,
        timeout: aas_time + DROPPED_ITEM_TIMEOUT,
    };
    levelitems.insert(0, li);
}

fn resolve_bot_reachability_area(
    world: &AasWorld,
    gs: &mut BotGoalState,
    origin: [f32; 3],
) -> Option<AreaId> {
    let candidate = fuzzy_point_reachability_area(world, origin)
        .filter(|&area| world.area_reachability_count(area) > 0)
        .or_else(|| world.area_id(gs.lastreachabilityarea));
    gs.lastreachabilityarea = candidate.map_or(0, AreaId::as_i32);
    candidate
}

fn filter_candidate_level_item(li: &LevelItem, gametype: i32, world: &AasWorld) -> Option<AreaId> {
    if !item_allowed_for_gametype(li.flags, gametype) {
        return None;
    }
    if (li.flags & IFL_NOTBOT) != 0 {
        return None;
    }
    if li.entitynum == 0 && (li.flags & IFL_ROAM) == 0 {
        return None;
    }
    world.area_id(li.goalareanum)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal scoring helper combining iteminfo, fuzzy weights, and roam/dropped modifiers"
)]
fn evaluate_item_weight(
    ic: &ItemConfig,
    weights: &WeightConfig,
    weight_index: &[Option<usize>],
    li: &LevelItem,
    inventory: &[i32],
    dropped_weight: f32,
    mode: FuzzyMode,
    prng: &mut i32,
) -> Option<f32> {
    let info = ic.items.get(li.iteminfo)?;
    let info_num = usize::try_from(info.number).ok()?;
    let weight_num = (*weight_index.get(info_num)?)?;
    let mut weight = match mode {
        FuzzyMode::Deterministic => weights.fuzzy_weight(inventory, weight_num),
        FuzzyMode::Undecided => weights.fuzzy_weight_undecided(inventory, weight_num, prng),
    };
    if li.timeout != 0.0 {
        weight += dropped_weight;
    }
    if (li.flags & IFL_ROAM) != 0 {
        weight *= li.weight;
    }
    Some(weight)
}

fn commit_chosen_item(ic: &ItemConfig, gs: &mut BotGoalState, chosen: &LevelItem, aas_time: f32) {
    let Some(info) = ic.items.get(chosen.iteminfo) else {
        return;
    };
    let is_dropped = chosen.timeout != 0.0;
    let mut flags = GFL_ITEM;
    if is_dropped {
        flags |= GFL_DROPPED;
    }
    if (chosen.flags & IFL_ROAM) != 0 {
        flags |= GFL_ROAM;
    }
    let goal = BotGoal {
        origin: chosen.goalorigin,
        areanum: chosen.goalareanum,
        mins: info.mins,
        maxs: info.maxs,
        entitynum: chosen.entitynum,
        number: chosen.number,
        flags,
        iteminfo: i32::try_from(chosen.iteminfo).unwrap_or(0),
    };
    let avoidtime = if is_dropped {
        AVOID_DROPPED_TIME
    } else {
        resolve_respawn_avoid_time(info.respawntime)
    };
    gs.add_avoid_goal_time(chosen.number, avoidtime, aas_time);
    let _ = gs.push_goal(goal);
}

fn resolve_respawn_avoid_time(respawntime: f32) -> f32 {
    let mut avoidtime = if respawntime == 0.0 {
        AVOID_DEFAULT_TIME
    } else {
        respawntime
    };
    if avoidtime < AVOID_MINIMUM_TIME {
        avoidtime = AVOID_MINIMUM_TIME;
    }
    avoidtime
}

fn item_allowed_for_gametype(flags: i32, gametype: i32) -> bool {
    if gametype == GT_SINGLE_PLAYER {
        (flags & IFL_NOTSINGLE) == 0
    } else if gametype >= GT_TEAM {
        (flags & IFL_NOTTEAM) == 0
    } else {
        (flags & IFL_NOTFREE) == 0
    }
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "C divides float weight by `(float)t * 0.01` (double) and stores back to float"
)]
fn scale_weight_by_travel_time(weight: f32, travel_time: i32) -> f32 {
    (f64::from(weight) / (f64::from(travel_time) * TRAVELTIME_SCALE_F64)) as f32
}

/// Find the closest reachable AAS area around `origin`
/// (`BotFuzzyPointReachabilityArea` in `be_ai_move.c`).
fn fuzzy_point_reachability_area(world: &AasWorld, origin: [f32; 3]) -> Option<AreaId> {
    let mut first_area: Option<AreaId> = None;
    if let Some(area) = world.point_area_num(origin) {
        first_area = Some(area);
        if world.area_reachability_count(area) > 0 {
            return Some(area);
        }
    }

    let up_end = [origin[0], origin[1], origin[2] + 4.0];
    for (area, _) in world.trace_areas(origin, up_end, 10) {
        if world.area_reachability_count(area) > 0 {
            return Some(area);
        }
    }

    let mut best_dist = 999_999.0_f32;
    let mut best_area: Option<AreaId> = None;
    for z in [1_i8, 0, -1] {
        for x in [1_i8, 0, -1] {
            for y in [1_i8, 0, -1] {
                let end = [
                    origin[0] + f32::from(x) * 8.0,
                    origin[1] + f32::from(y) * 8.0,
                    origin[2] + f32::from(z) * 12.0,
                ];
                for (area, entry_point) in world.trace_areas(origin, end, 10) {
                    if world.area_reachability_count(area) > 0 {
                        let dist = vector_length(&vector_subtract(&entry_point, &origin));
                        if dist < best_dist {
                            best_dist = dist;
                            best_area = Some(area);
                        }
                    }
                    if first_area.is_none() {
                        first_area = Some(area);
                    }
                }
            }
        }
        if best_area.is_some() {
            return best_area;
        }
    }
    first_area
}

/// Find the best reachable AAS area and goal origin for an item at `origin`
/// (`AAS_BestReachableArea` in `be_aas_reach.c`).
fn best_reachable_area(
    world: &AasWorld,
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> (i32, [f32; 3]) {
    let mut start = origin;
    let mut area = world.point_area_num(start);

    // Fudge around the origin if it lies directly on/in solid geometry.
    'search: for i in 0_i16..5 {
        if area.is_some() {
            break;
        }
        for j in 0_i16..5 {
            for k in -1_i16..=1 {
                for l in -1_i16..=1 {
                    start = [
                        origin[0] + f32::from(j) * 4.0 * f32::from(k),
                        origin[1] + f32::from(j) * 4.0 * f32::from(l),
                        origin[2] + f32::from(i) * 4.0,
                    ];
                    area = world.point_area_num(start);
                    if area.is_some() {
                        break 'search;
                    }
                }
            }
        }
    }

    if let Some(found_area) = area {
        let trace_start = [start[0], start[1], start[2] + 0.25];
        let trace_end = [start[0], start[1], start[2] - 50.0];
        let trace = trace_client_bbox(world, trace_start, trace_end, PRESENCE_CROUCH, -1);
        if trace.startsolid {
            return (found_area.as_i32(), start);
        }
        if let Some(dropped_area) = world.point_area_num(trace.endpos) {
            return (dropped_area.as_i32(), trace.endpos);
        }
    }

    let abs_mins = vector_add(&origin, &mins);
    let abs_maxs = vector_add(&origin, &maxs);
    let (bb_mins, bb_maxs) = AasWorld::presence_type_bounding_box(PRESENCE_CROUCH)
        .unwrap_or((DEFAULT_CROUCH_MINS, DEFAULT_CROUCH_MAXS));
    let expanded_mins = vector_subtract(&abs_mins, &bb_maxs);
    let expanded_maxs = vector_subtract(&abs_maxs, &bb_mins);
    let areas = world.bbox_areas(expanded_mins, expanded_maxs, usize::MAX);
    let best = best_reachable_link_area(world, &areas).map_or(0, AreaId::as_i32);
    (best, origin)
}

fn point_contents_env(world: &AasWorld, clip_map: Option<&ClipMap>, point: [f32; 3]) -> i32 {
    match clip_map {
        Some(cm) => cm.point_contents(point, 0),
        None => aas_point_contents(world, point),
    }
}

fn trace_floating_item_down(
    world: &AasWorld,
    clip_map: Option<&ClipMap>,
    start: [f32; 3],
    end: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> f32 {
    match clip_map {
        Some(cm) => {
            box_trace(
                cm,
                start,
                end,
                mins,
                maxs,
                0,
                CONTENTS_SOLID | CONTENTS_PLAYERCLIP,
                false,
            )
            .fraction
        }
        None => trace_client_bbox(world, start, end, PRESENCE_CROUCH, -1).fraction,
    }
}

/// Check whether a floating item is reachable from any `trigger_push` jump pad
/// (`AAS_BestReachableFromJumpPadArea` in `be_aas_reach.c`).
fn best_reachable_from_jump_pad_area(
    world: &AasWorld,
    clip_map: Option<&ClipMap>,
    entities: &[BspEntity],
    origin: [f32; 3],
    mins: [f32; 3],
    maxs: [f32; 3],
) -> i32 {
    let Some(cm) = clip_map else {
        return 0;
    };
    let settings = AasMoveSettings::ioq3_defaults();
    let bbox_mins = vector_add(&origin, &mins);
    let bbox_maxs = vector_add(&origin, &maxs);
    let (crouch_mins, crouch_maxs) = AasWorld::presence_type_bounding_box(PRESENCE_CROUCH)
        .unwrap_or((DEFAULT_CROUCH_MINS, DEFAULT_CROUCH_MAXS));

    for ent in entities {
        if ent.classname() != Some("trigger_push") {
            continue;
        }
        let Some(pad) = jump_pad_info(world, cm, entities, ent, settings.phys_gravity) else {
            continue;
        };

        let expanded_mins = vector_subtract(&pad.abs_mins, &crouch_maxs);
        let expanded_maxs = vector_subtract(&pad.abs_maxs, &crouch_mins);
        let areas = world.bbox_areas(expanded_mins, expanded_maxs, usize::MAX);
        if !areas.iter().any(|&area| world.area_jump_pad(area)) {
            continue;
        }

        let input = PredictMovementInput {
            ent_num: -1,
            origin: pad.area_start,
            presence_type: PRESENCE_NORMAL,
            ground: GroundState::Airborne,
            velocity: pad.velocity,
            cmd_move: VEC3_ORIGIN,
            cmd_frames: 0,
            max_frames: 30,
            frame_time: 0.1,
            stop_event: 0,
            stop_area_num: 0,
            hit_bbox: None,
        };
        if let Some(client_move) =
            aas_client_movement_hit_bbox(world, &settings, &input, bbox_mins, bbox_maxs)
            && client_move.frames < 30
        {
            let mut best_area = 0_i32;
            let mut best_volume = 0.0_f32;
            for area in areas {
                if !world.area_jump_pad(area) {
                    continue;
                }
                let vol = area_volume(world, area);
                if vol >= best_volume {
                    best_volume = vol;
                    best_area = area.as_i32();
                }
            }
            return best_area;
        }
    }
    0
}

struct JumpPadInfo {
    area_start: [f32; 3],
    abs_mins: [f32; 3],
    abs_maxs: [f32; 3],
    velocity: [f32; 3],
}

fn jump_pad_info(
    world: &AasWorld,
    cm: &ClipMap,
    entities: &[BspEntity],
    ent: &BspEntity,
    gravity: f32,
) -> Option<JumpPadInfo> {
    let model_str = ent.value("model").unwrap_or_default();
    let model_num = model_str
        .strip_prefix('*')
        .and_then(|rest| rest.parse::<usize>().ok())
        .unwrap_or(0);
    let model = cm.models.get(model_num)?;
    let abs_mins = vector_add(&model.origin, &model.mins);
    let abs_maxs = vector_add(&model.origin, &model.maxs);
    let origin = vector_scale(&vector_add(&abs_mins, &abs_maxs), 0.5);

    let test_start = [origin[0], origin[1], origin[2] + 64.0];
    let trace = trace_client_bbox(world, test_start, origin, PRESENCE_CROUCH, -1);
    let mut area_start = if trace.startsolid {
        origin
    } else {
        trace.endpos
    };
    area_start[2] += 0.125;

    let target = ent.value("target")?;
    let target_ent = entities
        .iter()
        .find(|candidate| candidate.value("targetname") == Some(target))?;
    let target_origin = target_ent.vec3_value("origin").unwrap_or(VEC3_ORIGIN);

    let height = target_origin[2] - origin[2];
    if height <= 0.0 || gravity <= 0.0 {
        return None;
    }
    let time = (height / (0.5 * gravity)).sqrt();
    if time == 0.0 || !time.is_finite() {
        return None;
    }

    let mut velocity = vector_subtract(&target_origin, &origin);
    let dist = vector_normalize(&mut velocity);
    let forward = (dist / time) * 1.1;
    velocity = vector_scale(&velocity, forward);
    velocity[2] = time * gravity;
    Some(JumpPadInfo {
        area_start,
        abs_mins,
        abs_maxs,
        velocity,
    })
}

fn area_volume(world: &AasWorld, area_id: AreaId) -> f32 {
    let Some(area) = world.area(area_id) else {
        return 0.0;
    };
    let data = world.data();
    let Ok(first_face) = usize::try_from(area.first_face) else {
        return 0.0;
    };
    let Ok(num_faces) = usize::try_from(area.num_faces) else {
        return 0.0;
    };
    let Some(end_face) = first_face.checked_add(num_faces) else {
        return 0.0;
    };
    let Some(face_refs) = data.face_index.get(first_face..end_face) else {
        return 0.0;
    };
    let Some(&first_ref) = face_refs.first() else {
        return 0.0;
    };
    let Ok(first_idx) = usize::try_from(first_ref.unsigned_abs()) else {
        return 0.0;
    };
    let Some(first_f) = data.faces.get(first_idx) else {
        return 0.0;
    };
    let Ok(first_edge_pos) = usize::try_from(first_f.first_edge) else {
        return 0.0;
    };
    let Some(&first_edge_ref) = data.edge_index.get(first_edge_pos) else {
        return 0.0;
    };
    let Ok(first_edge_idx) = usize::try_from(first_edge_ref.unsigned_abs()) else {
        return 0.0;
    };
    let Some(first_edge) = data.edges.get(first_edge_idx) else {
        return 0.0;
    };
    let Ok(corner_idx) = usize::try_from(first_edge.vertices[0]) else {
        return 0.0;
    };
    let Some(&corner) = data.vertices.get(corner_idx) else {
        return 0.0;
    };

    let mut volume = 0.0_f32;
    let area_raw = area_id.as_i32();
    for &face_ref in face_refs {
        let Ok(face_idx) = usize::try_from(face_ref.unsigned_abs()) else {
            continue;
        };
        let Some(face) = data.faces.get(face_idx) else {
            continue;
        };
        let side = i32::from(face.back_area != area_raw);
        let Ok(plane_idx) = usize::try_from(face.plane_num ^ side) else {
            continue;
        };
        let Some(plane) = data.planes.get(plane_idx) else {
            continue;
        };
        let d = -(dot_product(&corner, &plane.normal) - plane.dist);
        let face_a = face_surface_area(world, face_idx);
        volume += d * face_a;
    }
    volume / 3.0
}

fn face_surface_area(world: &AasWorld, face_idx: usize) -> f32 {
    let data = world.data();
    let Some(face) = data.faces.get(face_idx) else {
        return 0.0;
    };
    let Ok(first) = usize::try_from(face.first_edge) else {
        return 0.0;
    };
    let Ok(count) = usize::try_from(face.num_edges) else {
        return 0.0;
    };
    if count < 3 {
        return 0.0;
    }
    let Some(end) = first.checked_add(count) else {
        return 0.0;
    };
    let Some(edge_refs) = data.edge_index.get(first..end) else {
        return 0.0;
    };
    let first_edge_ref = edge_refs[0];
    let Ok(first_edge_idx) = usize::try_from(first_edge_ref.unsigned_abs()) else {
        return 0.0;
    };
    let Some(first_edge) = data.edges.get(first_edge_idx) else {
        return 0.0;
    };
    let side0 = usize::from(first_edge_ref < 0);
    let Ok(base_vert_idx) = usize::try_from(first_edge.vertices[side0]) else {
        return 0.0;
    };
    let Some(&base) = data.vertices.get(base_vert_idx) else {
        return 0.0;
    };

    let mut total = 0.0_f32;
    for &edge_ref in &edge_refs[1..count - 1] {
        let Ok(seg_idx) = usize::try_from(edge_ref.unsigned_abs()) else {
            continue;
        };
        let Some(edge) = data.edges.get(seg_idx) else {
            continue;
        };
        let side = usize::from(edge_ref < 0);
        let Ok(start_vert_idx) = usize::try_from(edge.vertices[side]) else {
            continue;
        };
        let Ok(end_vert_idx) = usize::try_from(edge.vertices[1 - side]) else {
            continue;
        };
        let (Some(&va), Some(&vb)) = (
            data.vertices.get(start_vert_idx),
            data.vertices.get(end_vert_idx),
        ) else {
            continue;
        };
        let d1 = vector_subtract(&va, &base);
        let d2 = vector_subtract(&vb, &base);
        let cross = cross_product(&d1, &d2);
        total += 0.5 * vector_length(&cross);
    }
    total
}

/// Trace a point ray through the AAS BSP tree and return `true` if no solid
/// leaf (`node == 0`) is hit.
fn aas_point_ray_clear(world: &AasWorld, start: [f32; 3], end: [f32; 3]) -> bool {
    let data = world.data();
    if data.nodes.len() <= 1 {
        return true;
    }
    let mut stack = Vec::with_capacity(C_TRACE_STACK_LIMIT);
    stack.push((start, end, 1_i32));

    while let Some((cur_start, cur_end, node_num)) = stack.pop() {
        if node_num == 0 {
            return false;
        }
        if node_num < 0 {
            continue;
        }
        let Some(node_idx) = usize::try_from(node_num).ok() else {
            continue;
        };
        let Some(node) = data.nodes.get(node_idx) else {
            continue;
        };
        let Some(plane_idx) = usize::try_from(node.plane_num).ok() else {
            continue;
        };
        let Some(plane) = data.planes.get(plane_idx) else {
            continue;
        };

        let front = dot_product(&cur_start, &plane.normal) - plane.dist;
        let back = dot_product(&cur_end, &plane.normal) - plane.dist;

        if front > 0.0 && back > 0.0 {
            stack.push((cur_start, cur_end, node.children[0]));
        } else if front <= 0.0 && back <= 0.0 {
            stack.push((cur_start, cur_end, node.children[1]));
        } else {
            let frac = (front / (front - back)).clamp(0.0, 1.0);
            let cur_mid = [
                cur_start[0] + (cur_end[0] - cur_start[0]) * frac,
                cur_start[1] + (cur_end[1] - cur_start[1]) * frac,
                cur_start[2] + (cur_end[2] - cur_start[2]) * frac,
            ];
            let side = usize::from(front < 0.0);
            stack.push((cur_mid, cur_end, node.children[1 - side]));
            if stack.len() >= C_TRACE_STACK_LIMIT {
                return true;
            }
            stack.push((cur_start, cur_mid, node.children[side]));
        }
        if stack.len() >= C_TRACE_STACK_LIMIT {
            return true;
        }
    }
    true
}

#[expect(
    clippy::float_cmp,
    reason = "matches C exact per-component IEEE-754 float comparison"
)]
fn vector_equal(a: [f32; 3], b: [f32; 3]) -> bool {
    a[0] == b[0] && a[1] == b[1] && a[2] == b[2]
}

// ============================================================================
// Item config parsing (`LoadItemConfig` via `Precompiler`)
// ============================================================================

fn wrap_botfiles_loader<F>(mut loader: F) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static
where
    F: FnMut(&str) -> Option<Vec<u8>> + 'static,
{
    move |path: &str| {
        let normalized = path.replace('\\', "/");
        if let Some(bytes) = loader(&normalized) {
            return Some(bytes);
        }
        if !normalized.starts_with("botfiles/") && !normalized.starts_with('/') {
            let with_base = format!("{BOTFILES_BASE_FOLDER}/{normalized}");
            if let Some(bytes) = loader(&with_base) {
                return Some(bytes);
            }
        }
        if let Some(stripped) = normalized.strip_prefix("botfiles/")
            && let Some(bytes) = loader(stripped)
        {
            return Some(bytes);
        }
        None
    }
}

fn open_botfile_source(pc: &mut Precompiler, filename: &str) -> Result<SourceHandle, GoalError> {
    let normalized = filename.replace('\\', "/");
    match pc.load_source_file(&normalized) {
        Ok(handle) => Ok(handle),
        Err(first_err) => {
            if !normalized.starts_with("botfiles/") && !Path::new(&normalized).is_absolute() {
                let with_base = format!("{BOTFILES_BASE_FOLDER}/{normalized}");
                if let Ok(handle) = pc.load_source_file(&with_base) {
                    return Ok(handle);
                }
            } else if let Some(stripped) = normalized.strip_prefix("botfiles/")
                && let Ok(handle) = pc.load_source_file(stripped)
            {
                return Ok(handle);
            }
            Err(GoalError::FileNotFound {
                filename: filename.to_string(),
                message: first_err.message,
            })
        }
    }
}

fn parse_error(
    pc: &Precompiler,
    handle: SourceHandle,
    line: u32,
    message: impl Into<String>,
) -> GoalError {
    let filename = pc
        .source(handle)
        .map_or_default(|source| source.current_filename().to_string());
    GoalError::Parse {
        filename,
        line,
        message: message.into(),
    }
}

fn truncate_bytes(value: &str, buf_len: usize) -> String {
    let max_bytes = buf_len.saturating_sub(1);
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn i64_to_f32(value: i64) -> f32 {
    value.to_string().parse::<f32>().unwrap_or(0.0)
}

fn read_pc_string(pc: &mut Precompiler, handle: SourceHandle) -> Result<String, GoalError> {
    let token = pc.expect_token_type(handle, TokenType::String, 0)?;
    Ok(truncate_bytes(
        &token.strip_double_quotes(),
        MAX_STRINGFIELD,
    ))
}

fn read_pc_i32(pc: &mut Precompiler, handle: SourceHandle) -> Result<i32, GoalError> {
    let mut token = pc.expect_any_token(handle)?;
    let mut negative = false;
    if token.kind == TokenType::Punctuation {
        if !token.is_text("-") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unexpected punctuation {}", token.string),
            ));
        }
        negative = true;
        token = pc.expect_any_token(handle)?;
    }
    if token.kind != TokenType::Number {
        return Err(parse_error(
            pc,
            handle,
            token.line,
            format!("expected number, found {}", token.string),
        ));
    }
    if (token.subtype & TT_FLOAT) != 0 {
        return Err(parse_error(pc, handle, token.line, "unexpected float"));
    }
    let raw = i64::from_ne_bytes(token.int_value.to_ne_bytes());
    let value = if negative { raw.wrapping_neg() } else { raw };
    i32::try_from(value).map_err(|err| {
        parse_error(
            pc,
            handle,
            token.line,
            format!("integer value {value} out of i32 range: {err}"),
        )
    })
}

fn read_pc_f32(pc: &mut Precompiler, handle: SourceHandle) -> Result<f32, GoalError> {
    let mut token = pc.expect_any_token(handle)?;
    let mut negative = false;
    if token.kind == TokenType::Punctuation {
        if !token.is_text("-") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unexpected punctuation {}", token.string),
            ));
        }
        negative = true;
        token = pc.expect_any_token(handle)?;
    }
    if token.kind != TokenType::Number {
        return Err(parse_error(
            pc,
            handle,
            token.line,
            format!("expected number, found {}", token.string),
        ));
    }
    if (token.subtype & TT_FLOAT) != 0 {
        return Ok(if negative {
            -token.float_value
        } else {
            token.float_value
        });
    }
    let raw = i64::from_ne_bytes(token.int_value.to_ne_bytes());
    let value = if negative { raw.wrapping_neg() } else { raw };
    Ok(i64_to_f32(value))
}

fn read_pc_vec3(pc: &mut Precompiler, handle: SourceHandle) -> Result<[f32; 3], GoalError> {
    pc.expect_token_string(handle, "{")?;
    let mut out = [0.0_f32; 3];
    for (idx, slot) in out.iter_mut().enumerate() {
        if pc.check_token_string(handle, "}") {
            return Ok(out);
        }
        *slot = read_pc_f32(pc, handle)?;
        let next = pc.expect_any_token(handle)?;
        if next.is_text("}") {
            return Ok(out);
        }
        if !next.is_text(",") {
            return Err(parse_error(
                pc,
                handle,
                next.line,
                format!("expected a comma, found {}", next.string),
            ));
        }
        if idx == 2 {
            pc.expect_token_string(handle, "}")?;
            return Ok(out);
        }
    }
    Ok(out)
}

fn read_item_info(
    pc: &mut Precompiler,
    handle: SourceHandle,
    classname: String,
    number: i32,
) -> Result<ItemInfo, GoalError> {
    pc.expect_token_string(handle, "{")?;
    let mut info = ItemInfo {
        classname,
        number,
        ..ItemInfo::default()
    };
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            break;
        }
        match token.string.as_str() {
            "name" => info.name = read_pc_string(pc, handle)?,
            "model" => info.model = read_pc_string(pc, handle)?,
            "modelindex" => info.modelindex = read_pc_i32(pc, handle)?,
            "type" => info.item_type = read_pc_i32(pc, handle)?,
            "index" => info.index = read_pc_i32(pc, handle)?,
            "respawntime" => info.respawntime = read_pc_f32(pc, handle)?,
            "mins" => info.mins = read_pc_vec3(pc, handle)?,
            "maxs" => info.maxs = read_pc_vec3(pc, handle)?,
            other => {
                return Err(parse_error(
                    pc,
                    handle,
                    token.line,
                    format!("unknown structure field {other}"),
                ));
            }
        }
    }
    Ok(info)
}

fn parse_item_config_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
    filename: &str,
    max_iteminfo: usize,
) -> Result<ItemConfig, GoalError> {
    let mut items = Vec::new();
    while let Some(token) = pc.read_token(handle)? {
        if !token.is_text("iteminfo") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown definition {}", token.string),
            ));
        }
        if items.len() >= max_iteminfo {
            return Err(GoalError::TooManyItems {
                filename: filename.to_string(),
                max_iteminfo,
            });
        }
        let classname_tok = pc.expect_token_type(handle, TokenType::String, 0)?;
        let classname = truncate_bytes(&classname_tok.strip_double_quotes(), MAX_CLASSNAME_BYTES);
        let number = i32::try_from(items.len()).map_err(|err| {
            parse_error(
                pc,
                handle,
                token.line,
                format!("item index out of i32 range: {err}"),
            )
        })?;
        let info = read_item_info(pc, handle, classname, number)?;
        items.push(info);
    }
    Ok(ItemConfig { items })
}

// ============================================================================
// BSP entity lump parsing helpers
// ============================================================================

fn skip_bsp_ws_and_comments(bytes: &[u8], pos: &mut usize) {
    loop {
        while *pos < bytes.len() && bytes[*pos] <= b' ' {
            *pos += 1;
        }
        if *pos + 1 < bytes.len() && bytes[*pos] == b'/' && bytes[*pos + 1] == b'/' {
            *pos += 2;
            while *pos < bytes.len() && bytes[*pos] != b'\n' {
                *pos += 1;
            }
            continue;
        }
        if *pos + 1 < bytes.len() && bytes[*pos] == b'/' && bytes[*pos + 1] == b'*' {
            *pos += 2;
            while *pos + 1 < bytes.len() && !(bytes[*pos] == b'*' && bytes[*pos + 1] == b'/') {
                *pos += 1;
            }
            if *pos + 1 < bytes.len() {
                *pos += 2;
            } else {
                *pos = bytes.len();
            }
            continue;
        }
        break;
    }
}

fn read_bsp_quoted_string(bytes: &[u8], pos: &mut usize) -> Option<String> {
    if *pos >= bytes.len() || bytes[*pos] != b'"' {
        return None;
    }
    *pos += 1;
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != b'"' {
        *pos += 1;
    }
    if *pos >= bytes.len() {
        return None;
    }
    let slice = &bytes[start..*pos];
    *pos += 1;
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn parse_c_int(raw: &str) -> i32 {
    let trimmed = raw.trim_start();
    let mut chars = trimmed.chars().peekable();
    let mut negative = false;
    if let Some(&sign) = chars.peek() {
        if sign == '-' {
            negative = true;
            chars.next();
        } else if sign == '+' {
            chars.next();
        }
    }
    let mut acc: i64 = 0;
    let mut any_digit = false;
    for ch in chars {
        let Some(digit) = ch.to_digit(10) else {
            break;
        };
        any_digit = true;
        acc = acc.saturating_mul(10).saturating_add(i64::from(digit));
    }
    if !any_digit {
        return 0;
    }
    let signed = if negative { acc.saturating_neg() } else { acc };
    i32::try_from(signed).unwrap_or(if negative { i32::MIN } else { i32::MAX })
}

fn parse_c_float(raw: &str) -> f32 {
    let trimmed = raw.trim();
    if let Ok(val) = trimmed.parse::<f32>() {
        return val;
    }
    // Fall back to parsing leading numeric prefix like C `atof`.
    let mut end = 0_usize;
    let bytes = trimmed.as_bytes();
    if end < bytes.len() && matches!(bytes[end], b'+' | b'-') {
        end += 1;
    }
    let mut seen_dot = false;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_digit() {
            end += 1;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
            end += 1;
        } else {
            break;
        }
    }
    if end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
        let exp_start = end;
        end += 1;
        if end < bytes.len() && matches!(bytes[end], b'+' | b'-') {
            end += 1;
        }
        let digits_start = end;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == digits_start {
            end = exp_start;
        }
    }
    trimmed[..end].parse::<f32>().unwrap_or(0.0)
}
