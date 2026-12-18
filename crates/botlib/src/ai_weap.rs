//! Botlib weapon and projectile configuration and weapon selection AI (`be_ai_weap.c`).
//!
//! Ported from `code/botlib/be_ai_weap.c` and `code/botlib/be_ai_weap.h`:
//!
//! * [`ProjectileInfo`] (`projectileinfo_t`) and [`WeaponInfo`] (`weaponinfo_t`)
//!   hold the parsed weapon and projectile tables from Quake III Arena
//!   `botfiles/weapons.c` scripts.
//! * [`WeaponConfig`] parses `projectileinfo { ... }` and `weaponinfo { ... }`
//!   definitions through [`crate::precomp::Precompiler`] (handling `#include`,
//!   `#define`, `$evalint`, `$evalfloat`, negative numbers, and 3-element float
//!   arrays), validates weapon numbers and required fields, and links each
//!   weapon's embedded [`ProjectileInfo`].
//! * [`BotWeaponState`], [`WeaponStateHandle`], and [`WeaponAi`] provide safe,
//!   context-owned equivalents of `BotAllocWeaponState`, `BotFreeWeaponState`,
//!   `BotResetWeaponState`, `BotGetWeaponInfo`, `BotChooseBestFightWeapon`,
//!   `BotLoadWeaponWeights`, `BotFreeWeaponWeights`, `BotSetupWeaponAI`, and
//!   `BotShutdownWeaponAI` with no global mutable state.
//! * Weapon scoring is decoupled from `ai_weight` via [`WeaponWeightEvaluator`]
//!   as well as direct closure- and weight-slice-based selection methods.

use std::fmt;
use std::path::Path;

use crate::precomp::{PrecompError, Precompiler, SourceHandle, TT_FLOAT, TokenType};
use crate::structs::MAX_STRINGFIELD;

/// Projectile flag: projectile damages through a window (`PFL_WINDOWDAMAGE`).
pub const PFL_WINDOWDAMAGE: i32 = 1;
/// Projectile flag: set when projectile returns to owner (`PFL_RETURN`).
pub const PFL_RETURN: i32 = 2;

/// Weapon flag: set when projectile is fired on key-up event (`WFL_FIRERELEASED`).
pub const WFL_FIRERELEASED: i32 = 1;

/// Damage type flag: damage on direct impact (`DAMAGETYPE_IMPACT`).
pub const DAMAGETYPE_IMPACT: i32 = 1;
/// Damage type flag: radial splash damage (`DAMAGETYPE_RADIAL`).
pub const DAMAGETYPE_RADIAL: i32 = 2;
/// Damage type flag: damage to all entities visible to the projectile (`DAMAGETYPE_VISIBLE`).
pub const DAMAGETYPE_VISIBLE: i32 = 4;
/// Damage type flag: projectile ignores armor (`DAMAGETYPE_IGNOREARMOR` in `botfiles/weapons.c`).
pub const DAMAGETYPE_IGNOREARMOR: i32 = 8;

/// Default maximum weapon table entries (`max_weaponinfo` libvar default).
pub const DEFAULT_MAX_WEAPONINFO: usize = 32;
/// Default maximum projectile definitions (`max_projectileinfo` libvar default).
pub const DEFAULT_MAX_PROJECTILEINFO: usize = 32;
/// Default weapon configuration filename (`weaponconfig` libvar default).
pub const DEFAULT_WEAPON_CONFIG: &str = "weapons.c";
/// Base folder inside Q3A pak archives for bot scripts (`BOTFILESBASEFOLDER`).
pub const BOTFILES_BASE_FOLDER: &str = "botfiles";
/// Maximum number of concurrent bot weapon states (`MAX_CLIENTS` in `q_shared.h`).
pub const MAX_CLIENTS: usize = 64;

/// Signed `FT_INT` minimum enforced by C `l_struct.c`'s `ReadNumber`.
const STRUCT_INT_MIN: i64 = -32_768;
/// Signed `FT_INT` maximum enforced by C `l_struct.c`'s `ReadNumber`.
const STRUCT_INT_MAX: i64 = 32_767;

/// Error returned by weapon configuration parsing or weapon state operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeaponError {
    /// Weapon configuration file could not be opened from the virtual loader or filesystem.
    FileNotFound {
        /// Requested file path.
        filename: String,
        /// Underlying loader or I/O error detail.
        message: String,
    },
    /// Error emitted by [`Precompiler`] during preprocessing or tokenization.
    Precomp(PrecompError),
    /// Syntax, type, range, or unknown-field error while parsing a weapon config.
    Parse {
        /// File name where the error occurred.
        filename: String,
        /// 1-based line number where the error occurred.
        line: u32,
        /// Human-readable error message.
        message: String,
    },
    /// A `weaponinfo` block specified a `number` outside `0..max_weaponinfo`.
    WeaponNumberOutOfRange {
        /// Weapon config file name.
        filename: String,
        /// Offending weapon number.
        number: i32,
        /// Configured `max_weaponinfo` bound.
        max_weaponinfo: usize,
    },
    /// More than `max_projectileinfo` `projectileinfo` blocks were defined.
    TooManyProjectiles {
        /// Weapon config file name.
        filename: String,
        /// Configured `max_projectileinfo` bound.
        max_projectileinfo: usize,
    },
    /// A defined `weaponinfo` entry omitted its `name` field.
    MissingWeaponName {
        /// Weapon config file name.
        filename: String,
        /// Weapon table slot index.
        weapon_number: usize,
    },
    /// A defined `weaponinfo` entry omitted its `projectile` field.
    MissingWeaponProjectile {
        /// Weapon config file name.
        filename: String,
        /// Weapon name.
        weapon_name: String,
    },
    /// A `weaponinfo` entry referenced a `projectile` that was not defined.
    UndefinedProjectile {
        /// Weapon config file name.
        filename: String,
        /// Weapon name.
        weapon_name: String,
        /// Referenced projectile name.
        projectile_name: String,
    },
    /// Weapon state handle did not refer to an allocated [`BotWeaponState`].
    InvalidWeaponState {
        /// Numeric handle value.
        handle: i32,
    },
    /// Operation required a loaded [`WeaponConfig`], but none was configured.
    ConfigNotLoaded,
}

impl fmt::Display for WeaponError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileNotFound { filename, message } => {
                write!(f, "couldn't load {filename}: {message}")
            }
            Self::Precomp(err) => write!(f, "{err}"),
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
            Self::WeaponNumberOutOfRange {
                filename,
                number,
                max_weaponinfo,
            } => write!(
                f,
                "weapon info number {number} out of range [0, {max_weaponinfo}) in {filename}"
            ),
            Self::TooManyProjectiles {
                filename,
                max_projectileinfo,
            } => write!(
                f,
                "more than {max_projectileinfo} projectiles defined in {filename}"
            ),
            Self::MissingWeaponName {
                filename,
                weapon_number,
            } => write!(f, "weapon {weapon_number} has no name in {filename}"),
            Self::MissingWeaponProjectile {
                filename,
                weapon_name,
            } => write!(f, "weapon {weapon_name} has no projectile in {filename}"),
            Self::UndefinedProjectile {
                filename,
                weapon_name,
                projectile_name,
            } => write!(
                f,
                "weapon {weapon_name} uses undefined projectile {projectile_name} in {filename}"
            ),
            Self::InvalidWeaponState { handle } => {
                write!(f, "invalid weapon state {handle}")
            }
            Self::ConfigNotLoaded => f.write_str("weapon config not loaded"),
        }
    }
}

impl std::error::Error for WeaponError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Precomp(err) => Some(err),
            Self::FileNotFound { .. }
            | Self::Parse { .. }
            | Self::WeaponNumberOutOfRange { .. }
            | Self::TooManyProjectiles { .. }
            | Self::MissingWeaponName { .. }
            | Self::MissingWeaponProjectile { .. }
            | Self::UndefinedProjectile { .. }
            | Self::InvalidWeaponState { .. }
            | Self::ConfigNotLoaded => None,
        }
    }
}

impl From<PrecompError> for WeaponError {
    fn from(err: PrecompError) -> Self {
        Self::Precomp(err)
    }
}

/// Projectile properties parsed from a `projectileinfo { ... }` block
/// (`projectileinfo_t` in `be_ai_weap.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectileInfo {
    /// Name of the projectile (`name`).
    pub name: String,
    /// Model of the projectile (`model`).
    pub model: String,
    /// Special projectile flags (`PFL_*`).
    pub flags: i32,
    /// Amount of gravity applied to the projectile `[0, 1]`.
    pub gravity: f32,
    /// Direct impact damage of the projectile.
    pub damage: i32,
    /// Splash damage radius.
    pub radius: f32,
    /// Damage dealt to all entities visible to the projectile.
    pub visdamage: i32,
    /// Damage type bitmask (combination of `DAMAGETYPE_*` flags).
    pub damagetype: i32,
    /// Health increase granted to the owner.
    pub healthinc: i32,
    /// Knockback push applied away from the projectile impact.
    pub push: f32,
    /// Time in seconds before the projectile explodes after firing.
    pub detonation: f32,
    /// Amount the projectile bounces.
    pub bounce: f32,
    /// Amount the bounce decreases per bounce (`bouncefric`).
    pub bouncefric: f32,
    /// Minimum bounce value before bouncing stops.
    pub bouncestop: f32,
}

/// Weapon properties parsed from a `weaponinfo { ... }` block (`weaponinfo_t`
/// in `be_ai_weap.h`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponInfo {
    /// Whether this weapon slot was populated by the configuration (`valid`).
    pub valid: bool,
    /// Weapon number / slot index (`number`).
    pub number: i32,
    /// Display and weight lookup name of the weapon (`name`).
    pub name: String,
    /// Model path of the weapon (`model`).
    pub model: String,
    /// Weapon tier/level (`level`).
    pub level: i32,
    /// Index of the weapon in bot inventory (`weaponindex`).
    pub weaponindex: i32,
    /// Special weapon flags (`WFL_*`).
    pub flags: i32,
    /// Name of the projectile used by this weapon (`projectile`).
    pub projectile: String,
    /// Number of projectiles fired per shot (`numprojectiles`).
    pub numprojectiles: i32,
    /// Horizontal spread of projectiles in degrees from center (`hspread`).
    pub hspread: f32,
    /// Vertical spread of projectiles in degrees from center (`vspread`).
    pub vspread: f32,
    /// Projectile speed (`0.0` = instant hit / hitscan) (`speed`).
    pub speed: f32,
    /// Projectile acceleration (`acceleration * time + speed`).
    pub acceleration: f32,
    /// Recoil vector applied to the player (`recoil[3]`).
    pub recoil: [f32; 3],
    /// Projectile start offset relative to eye and view angles (`offset[3]`).
    pub offset: [f32; 3],
    /// Shoot angle offset relative to view angles (`angleoffset[3]`).
    pub angleoffset: [f32; 3],
    /// Extra vertical velocity imparted to the projectile (`extrazvelocity`).
    pub extrazvelocity: f32,
    /// Ammo amount consumed per shot (`ammoamount`).
    pub ammoamount: i32,
    /// Index of this weapon's ammo in bot inventory (`ammoindex`).
    pub ammoindex: i32,
    /// Time in seconds required to select/activate the weapon (`activate`).
    pub activate: f32,
    /// Time in seconds required to reload the weapon (`reload`).
    pub reload: f32,
    /// Time in seconds before the first shot fires (`spinup`).
    pub spinup: f32,
    /// Time in seconds before the weapon stops firing (`spindown`).
    pub spindown: f32,
    /// Resolved projectile properties referenced by [`WeaponInfo::projectile`] (`proj`).
    pub proj: ProjectileInfo,
}

/// Capacity limits matching the `max_weaponinfo` and `max_projectileinfo`
/// library variables in `be_ai_weap.c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeaponConfigLimits {
    /// Size of the weapon table (`max_weaponinfo`, default [`DEFAULT_MAX_WEAPONINFO`]).
    pub max_weaponinfo: usize,
    /// Maximum number of projectile definitions (`max_projectileinfo`, default [`DEFAULT_MAX_PROJECTILEINFO`]).
    pub max_projectileinfo: usize,
}

impl WeaponConfigLimits {
    /// Construct explicit weapon and projectile capacity limits.
    pub const fn new(max_weaponinfo: usize, max_projectileinfo: usize) -> Self {
        Self {
            max_weaponinfo,
            max_projectileinfo,
        }
    }
}

impl Default for WeaponConfigLimits {
    fn default() -> Self {
        Self {
            max_weaponinfo: DEFAULT_MAX_WEAPONINFO,
            max_projectileinfo: DEFAULT_MAX_PROJECTILEINFO,
        }
    }
}

/// Parsed weapon and projectile configuration (`weaponconfig_t` in
/// `be_ai_weap.c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponConfig {
    /// Weapon table indexed by weapon number (`0..max_weaponinfo`).
    pub weapons: Vec<WeaponInfo>,
    /// Defined projectiles in file order (`0..=max_projectileinfo`).
    pub projectiles: Vec<ProjectileInfo>,
}

impl WeaponConfig {
    /// Load and parse a weapon config file using a virtual file `loader`
    /// (`LoadWeaponConfig` in `be_ai_weap.c`) with default limits (`32`/`32`).
    ///
    /// Configures [`Precompiler`] with `botfiles` as an include path and wraps
    /// `loader` so both `"weapons.c"` and `"botfiles/weapons.c"` (and their
    /// `#include` targets such as `"inv.h"`) resolve transparently.
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if the file cannot be opened, preprocessing
    /// fails, or any weapon/projectile definition is invalid.
    pub fn load<F>(filename: &str, loader: F) -> Result<Self, WeaponError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        Self::load_with_limits(filename, WeaponConfigLimits::default(), loader)
    }

    /// Load and parse a weapon config file using a virtual file `loader` and
    /// explicit [`WeaponConfigLimits`].
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if the file cannot be opened, preprocessing
    /// fails, or any weapon/projectile definition is invalid.
    pub fn load_with_limits<F>(
        filename: &str,
        limits: WeaponConfigLimits,
        loader: F,
    ) -> Result<Self, WeaponError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        let mut pc = Precompiler::new();
        pc.add_include_path(BOTFILES_BASE_FOLDER);
        pc.set_loader(wrap_botfiles_loader(loader));
        Self::load_with_precompiler_and_limits(&mut pc, filename, limits)
    }

    /// Load and parse a weapon config file using an already-configured
    /// [`Precompiler`] with default limits (`32`/`32`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if the file cannot be opened, preprocessing
    /// fails, or any weapon/projectile definition is invalid.
    pub fn load_with_precompiler(
        pc: &mut Precompiler,
        filename: &str,
    ) -> Result<Self, WeaponError> {
        Self::load_with_precompiler_and_limits(pc, filename, WeaponConfigLimits::default())
    }

    /// Load and parse a weapon config file using an already-configured
    /// [`Precompiler`] and explicit [`WeaponConfigLimits`].
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if the file cannot be opened, preprocessing
    /// fails, or any weapon/projectile definition is invalid.
    pub fn load_with_precompiler_and_limits(
        pc: &mut Precompiler,
        filename: &str,
        limits: WeaponConfigLimits,
    ) -> Result<Self, WeaponError> {
        let handle = open_botfile_source(pc, filename)?;
        let result = parse_weapon_config_handle(pc, handle, filename, limits);
        pc.free_source(handle);
        result
    }

    /// Parse a weapon config directly from an in-memory string with default
    /// limits (`32`/`32`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if preprocessing or weapon/projectile parsing
    /// fails.
    pub fn load_from_str(name: &str, source: &str) -> Result<Self, WeaponError> {
        Self::load_from_memory_with_limits(name, source.as_bytes(), WeaponConfigLimits::default())
    }

    /// Parse a weapon config directly from an in-memory string with explicit
    /// [`WeaponConfigLimits`].
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if preprocessing or weapon/projectile parsing
    /// fails.
    pub fn load_from_str_with_limits(
        name: &str,
        source: &str,
        limits: WeaponConfigLimits,
    ) -> Result<Self, WeaponError> {
        Self::load_from_memory_with_limits(name, source.as_bytes(), limits)
    }

    /// Parse a weapon config directly from an in-memory byte buffer with
    /// default limits (`32`/`32`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if preprocessing or weapon/projectile parsing
    /// fails.
    pub fn load_from_memory(name: &str, bytes: &[u8]) -> Result<Self, WeaponError> {
        Self::load_from_memory_with_limits(name, bytes, WeaponConfigLimits::default())
    }

    /// Parse a weapon config directly from an in-memory byte buffer with
    /// explicit [`WeaponConfigLimits`].
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if preprocessing or weapon/projectile parsing
    /// fails.
    pub fn load_from_memory_with_limits(
        name: &str,
        bytes: &[u8],
        limits: WeaponConfigLimits,
    ) -> Result<Self, WeaponError> {
        let mut pc = Precompiler::new();
        let handle = pc.load_source_memory(name, bytes)?;
        let result = parse_weapon_config_handle(&mut pc, handle, name, limits);
        pc.free_source(handle);
        result
    }

    /// Total number of weapon table slots (`wc->numweapons`).
    pub fn num_weapons(&self) -> usize {
        self.weapons.len()
    }

    /// Number of parsed projectile definitions (`wc->numprojectiles`).
    pub fn num_projectiles(&self) -> usize {
        self.projectiles.len()
    }

    /// Return whether `weapon` is a valid 1-based weapon table number
    /// (`BotValidWeaponNumber` in `be_ai_weap.c`, fixing C's `weaponnum > numweapons`
    /// off-by-one to prevent out-of-bounds access at `weapon == num_weapons()`).
    pub fn is_valid_weapon_number(&self, weapon: i32) -> bool {
        if weapon <= 0 {
            return false;
        }
        usize::try_from(weapon).is_ok_and(|index| index < self.weapons.len())
    }

    /// Look up weapon table slot `weapon` when `is_valid_weapon_number(weapon)`
    /// holds (`BotGetWeaponInfo` lookup).
    ///
    /// Returns `Some(&WeaponInfo)` for any in-range slot `1..num_weapons()`;
    /// check [`WeaponInfo::valid`] to determine whether the slot was defined in
    /// the config.
    pub fn weapon_info(&self, weapon: i32) -> Option<&WeaponInfo> {
        if !self.is_valid_weapon_number(weapon) {
            return None;
        }
        let index = usize::try_from(weapon).ok()?;
        self.weapons.get(index)
    }

    /// Look up weapon table slot `weapon`, returning `Some` only if the slot is
    /// in range and marked [`WeaponInfo::valid`].
    pub fn valid_weapon_info(&self, weapon: i32) -> Option<&WeaponInfo> {
        self.weapon_info(weapon).filter(|info| info.valid)
    }

    /// Find the first valid weapon whose [`WeaponInfo::name`] matches `name`.
    pub fn weapon_by_name(&self, name: &str) -> Option<&WeaponInfo> {
        self.weapons
            .iter()
            .find(|weapon| weapon.valid && weapon.name == name)
    }

    /// Find the first projectile whose [`ProjectileInfo::name`] matches `name`.
    pub fn projectile_by_name(&self, name: &str) -> Option<&ProjectileInfo> {
        self.projectiles.iter().find(|proj| proj.name == name)
    }

    /// Iterate over all defined (`valid == true`) weapons in slot order.
    pub fn valid_weapons(&self) -> impl Iterator<Item = &WeaponInfo> {
        self.weapons.iter().filter(|weapon| weapon.valid)
    }

    /// Build a per-weapon weight lookup table (`WeaponWeightIndex` in
    /// `be_ai_weap.c`), mapping each weapon slot to the index returned by
    /// `find_weight(&weapon.name)`.
    pub fn weapon_weight_index<F>(&self, mut find_weight: F) -> Vec<Option<usize>>
    where
        F: FnMut(&str) -> Option<usize>,
    {
        self.weapons
            .iter()
            .map(|weapon| {
                if weapon.valid {
                    find_weight(&weapon.name)
                } else {
                    None
                }
            })
            .collect()
    }

    /// Select the highest-scoring valid weapon using a caller-supplied `scorer`
    /// closure (`BotChooseBestFightWeapon` selection loop).
    ///
    /// Mirrors C's exact tie-breaking and threshold semantics:
    /// * Starts with `best_weight = 0.0` and `best_weapon = 0`.
    /// * Skips slots with `valid == false`.
    /// * Replaces `best_weapon` only on strictly greater `weight > best_weight`
    ///   (so weights `<= 0.0` or `NaN` are ignored and ties keep the lower slot
    ///   index).
    pub fn choose_best_fight_weapon_with<F>(&self, inventory: &[i32], mut scorer: F) -> i32
    where
        F: FnMut(&WeaponInfo, &[i32]) -> f32,
    {
        let mut best_weight: f32 = 0.0;
        let mut best_weapon: i32 = 0;
        for (index, weapon) in self.weapons.iter().enumerate() {
            if !weapon.valid {
                continue;
            }
            let weight = scorer(weapon, inventory);
            if weight > best_weight
                && let Ok(weapon_num) = i32::try_from(index)
            {
                best_weight = weight;
                best_weapon = weapon_num;
            }
        }
        best_weapon
    }

    /// Select the highest-scoring valid weapon from a slice of per-weapon
    /// weights indexed by weapon slot number.
    ///
    /// Slots outside `weights` or with `valid == false` are skipped; weights
    /// `<= 0.0` or `NaN` never win, and ties keep the lower weapon number.
    pub fn choose_best_fight_weapon_from_weights(&self, weights: &[f32]) -> i32 {
        let mut best_weight: f32 = 0.0;
        let mut best_weapon: i32 = 0;
        for (index, weapon) in self.weapons.iter().enumerate() {
            if !weapon.valid {
                continue;
            }
            let Some(&weight) = weights.get(index) else {
                continue;
            };
            if weight > best_weight
                && let Ok(weapon_num) = i32::try_from(index)
            {
                best_weight = weight;
                best_weapon = weapon_num;
            }
        }
        best_weapon
    }
}

/// Convenience wrapper for [`WeaponConfig::load`] (`LoadWeaponConfig` in
/// `be_ai_weap.c`).
///
/// # Errors
///
/// Returns [`WeaponError`] if the file cannot be opened, preprocessing fails,
/// or any weapon/projectile definition is invalid.
pub fn load_weapon_config<F>(filename: &str, loader: F) -> Result<WeaponConfig, WeaponError>
where
    F: FnMut(&str) -> Option<Vec<u8>> + 'static,
{
    WeaponConfig::load(filename, loader)
}

/// Evaluates combat desirability weights for weapons given a bot's inventory.
///
/// This trait decouples `ai_weap` from `ai_weight` while mirroring the two
/// operations `be_ai_weap.c` performs on a `weightconfig_t`: resolving a weapon
/// name to a weight index (`FindFuzzyWeight`) and evaluating that weight for an
/// inventory slice (`FuzzyWeight`).
pub trait WeaponWeightEvaluator: fmt::Debug {
    /// Resolve `name` to a weight index (`FindFuzzyWeight`), returning `None`
    /// when no weight entry exists for that weapon.
    fn find_weight(&self, name: &str) -> Option<usize>;

    /// Evaluate the weight at `weight_index` against `inventory` (`FuzzyWeight`).
    fn evaluate_weight(&self, inventory: &[i32], weight_index: usize) -> f32;
}

/// Opaque 1-based handle identifying an allocated [`BotWeaponState`]
/// (`1..=MAX_CLIENTS`, matching C's `int weaponstate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WeaponStateHandle(i32);

impl WeaponStateHandle {
    /// Construct a handle from a C-style 1-based integer, returning `None` if
    /// outside `1..=MAX_CLIENTS`.
    pub fn from_raw(handle: i32) -> Option<Self> {
        let index = usize::try_from(handle).ok()?;
        (1..=MAX_CLIENTS).contains(&index).then_some(Self(handle))
    }

    /// 1-based slot index matching C's `botweaponstates[handle]`.
    pub fn index(self) -> usize {
        usize::try_from(self.0).unwrap_or(0)
    }

    /// Underlying C-style `i32` handle value (`1..=MAX_CLIENTS`).
    pub const fn as_raw(self) -> i32 {
        self.0
    }
}

/// Per-bot weapon AI state (`bot_weaponstate_t` in `be_ai_weap.c`).
#[derive(Debug, Default)]
pub struct BotWeaponState {
    weights: Option<Box<dyn WeaponWeightEvaluator>>,
    weight_index: Vec<Option<usize>>,
}

impl BotWeaponState {
    /// Create an empty weapon state with no weapon weights attached.
    pub fn new() -> Self {
        Self::default()
    }

    /// Install a [`WeaponWeightEvaluator`] and precompute the per-weapon weight
    /// index table against `config` (`BotLoadWeaponWeights` +
    /// `WeaponWeightIndex`).
    pub fn set_weights(
        &mut self,
        config: &WeaponConfig,
        evaluator: Box<dyn WeaponWeightEvaluator>,
    ) {
        let index = config.weapon_weight_index(|name| evaluator.find_weight(name));
        self.weights = Some(evaluator);
        self.weight_index = index;
    }

    /// Release any installed weapon weights and clear the weight index
    /// (`BotFreeWeaponWeights`).
    pub fn free_weights(&mut self) {
        self.weights = None;
        self.weight_index.clear();
    }

    /// Whether a weapon weight evaluator is currently installed.
    pub fn has_weights(&self) -> bool {
        self.weights.is_some()
    }

    /// Precomputed per-weapon weight index table (`weaponweightindex`).
    pub fn weight_index(&self) -> &[Option<usize>] {
        &self.weight_index
    }

    /// Reset transient weapon state (`BotResetWeaponState` in `be_ai_weap.c`).
    ///
    /// Matches C's no-op behavior: installed weapon weights remain active
    /// across bot resets.
    pub fn reset(&mut self) {}

    /// Retrieve weapon info for `weapon` from `config` (`BotGetWeaponInfo`).
    pub fn weapon_info<'a>(&self, config: &'a WeaponConfig, weapon: i32) -> Option<&'a WeaponInfo> {
        config.weapon_info(weapon)
    }

    /// Choose the best fight weapon using the installed
    /// [`WeaponWeightEvaluator`] (`BotChooseBestFightWeapon`).
    ///
    /// Returns `0` when no weights are installed or no valid weapon achieves a
    /// weight strictly greater than `0.0`.
    pub fn choose_best_fight_weapon(&self, config: &WeaponConfig, inventory: &[i32]) -> i32 {
        let Some(evaluator) = self.weights.as_deref() else {
            return 0;
        };
        let mut best_weight: f32 = 0.0;
        let mut best_weapon: i32 = 0;
        for (slot, weapon) in config.weapons.iter().enumerate() {
            if !weapon.valid {
                continue;
            }
            let Some(weight_idx) = self.weight_index.get(slot).copied().flatten() else {
                continue;
            };
            let weight = evaluator.evaluate_weight(inventory, weight_idx);
            if weight > best_weight
                && let Ok(weapon_num) = i32::try_from(slot)
            {
                best_weight = weight;
                best_weapon = weapon_num;
            }
        }
        best_weapon
    }

    /// Choose the best fight weapon using a caller-supplied scorer closure.
    pub fn choose_best_fight_weapon_with<F>(
        &self,
        config: &WeaponConfig,
        inventory: &[i32],
        scorer: F,
    ) -> i32
    where
        F: FnMut(&WeaponInfo, &[i32]) -> f32,
    {
        config.choose_best_fight_weapon_with(inventory, scorer)
    }

    /// Choose the best fight weapon from a slice of per-weapon weights indexed
    /// by weapon number.
    pub fn choose_best_fight_weapon_from_weights(
        &self,
        config: &WeaponConfig,
        weights: &[f32],
    ) -> i32 {
        config.choose_best_fight_weapon_from_weights(weights)
    }
}

/// Safe, self-contained manager owning the active [`WeaponConfig`] and
/// allocated [`BotWeaponState`] handles (replaces the file-scope
/// `weaponconfig` and `botweaponstates[MAX_CLIENTS + 1]` globals in
/// `be_ai_weap.c`).
#[derive(Debug)]
pub struct WeaponAi {
    config: Option<WeaponConfig>,
    states: Vec<Option<BotWeaponState>>,
}

impl Default for WeaponAi {
    fn default() -> Self {
        Self::new()
    }
}

impl WeaponAi {
    /// Create an uninitialized weapon AI manager with no loaded config and
    /// [`MAX_CLIENTS`] free weapon state slots.
    pub fn new() -> Self {
        let mut states = Vec::with_capacity(MAX_CLIENTS + 1);
        states.resize_with(MAX_CLIENTS + 1, || None);
        Self {
            config: None,
            states,
        }
    }

    /// Create a weapon AI manager already initialized with `config`.
    pub fn with_config(config: WeaponConfig) -> Self {
        let mut ai = Self::new();
        ai.config = Some(config);
        ai
    }

    /// Load a weapon configuration using a virtual file loader
    /// (`BotSetupWeaponAI`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if loading or parsing `filename` fails.
    pub fn setup_with_loader<F>(&mut self, filename: &str, loader: F) -> Result<(), WeaponError>
    where
        F: FnMut(&str) -> Option<Vec<u8>> + 'static,
    {
        self.config = Some(WeaponConfig::load(filename, loader)?);
        Ok(())
    }

    /// Load a weapon configuration using an already-configured [`Precompiler`]
    /// (`BotSetupWeaponAI`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError`] if loading or parsing `filename` fails.
    pub fn setup_with_precompiler(
        &mut self,
        pc: &mut Precompiler,
        filename: &str,
    ) -> Result<(), WeaponError> {
        self.config = Some(WeaponConfig::load_with_precompiler(pc, filename)?);
        Ok(())
    }

    /// Install a pre-loaded [`WeaponConfig`].
    pub fn set_config(&mut self, config: WeaponConfig) {
        self.config = Some(config);
    }

    /// Currently loaded [`WeaponConfig`], if any.
    pub fn config(&self) -> Option<&WeaponConfig> {
        self.config.as_ref()
    }

    /// Shut down weapon AI, releasing the loaded [`WeaponConfig`] and freeing
    /// all allocated [`BotWeaponState`] slots (`BotShutdownWeaponAI`).
    pub fn shutdown(&mut self) {
        self.config = None;
        for slot in self.states.iter_mut().skip(1) {
            *slot = None;
        }
    }

    /// Allocate a new [`BotWeaponState`] and return its 1-based handle
    /// (`BotAllocWeaponState` in `be_ai_weap.c`).
    ///
    /// Returns `None` when all [`MAX_CLIENTS`] slots are already in use.
    pub fn alloc_weapon_state(&mut self) -> Option<WeaponStateHandle> {
        for slot_idx in 1..=MAX_CLIENTS {
            if let Some(slot) = self.states.get_mut(slot_idx)
                && slot.is_none()
            {
                let raw = i32::try_from(slot_idx).ok()?;
                let handle = WeaponStateHandle::from_raw(raw)?;
                *slot = Some(BotWeaponState::new());
                return Some(handle);
            }
        }
        None
    }

    /// Free an allocated [`BotWeaponState`] and its weights
    /// (`BotFreeWeaponState` in `be_ai_weap.c`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError::InvalidWeaponState`] if `handle` is not currently
    /// allocated.
    pub fn free_weapon_state(&mut self, handle: WeaponStateHandle) -> Result<(), WeaponError> {
        let index = handle.index();
        let Some(slot) = self.states.get_mut(index) else {
            return Err(WeaponError::InvalidWeaponState {
                handle: handle.as_raw(),
            });
        };
        let Some(mut state) = slot.take() else {
            return Err(WeaponError::InvalidWeaponState {
                handle: handle.as_raw(),
            });
        };
        state.free_weights();
        Ok(())
    }

    /// Reset an allocated [`BotWeaponState`] (`BotResetWeaponState` in
    /// `be_ai_weap.c`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError::InvalidWeaponState`] if `handle` is not currently
    /// allocated.
    pub fn reset_weapon_state(&mut self, handle: WeaponStateHandle) -> Result<(), WeaponError> {
        let state =
            self.weapon_state_mut(handle)
                .ok_or_else(|| WeaponError::InvalidWeaponState {
                    handle: handle.as_raw(),
                })?;
        state.reset();
        Ok(())
    }

    /// Borrow an allocated [`BotWeaponState`] by handle
    /// (`BotWeaponStateFromHandle`).
    pub fn weapon_state(&self, handle: WeaponStateHandle) -> Option<&BotWeaponState> {
        self.states.get(handle.index()).and_then(Option::as_ref)
    }

    /// Mutably borrow an allocated [`BotWeaponState`] by handle.
    pub fn weapon_state_mut(&mut self, handle: WeaponStateHandle) -> Option<&mut BotWeaponState> {
        self.states.get_mut(handle.index()).and_then(Option::as_mut)
    }

    /// Number of currently allocated weapon states.
    pub fn active_weapon_state_count(&self) -> usize {
        self.states
            .iter()
            .skip(1)
            .filter(|slot| slot.is_some())
            .count()
    }

    /// Install a [`WeaponWeightEvaluator`] onto weapon state `handle` and build
    /// its weapon weight index (`BotLoadWeaponWeights` decoupled from file I/O).
    ///
    /// Any previously installed weights on `handle` are freed first (matching
    /// `BotFreeWeaponWeights`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError::InvalidWeaponState`] if `handle` is not allocated
    /// or [`WeaponError::ConfigNotLoaded`] if no [`WeaponConfig`] is loaded.
    pub fn set_weapon_weights(
        &mut self,
        handle: WeaponStateHandle,
        evaluator: Box<dyn WeaponWeightEvaluator>,
    ) -> Result<(), WeaponError> {
        let index = handle.index();
        let Some(Some(state)) = self.states.get_mut(index) else {
            return Err(WeaponError::InvalidWeaponState {
                handle: handle.as_raw(),
            });
        };
        state.free_weights();
        let Some(config) = self.config.as_ref() else {
            return Err(WeaponError::ConfigNotLoaded);
        };
        state.set_weights(config, evaluator);
        Ok(())
    }

    /// Free the installed weapon weights on `handle` (`BotFreeWeaponWeights`).
    ///
    /// # Errors
    ///
    /// Returns [`WeaponError::InvalidWeaponState`] if `handle` is not allocated.
    pub fn free_weapon_weights(&mut self, handle: WeaponStateHandle) -> Result<(), WeaponError> {
        let state =
            self.weapon_state_mut(handle)
                .ok_or_else(|| WeaponError::InvalidWeaponState {
                    handle: handle.as_raw(),
                })?;
        state.free_weights();
        Ok(())
    }

    /// Retrieve weapon info for `weapon` through weapon state `handle`
    /// (`BotGetWeaponInfo` in `be_ai_weap.c`).
    ///
    /// Returns `None` if `handle` is not allocated, no [`WeaponConfig`] is
    /// loaded, or `weapon` is outside `1..num_weapons()`.
    pub fn get_weapon_info(&self, handle: WeaponStateHandle, weapon: i32) -> Option<&WeaponInfo> {
        let state = self.weapon_state(handle)?;
        let config = self.config.as_ref()?;
        state.weapon_info(config, weapon)
    }

    /// Choose the best fight weapon for `handle` using its installed
    /// [`WeaponWeightEvaluator`] (`BotChooseBestFightWeapon` in `be_ai_weap.c`).
    ///
    /// Returns `0` if `handle` is not allocated, no [`WeaponConfig`] is loaded,
    /// no weights are installed on `handle`, or no valid weapon scores above
    /// `0.0`.
    pub fn choose_best_fight_weapon(&self, handle: WeaponStateHandle, inventory: &[i32]) -> i32 {
        let Some(state) = self.weapon_state(handle) else {
            return 0;
        };
        let Some(config) = self.config.as_ref() else {
            return 0;
        };
        state.choose_best_fight_weapon(config, inventory)
    }

    /// Choose the best fight weapon for `handle` using a caller-supplied scorer
    /// closure.
    ///
    /// Returns `0` if `handle` is not allocated, no [`WeaponConfig`] is loaded,
    /// or no valid weapon scores above `0.0`.
    pub fn choose_best_fight_weapon_with<F>(
        &self,
        handle: WeaponStateHandle,
        inventory: &[i32],
        scorer: F,
    ) -> i32
    where
        F: FnMut(&WeaponInfo, &[i32]) -> f32,
    {
        let Some(state) = self.weapon_state(handle) else {
            return 0;
        };
        let Some(config) = self.config.as_ref() else {
            return 0;
        };
        state.choose_best_fight_weapon_with(config, inventory, scorer)
    }

    /// Choose the best fight weapon for `handle` from a slice of per-weapon
    /// weights indexed by weapon number.
    ///
    /// Returns `0` if `handle` is not allocated, no [`WeaponConfig`] is loaded,
    /// or no valid weapon has a weight strictly greater than `0.0`.
    pub fn choose_best_fight_weapon_from_weights(
        &self,
        handle: WeaponStateHandle,
        weights: &[f32],
    ) -> i32 {
        let Some(state) = self.weapon_state(handle) else {
            return 0;
        };
        let Some(config) = self.config.as_ref() else {
            return 0;
        };
        state.choose_best_fight_weapon_from_weights(config, weights)
    }
}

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

fn open_botfile_source(pc: &mut Precompiler, filename: &str) -> Result<SourceHandle, WeaponError> {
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
            Err(WeaponError::FileNotFound {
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
) -> WeaponError {
    let filename = pc
        .source(handle)
        .map_or_default(|source| source.current_filename().to_string());
    WeaponError::Parse {
        filename,
        line,
        message: message.into(),
    }
}

fn truncate_string_field(value: &str) -> String {
    let max_bytes = MAX_STRINGFIELD.saturating_sub(1);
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

fn read_pc_string(pc: &mut Precompiler, handle: SourceHandle) -> Result<String, WeaponError> {
    let token = pc.expect_token_type(handle, TokenType::String, 0)?;
    Ok(truncate_string_field(&token.strip_double_quotes()))
}

fn read_pc_i32(pc: &mut Precompiler, handle: SourceHandle) -> Result<i32, WeaponError> {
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
    if !(STRUCT_INT_MIN..=STRUCT_INT_MAX).contains(&value) {
        return Err(parse_error(
            pc,
            handle,
            token.line,
            format!("value {value} out of range [{STRUCT_INT_MIN}, {STRUCT_INT_MAX}]"),
        ));
    }
    i32::try_from(value).map_err(|err| {
        parse_error(
            pc,
            handle,
            token.line,
            format!("integer value {value} out of i32 range: {err}"),
        )
    })
}

fn read_pc_f32(pc: &mut Precompiler, handle: SourceHandle) -> Result<f32, WeaponError> {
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

fn read_pc_vec3(pc: &mut Precompiler, handle: SourceHandle) -> Result<[f32; 3], WeaponError> {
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

fn read_projectile_info(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<ProjectileInfo, WeaponError> {
    pc.expect_token_string(handle, "{")?;
    let mut info = ProjectileInfo::default();
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            break;
        }
        match token.string.as_str() {
            "name" => info.name = read_pc_string(pc, handle)?,
            "model" => info.model = read_pc_string(pc, handle)?,
            "flags" => info.flags = read_pc_i32(pc, handle)?,
            "gravity" => info.gravity = read_pc_f32(pc, handle)?,
            "damage" => info.damage = read_pc_i32(pc, handle)?,
            "radius" => info.radius = read_pc_f32(pc, handle)?,
            "visdamage" => info.visdamage = read_pc_i32(pc, handle)?,
            "damagetype" => info.damagetype = read_pc_i32(pc, handle)?,
            "healthinc" => info.healthinc = read_pc_i32(pc, handle)?,
            "push" => info.push = read_pc_f32(pc, handle)?,
            "detonation" => info.detonation = read_pc_f32(pc, handle)?,
            "bounce" => info.bounce = read_pc_f32(pc, handle)?,
            "bouncefric" => info.bouncefric = read_pc_f32(pc, handle)?,
            "bouncestop" => info.bouncestop = read_pc_f32(pc, handle)?,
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

fn read_weapon_info(pc: &mut Precompiler, handle: SourceHandle) -> Result<WeaponInfo, WeaponError> {
    pc.expect_token_string(handle, "{")?;
    let mut info = WeaponInfo::default();
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            break;
        }
        match token.string.as_str() {
            "number" => info.number = read_pc_i32(pc, handle)?,
            "name" => info.name = read_pc_string(pc, handle)?,
            "level" => info.level = read_pc_i32(pc, handle)?,
            "model" => info.model = read_pc_string(pc, handle)?,
            "weaponindex" => info.weaponindex = read_pc_i32(pc, handle)?,
            "flags" => info.flags = read_pc_i32(pc, handle)?,
            "projectile" => info.projectile = read_pc_string(pc, handle)?,
            "numprojectiles" => info.numprojectiles = read_pc_i32(pc, handle)?,
            "hspread" => info.hspread = read_pc_f32(pc, handle)?,
            "vspread" => info.vspread = read_pc_f32(pc, handle)?,
            "speed" => info.speed = read_pc_f32(pc, handle)?,
            "acceleration" => info.acceleration = read_pc_f32(pc, handle)?,
            "recoil" => info.recoil = read_pc_vec3(pc, handle)?,
            "offset" => info.offset = read_pc_vec3(pc, handle)?,
            "angleoffset" => info.angleoffset = read_pc_vec3(pc, handle)?,
            "extrazvelocity" => info.extrazvelocity = read_pc_f32(pc, handle)?,
            "ammoamount" => info.ammoamount = read_pc_i32(pc, handle)?,
            "ammoindex" => info.ammoindex = read_pc_i32(pc, handle)?,
            "activate" => info.activate = read_pc_f32(pc, handle)?,
            "reload" => info.reload = read_pc_f32(pc, handle)?,
            "spinup" => info.spinup = read_pc_f32(pc, handle)?,
            "spindown" => info.spindown = read_pc_f32(pc, handle)?,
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

fn parse_weapon_config_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
    filename: &str,
    limits: WeaponConfigLimits,
) -> Result<WeaponConfig, WeaponError> {
    let mut weapons = vec![WeaponInfo::default(); limits.max_weaponinfo];
    let mut projectiles = Vec::new();

    while let Some(token) = pc.read_token(handle)? {
        if token.is_text("weaponinfo") {
            let mut info = read_weapon_info(pc, handle)?;
            let Ok(slot_index) = usize::try_from(info.number) else {
                return Err(WeaponError::WeaponNumberOutOfRange {
                    filename: filename.to_string(),
                    number: info.number,
                    max_weaponinfo: limits.max_weaponinfo,
                });
            };
            if slot_index >= limits.max_weaponinfo {
                return Err(WeaponError::WeaponNumberOutOfRange {
                    filename: filename.to_string(),
                    number: info.number,
                    max_weaponinfo: limits.max_weaponinfo,
                });
            }
            info.valid = true;
            weapons[slot_index] = info;
        } else if token.is_text("projectileinfo") {
            if projectiles.len() >= limits.max_projectileinfo {
                return Err(WeaponError::TooManyProjectiles {
                    filename: filename.to_string(),
                    max_projectileinfo: limits.max_projectileinfo,
                });
            }
            let info = read_projectile_info(pc, handle)?;
            projectiles.push(info);
        } else {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown definition {} in {filename}", token.string),
            ));
        }
    }

    resolve_weapon_projectiles(&mut weapons, &projectiles, filename)?;
    Ok(WeaponConfig {
        weapons,
        projectiles,
    })
}

fn resolve_weapon_projectiles(
    weapons: &mut [WeaponInfo],
    projectiles: &[ProjectileInfo],
    filename: &str,
) -> Result<(), WeaponError> {
    for (slot, weapon) in weapons.iter_mut().enumerate() {
        if !weapon.valid {
            continue;
        }
        if weapon.name.is_empty() {
            return Err(WeaponError::MissingWeaponName {
                filename: filename.to_string(),
                weapon_number: slot,
            });
        }
        if weapon.projectile.is_empty() {
            return Err(WeaponError::MissingWeaponProjectile {
                filename: filename.to_string(),
                weapon_name: weapon.name.clone(),
            });
        }
        let Some(matched) = projectiles
            .iter()
            .find(|proj| proj.name == weapon.projectile)
        else {
            return Err(WeaponError::UndefinedProjectile {
                filename: filename.to_string(),
                weapon_name: weapon.name.clone(),
                projectile_name: weapon.projectile.clone(),
            });
        };
        weapon.proj = matched.clone();
    }
    Ok(())
}
