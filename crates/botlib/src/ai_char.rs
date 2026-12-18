//! Bot character profile parser, inheritance hierarchy, skill-level
//! interpolation, and runtime handle manager (`code/botlib/be_ai_char.c`).
//!
//! Ported from `code/botlib/be_ai_char.c`, `code/botlib/be_ai_char.h`, and
//! `botfiles/chars.h` into safe, idiomatic Rust:
//!
//! * [`CharacteristicValue`] and [`BotCharacter`] store fixed-size tables of
//!   [`MAX_CHARACTERISTICS`] (80) typed characteristics (`Empty`, `Float`,
//!   `Integer`, `String`).
//! * [`bot_load_character_from_file`], [`bot_default_characteristics`],
//!   [`bot_load_character_skill`], [`bot_interpolate_characters`], and
//!   [`bot_load_character`] parse Q3A `skill <N> { ... }` blocks and
//!   `character "<name>" { ... }` blocks (with optional nested `skill <N>`
//!   blocks) via [`crate::precomp::Precompiler`] so `#include "chars.h"` and
//!   `#include "bots/default_c.c"` resolve natively from [`PakSet`] or a
//!   virtual file loader.
//! * Missing characteristics inherit from [`DEFAULT_CHARACTER`]
//!   (`bots/default_c.c`) at the matching skill level, and when no default
//!   entry fills a slot, fall back to lower skill definitions in the same
//!   character file.
//! * Fractional skills (clamped to `[1.0, 5.0]`, between skills `1..4` or
//!   `4..5`) linearly interpolate both `Float` and `Integer` characteristics
//!   while preserving `String` values from the lower/base profile.
//! * [`BotCharAi`] manages up to [`MAX_CLIENTS`] (64) active [`CharHandle`]
//!   slots (`1..=MAX_CLIENTS`) with optional handle caching and typed/bounded
//!   runtime characteristic queries (`characteristic_float`,
//!   `characteristic_bfloat`, `characteristic_integer`,
//!   `characteristic_binteger`, `characteristic_string`,
//!   `check_characteristic_index`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::Path;

use ioq3_qcommon::pak::PakSet;

use crate::precomp::{PrecompError, Precompiler, SourceHandle, TT_FLOAT, TT_INTEGER, TokenType};

/// Maximum number of characteristics per bot profile (`MAX_CHARACTERISTICS`).
pub const MAX_CHARACTERISTICS: usize = 80;
/// Characteristic type code for floating-point values (`CT_FLOAT`).
pub const CT_FLOAT: i32 = 1;
/// Characteristic type code for integer values (`CT_INTEGER`).
pub const CT_INTEGER: i32 = 2;
/// Characteristic type code for string values (`CT_STRING`).
pub const CT_STRING: i32 = 3;
/// Maximum number of concurrent bot character handle slots (`MAX_CLIENTS`).
pub const MAX_CLIENTS: usize = 64;
/// Fallback character profile path (`DEFAULT_CHARACTER` in `be_ai_char.c`).
pub const DEFAULT_CHARACTER: &str = "bots/default_c.c";
/// Base folder inside Q3A pak archives for bot scripts (`BOTFILESBASEFOLDER`).
pub const BOTFILES_BASE_FOLDER: &str = "botfiles";

/// Characteristic index: display name (`string`).
pub const CHARACTERISTIC_NAME: usize = 0;
/// Characteristic index: gender (`"male"`, `"female"`, or `"it"`).
pub const CHARACTERISTIC_GENDER: usize = 1;
/// Characteristic index: attack movement skill (`float [0, 1]`).
pub const CHARACTERISTIC_ATTACK_SKILL: usize = 2;
/// Characteristic index: weapon weight script path (`string`).
pub const CHARACTERISTIC_WEAPONWEIGHTS: usize = 3;
/// Characteristic index: view angle difference factor (`float (0, 1]`).
pub const CHARACTERISTIC_VIEW_FACTOR: usize = 4;
/// Characteristic index: maximum view angle change per step (`float/int [1, 360]`).
pub const CHARACTERISTIC_VIEW_MAXCHANGE: usize = 5;
/// Characteristic index: reaction time in seconds (`float [0, 5]`).
pub const CHARACTERISTIC_REACTIONTIME: usize = 6;
/// Characteristic index: base aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY: usize = 7;
/// Characteristic index: machinegun aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_MACHINEGUN: usize = 8;
/// Characteristic index: shotgun aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_SHOTGUN: usize = 9;
/// Characteristic index: rocket launcher aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_ROCKETLAUNCHER: usize = 10;
/// Characteristic index: grenade launcher aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_GRENADELAUNCHER: usize = 11;
/// Characteristic index: lightning gun aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_LIGHTNING: usize = 12;
/// Characteristic index: plasma gun aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_PLASMAGUN: usize = 13;
/// Characteristic index: railgun aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_RAILGUN: usize = 14;
/// Characteristic index: BFG10K aim accuracy (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_ACCURACY_BFG10K: usize = 15;
/// Characteristic index: base aim prediction skill (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_SKILL: usize = 16;
/// Characteristic index: rocket launcher aim skill (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_SKILL_ROCKETLAUNCHER: usize = 17;
/// Characteristic index: grenade launcher aim skill (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_SKILL_GRENADELAUNCHER: usize = 18;
/// Characteristic index: plasma gun aim skill (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_SKILL_PLASMAGUN: usize = 19;
/// Characteristic index: BFG10K aim skill (`float [0, 1]`).
pub const CHARACTERISTIC_AIM_SKILL_BFG10K: usize = 20;
/// Characteristic index: chat file path (`string`).
pub const CHARACTERISTIC_CHAT_FILE: usize = 21;
/// Characteristic index: chat character name (`string`).
pub const CHARACTERISTIC_CHAT_NAME: usize = 22;
/// Characteristic index: typing speed in characters per minute (`integer [1, 4000]`).
pub const CHARACTERISTIC_CHAT_CPM: usize = 23;
/// Characteristic index: tendency to insult or praise (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_INSULT: usize = 24;
/// Characteristic index: tendency to chat about miscellaneous topics (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_MISC: usize = 25;
/// Characteristic index: tendency to chat at start or end of level (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_STARTENDLEVEL: usize = 26;
/// Characteristic index: tendency to chat when entering or exiting game (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_ENTEREXITGAME: usize = 27;
/// Characteristic index: tendency to chat when killing an opponent (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_KILL: usize = 28;
/// Characteristic index: tendency to chat upon dying (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_DEATH: usize = 29;
/// Characteristic index: tendency to chat on enemy suicide (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_ENEMYSUICIDE: usize = 30;
/// Characteristic index: tendency to chat when hit while talking (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_HITTALKING: usize = 31;
/// Characteristic index: tendency to chat when hit without dying (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_HITNODEATH: usize = 32;
/// Characteristic index: tendency to chat when hitting an enemy without killing (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_HITNOKILL: usize = 33;
/// Characteristic index: tendency to chat randomly (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_RANDOM: usize = 34;
/// Characteristic index: tendency to reply to chats (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_REPLY: usize = 35;
/// Characteristic index: tendency to crouch (`float [0, 1]`).
pub const CHARACTERISTIC_CROUCHER: usize = 36;
/// Characteristic index: tendency to jump (`float [0, 1]`).
pub const CHARACTERISTIC_JUMPER: usize = 37;
/// Characteristic index: tendency to rocket/weapon-jump (`float [0, 1]`).
pub const CHARACTERISTIC_WEAPONJUMPING: usize = 38;
/// Characteristic index: tendency to use the grapple hook (`float [0, 1]`).
pub const CHARACTERISTIC_GRAPPLE_USER: usize = 39;
/// Characteristic index: item weight script path (`string`).
pub const CHARACTERISTIC_ITEMWEIGHTS: usize = 40;
/// Characteristic index: aggression level (`float [0, 1]`).
pub const CHARACTERISTIC_AGGRESSION: usize = 41;
/// Characteristic index: self-preservation tendency (`float [0, 1]`).
pub const CHARACTERISTIC_SELFPRESERVATION: usize = 42;
/// Characteristic index: vengefulness tendency (`float [0, 1]`).
pub const CHARACTERISTIC_VENGEFULNESS: usize = 43;
/// Characteristic index: camping tendency (`float [0, 1]`).
pub const CHARACTERISTIC_CAMPER: usize = 44;
/// Characteristic index: tendency to target easy frags (`float [0, 1]`).
pub const CHARACTERISTIC_EASY_FRAGGER: usize = 45;
/// Characteristic index: alertness / view distance (`float [0, 1]`).
pub const CHARACTERISTIC_ALERTNESS: usize = 46;
/// Characteristic index: weapon fire throttle (`float [0, 1]`).
pub const CHARACTERISTIC_FIRETHROTTLE: usize = 47;
/// Characteristic index: walking tendency (`float [0, 1]`).
pub const CHARACTERISTIC_WALKER: usize = 48;

/// Tolerance used by `BotFindCachedCharacter` when matching cached skills.
const CACHED_SKILL_EPSILON: f32 = 0.01;

/// Runtime type tag of a [`CharacteristicValue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CharacteristicType {
    /// Uninitialized slot (`0`).
    Empty,
    /// Floating-point characteristic ([`CT_FLOAT`]).
    Float,
    /// Integer characteristic ([`CT_INTEGER`]).
    Integer,
    /// String characteristic ([`CT_STRING`]).
    String,
}

impl CharacteristicType {
    /// Return the integer `CT_*` code (`0` for [`Self::Empty`]).
    pub const fn code(self) -> i32 {
        match self {
            Self::Empty => 0,
            Self::Float => CT_FLOAT,
            Self::Integer => CT_INTEGER,
            Self::String => CT_STRING,
        }
    }

    /// Convert a `CT_*` integer code into a [`CharacteristicType`].
    pub const fn from_code(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Empty),
            CT_FLOAT => Some(Self::Float),
            CT_INTEGER => Some(Self::Integer),
            CT_STRING => Some(Self::String),
            _ => None,
        }
    }

    /// Human-readable type name for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Float => "float",
            Self::Integer => "integer",
            Self::String => "string",
        }
    }
}

impl fmt::Display for CharacteristicType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned by bot character loading, parsing, and lookup operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CharError {
    /// Handle is outside `1..=MAX_CLIENTS` or refers to an unallocated/freed slot.
    InvalidHandle,
    /// Error while preprocessing, parsing, or resolving a character profile.
    ParseError(String),
    /// Requested character file or `#include` dependency could not be found.
    FileNotFound(String),
    /// Characteristic slot holds a value incompatible with the requested type.
    TypeMismatch {
        /// Characteristic index in `0..MAX_CHARACTERISTICS`.
        index: usize,
        /// Expected characteristic type.
        expected: CharacteristicType,
        /// Actual characteristic type stored at `index`.
        actual: CharacteristicType,
    },
    /// Characteristic index is outside `0..MAX_CHARACTERISTICS`.
    InvalidCharacteristicIndex(usize),
    /// Characteristic slot is in range but has not been initialized.
    UninitializedCharacteristic(usize),
    /// All [`MAX_CLIENTS`] character handle slots are currently allocated.
    NoFreeSlots,
    /// Lower bound exceeded upper bound (`min > max`) or bounds were non-finite.
    InvalidBounds {
        /// Characteristic index being queried.
        index: usize,
    },
}

impl fmt::Display for CharError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHandle => f.write_str("invalid bot character handle"),
            Self::ParseError(msg) => write!(f, "character parse error: {msg}"),
            Self::FileNotFound(path) => write!(f, "character file not found: {path}"),
            Self::TypeMismatch {
                index,
                expected,
                actual,
            } => write!(
                f,
                "characteristic {index} type mismatch: expected {expected}, found {actual}"
            ),
            Self::InvalidCharacteristicIndex(index) => write!(
                f,
                "characteristic index {index} out of range [0, {MAX_CHARACTERISTICS})"
            ),
            Self::UninitializedCharacteristic(index) => {
                write!(f, "characteristic {index} is not initialized")
            }
            Self::NoFreeSlots => {
                write!(f, "no free bot character slots (max {MAX_CLIENTS})")
            }
            Self::InvalidBounds { index } => {
                write!(f, "cannot bound characteristic {index}: min > max")
            }
        }
    }
}

impl std::error::Error for CharError {}

impl From<PrecompError> for CharError {
    fn from(err: PrecompError) -> Self {
        if err.message.contains("not found") {
            Self::FileNotFound(err.to_string())
        } else {
            Self::ParseError(err.to_string())
        }
    }
}

/// Typed value stored in a single bot characteristic slot (`bot_characteristic_t`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CharacteristicValue {
    /// Uninitialized characteristic slot.
    #[default]
    Empty,
    /// Floating-point characteristic (`CT_FLOAT`).
    Float(f32),
    /// Integer characteristic (`CT_INTEGER`).
    Integer(i32),
    /// String characteristic (`CT_STRING`).
    String(String),
}

impl CharacteristicValue {
    /// Return the [`CharacteristicType`] tag of this value.
    pub const fn kind(&self) -> CharacteristicType {
        match self {
            Self::Empty => CharacteristicType::Empty,
            Self::Float(_) => CharacteristicType::Float,
            Self::Integer(_) => CharacteristicType::Integer,
            Self::String(_) => CharacteristicType::String,
        }
    }

    /// Return the integer `CT_*` code (`0` when [`Self::Empty`]).
    pub const fn type_code(&self) -> i32 {
        self.kind().code()
    }

    /// Return whether this slot is uninitialized ([`Self::Empty`]).
    pub const fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }
}

/// 1-based handle identifying an active character slot in [`BotCharAi`]
/// (`1..=MAX_CLIENTS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CharHandle(pub usize);

impl CharHandle {
    /// Return whether this handle's numeric index lies in `1..=MAX_CLIENTS`.
    pub const fn is_valid_range(self) -> bool {
        self.0 >= 1 && self.0 <= MAX_CLIENTS
    }

    /// Underlying 1-based slot index.
    pub const fn index(self) -> usize {
        self.0
    }
}

/// Skill selection mode for [`bot_load_character_from_file`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillQuery {
    /// Load a specific integer skill block (e.g., `1`, `4`, or `5`).
    Exact(i32),
    /// Load the first available skill block in the file (`skill < 0` in C).
    Any,
}

/// Controls whether [`BotCharAi`] reuses previously loaded character handles
/// matching `(filename, skill)` (`bot_reloadcharacters` in `be_ai_char.c`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CharacterCachePolicy {
    /// Reuse an existing handle when filename matches and skill is within `0.01`.
    #[default]
    ReuseCached,
    /// Always reload from source and allocate a fresh handle slot.
    ReloadAlways,
}

/// Loaded bot character profile (`bot_character_t` in `be_ai_char.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotCharacter {
    /// Logical path of the character source file (e.g., `"bots/sarge_c.c"`).
    pub filename: String,
    /// Effective skill level (typically in `[1.0, 5.0]`).
    pub skill: f32,
    /// Fixed-size array of [`MAX_CHARACTERISTICS`] typed characteristic slots.
    pub characteristics: [CharacteristicValue; MAX_CHARACTERISTICS],
}

impl BotCharacter {
    /// Create an empty character profile with all [`MAX_CHARACTERISTICS`] slots
    /// initialized to [`CharacteristicValue::Empty`].
    pub fn new(filename: impl Into<String>, skill: f32) -> Self {
        Self {
            filename: filename.into(),
            skill,
            characteristics: empty_characteristics(),
        }
    }

    /// Fill any [`CharacteristicValue::Empty`] slots from `default_character`
    /// (`BotDefaultCharacteristics`).
    pub fn apply_defaults(&mut self, default_character: &Self) {
        bot_default_characteristics(self, default_character);
    }

    /// Validate that `index < MAX_CHARACTERISTICS` and that the slot is
    /// initialized (`CheckCharacteristicIndex`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidCharacteristicIndex`] if `index >= MAX_CHARACTERISTICS`,
    /// or [`CharError::UninitializedCharacteristic`] if the slot is [`CharacteristicValue::Empty`].
    pub fn check_characteristic_index(&self, index: usize) -> Result<(), CharError> {
        let Some(slot) = self.characteristics.get(index) else {
            return Err(CharError::InvalidCharacteristicIndex(index));
        };
        if slot.is_empty() {
            return Err(CharError::UninitializedCharacteristic(index));
        }
        Ok(())
    }

    /// Query characteristic `index` as an `f32` (`Characteristic_Float`).
    ///
    /// `Integer` slots convert losslessly/rounded to `f32`, matching C.
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`]
    /// if the slot holds a [`CharacteristicValue::String`].
    pub fn characteristic_float(&self, index: usize) -> Result<f32, CharError> {
        self.check_characteristic_index(index)?;
        match &self.characteristics[index] {
            CharacteristicValue::Float(value) => Ok(*value),
            CharacteristicValue::Integer(value) => Ok(i32_to_f32(*value)),
            other => Err(CharError::TypeMismatch {
                index,
                expected: CharacteristicType::Float,
                actual: other.kind(),
            }),
        }
    }

    /// Query characteristic `index` as an `f32` clamped to `[min, max]`
    /// (`Characteristic_BFloat`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidBounds`] if `min > max` or either bound is
    /// `NaN`, or propagates any error from [`Self::characteristic_float`].
    pub fn characteristic_bfloat(
        &self,
        index: usize,
        min: f32,
        max: f32,
    ) -> Result<f32, CharError> {
        if min.is_nan() || max.is_nan() || min > max {
            return Err(CharError::InvalidBounds { index });
        }
        let value = self.characteristic_float(index)?;
        Ok(if value < min {
            min
        } else if value > max {
            max
        } else {
            value
        })
    }

    /// Query characteristic `index` as an `i32` (`Characteristic_Integer`).
    ///
    /// `Float` slots truncate toward zero, matching C `(int)`.
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`]
    /// if the slot holds a [`CharacteristicValue::String`].
    pub fn characteristic_integer(&self, index: usize) -> Result<i32, CharError> {
        self.check_characteristic_index(index)?;
        match &self.characteristics[index] {
            CharacteristicValue::Integer(value) => Ok(*value),
            CharacteristicValue::Float(value) => Ok(f32_to_i32_trunc(*value)),
            other => Err(CharError::TypeMismatch {
                index,
                expected: CharacteristicType::Integer,
                actual: other.kind(),
            }),
        }
    }

    /// Query characteristic `index` as an `i32` clamped to `[min, max]`
    /// (`Characteristic_BInteger`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidBounds`] if `min > max`, or propagates any
    /// error from [`Self::characteristic_integer`].
    pub fn characteristic_binteger(
        &self,
        index: usize,
        min: i32,
        max: i32,
    ) -> Result<i32, CharError> {
        if min > max {
            return Err(CharError::InvalidBounds { index });
        }
        let value = self.characteristic_integer(index)?;
        Ok(value.clamp(min, max))
    }

    /// Query characteristic `index` as a string slice (`Characteristic_String`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`]
    /// if the slot holds a numeric value.
    pub fn characteristic_string(&self, index: usize) -> Result<&str, CharError> {
        self.check_characteristic_index(index)?;
        match &self.characteristics[index] {
            CharacteristicValue::String(text) => Ok(text.as_str()),
            other => Err(CharError::TypeMismatch {
                index,
                expected: CharacteristicType::String,
                actual: other.kind(),
            }),
        }
    }

    /// Format a human-readable dump of all initialized characteristics
    /// (`BotDumpCharacter` in `be_ai_char.c`).
    pub fn dump(&self) -> String {
        use std::fmt::Write as _;

        let mut out = String::new();
        let _ = writeln!(out, "{}", self.filename);
        let _ = writeln!(out, "skill {:.1}", self.skill);
        out.push_str("{\n");
        for (index, value) in self.characteristics.iter().enumerate() {
            match value {
                CharacteristicValue::Empty => {}
                CharacteristicValue::Integer(v) => {
                    let _ = writeln!(out, " {index:4} {v}");
                }
                CharacteristicValue::Float(v) => {
                    let _ = writeln!(out, " {index:4} {v}");
                }
                CharacteristicValue::String(v) => {
                    let _ = writeln!(out, " {index:4} {v}");
                }
            }
        }
        out.push_str("}\n");
        out
    }
}

/// Fill every [`CharacteristicValue::Empty`] slot of `character` from
/// `default_character` (`BotDefaultCharacteristics` in `be_ai_char.c`).
pub fn bot_default_characteristics(character: &mut BotCharacter, default_character: &BotCharacter) {
    for (slot, default_slot) in character
        .characteristics
        .iter_mut()
        .zip(default_character.characteristics.iter())
    {
        if slot.is_empty() && !default_slot.is_empty() {
            *slot = default_slot.clone();
        }
    }
}

/// Linearly interpolate characteristics between `first` and `second` at
/// `desired_skill` (`BotInterpolateCharacters` in `be_ai_char.c`).
///
/// * `Float` and `Integer` pairs are linearly interpolated with
///   `scale = (desired_skill - first.skill) / (second.skill - first.skill)`
///   (`Integer` pairs round to the nearest `i32`; mixed `Float`/`Integer`
///   pairs produce an interpolated `Float`).
/// * `String` values are retained from `first` (the lower/base profile).
/// * When `first.skill == second.skill`, `scale` is `0.0` (avoiding division
///   by zero).
pub fn bot_interpolate_characters(
    first: &BotCharacter,
    second: &BotCharacter,
    desired_skill: f32,
) -> BotCharacter {
    let denom = second.skill - first.skill;
    let scale = if denom == 0.0 {
        0.0
    } else {
        (desired_skill - first.skill) / denom
    };

    let characteristics = std::array::from_fn(|index| {
        interpolate_slot(
            &first.characteristics[index],
            &second.characteristics[index],
            scale,
        )
    });

    BotCharacter {
        filename: first.filename.clone(),
        skill: desired_skill,
        characteristics,
    }
}

fn interpolate_slot(
    first: &CharacteristicValue,
    second: &CharacteristicValue,
    scale: f32,
) -> CharacteristicValue {
    match (first, second) {
        (CharacteristicValue::Float(f1), CharacteristicValue::Float(f2)) => {
            CharacteristicValue::Float(f1 + (f2 - f1) * scale)
        }
        (CharacteristicValue::Integer(i1), CharacteristicValue::Integer(i2)) => {
            let interpolated =
                f64::from(*i1) + (f64::from(*i2) - f64::from(*i1)) * f64::from(scale);
            CharacteristicValue::Integer(f64_to_i32_round(interpolated))
        }
        (CharacteristicValue::Float(f1), CharacteristicValue::Integer(i2)) => {
            let f2 = i32_to_f32(*i2);
            CharacteristicValue::Float(f1 + (f2 - f1) * scale)
        }
        (CharacteristicValue::Integer(i1), CharacteristicValue::Float(f2)) => {
            let f1 = i32_to_f32(*i1);
            CharacteristicValue::Float(f1 + (f2 - f1) * scale)
        }
        (CharacteristicValue::Float(f1), _) => CharacteristicValue::Float(*f1),
        (CharacteristicValue::Integer(i1), _) => CharacteristicValue::Integer(*i1),
        (CharacteristicValue::String(s1), _) => CharacteristicValue::String(s1.clone()),
        (CharacteristicValue::Empty, _) => CharacteristicValue::Empty,
    }
}

/// Parse one character profile from `charfile` using an already-configured
/// [`Precompiler`] (`BotLoadCharacterFromFile` in `be_ai_char.c`).
///
/// Supports both top-level `skill <N> { ... }` blocks (stock Q3A format) and
/// `character "<name>" { ... }` blocks with base entries and/or nested
/// `skill <N> { ... }` blocks, as well as `#include "chars.h"` and
/// `#include "bots/default_c.c"` overrides.
///
/// # Errors
///
/// Returns [`CharError::FileNotFound`] if `charfile` or an included file cannot
/// be opened, or [`CharError::ParseError`] if preprocessing fails, the syntax
/// is invalid, or no matching skill block exists.
pub fn bot_load_character_from_file(
    pc: &mut Precompiler,
    charfile: &str,
    skill: SkillQuery,
) -> Result<BotCharacter, CharError> {
    let parsed = parse_file_from_precompiler(pc, charfile)?;
    select_skill_from_parsed(&parsed, charfile, skill).ok_or_else(|| match skill {
        SkillQuery::Exact(n) => {
            CharError::ParseError(format!("couldn't find skill {n} in {charfile}"))
        }
        SkillQuery::Any => {
            CharError::ParseError(format!("couldn't load any skill from {charfile}"))
        }
    })
}

/// Load a single integer skill level for `charfile` with Q3A inheritance from
/// [`DEFAULT_CHARACTER`] (`BotLoadCharacterSkill` in `be_ai_char.c`).
///
/// Inheritance precedence for each characteristic slot:
/// 1. Explicit entry in `charfile` at the requested skill (including overrides
///    after `#include`d files and enclosing `character` base entries).
/// 2. Matching skill entry from [`DEFAULT_CHARACTER`] (`bots/default_c.c`).
/// 3. Nearest lower skill `< N` in `charfile` if a slot is still empty.
///
/// # Errors
///
/// Returns [`CharError::FileNotFound`] if `charfile` cannot be opened, or
/// [`CharError::ParseError`] if preprocessing or character syntax fails.
pub fn bot_load_character_skill(
    pc: &mut Precompiler,
    charfile: &str,
    skill: f32,
) -> Result<BotCharacter, CharError> {
    let int_skill = f32_to_i32_trunc(skill + 0.5);
    let parsed_char = parse_file_from_precompiler(pc, charfile)?;

    let default_parsed = if is_default_character(charfile) {
        None
    } else {
        match parse_file_from_precompiler(pc, DEFAULT_CHARACTER) {
            Ok(parsed) => Some(parsed),
            Err(CharError::FileNotFound(_)) => None,
            Err(err) => return Err(err),
        }
    };

    let mut ch =
        resolve_skill_with_fallback(&parsed_char, default_parsed.as_ref(), charfile, int_skill)?;

    if let Some(default_file) = default_parsed.as_ref()
        && let Some(default_ch) = select_skill_from_parsed(
            default_file,
            DEFAULT_CHARACTER,
            SkillQuery::Exact(int_skill),
        )
        .or_else(|| select_skill_from_parsed(default_file, DEFAULT_CHARACTER, SkillQuery::Any))
    {
        bot_default_characteristics(&mut ch, &default_ch);
    }

    // Fill any slots still uninitialized (e.g., when no `default_c.c` is present
    // or for custom indices above 48) from the nearest lower skill in `charfile`.
    apply_lower_skill_defaults(&mut ch, &parsed_char, int_skill);

    Ok(ch)
}

/// Load a bot character at arbitrary `skill` (clamped to `[1.0, 5.0]`) using an
/// already-configured [`Precompiler`] (`BotLoadCharacter` in `be_ai_char.c`).
///
/// Skills `1.0`, `4.0`, and `5.0` load directly via [`bot_load_character_skill`];
/// intermediate skills linearly interpolate between `(1.0, 4.0)` or `(4.0, 5.0)`
/// via [`bot_interpolate_characters`].
///
/// # Errors
///
/// Returns [`CharError::FileNotFound`] if `charfile` or an included file cannot
/// be opened, or [`CharError::ParseError`] if preprocessing or parsing fails.
pub fn bot_load_character(
    pc: &mut Precompiler,
    charfile: &str,
    skill: f32,
) -> Result<BotCharacter, CharError> {
    let clamped = clamp_skill(skill);
    if is_exact_anchor_skill(clamped) {
        return bot_load_character_skill(pc, charfile, clamped);
    }

    let (low, high) = if clamped < 4.0 {
        (1.0_f32, 4.0_f32)
    } else {
        (4.0_f32, 5.0_f32)
    };
    let first = bot_load_character_skill(pc, charfile, low)?;
    let second = match bot_load_character_skill(pc, charfile, high) {
        Ok(ch) => ch,
        Err(CharError::FileNotFound(_)) => return Ok(first),
        Err(err) => return Err(err),
    };
    Ok(bot_interpolate_characters(&first, &second, clamped))
}

/// Convenience helper loading a [`BotCharacter`] directly from a [`PakSet`].
///
/// # Errors
///
/// Returns [`CharError`] if `charfile` is missing or invalid.
pub fn load_character_from_pakset(
    charfile: &str,
    skill: f32,
    paks: &PakSet,
) -> Result<BotCharacter, CharError> {
    let mut loader = |path: &str| paks.read_file(path).ok().flatten();
    load_character_with_loader(charfile, skill, &mut loader)
}

/// Convenience helper loading a [`BotCharacter`] using a virtual file `loader`.
///
/// The `loader` callback may borrow local state (no `'static` bound required).
///
/// # Errors
///
/// Returns [`CharError`] if `charfile` is missing or invalid.
pub fn load_character_with_loader<F>(
    charfile: &str,
    skill: f32,
    mut loader: F,
) -> Result<BotCharacter, CharError>
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let mut pc = build_precompiler_for_loader(&[charfile, DEFAULT_CHARACTER], &mut loader);
    bot_load_character(&mut pc, charfile, skill)
}

/// Convenience helper loading a standalone [`BotCharacter`] from an in-memory
/// string (without external `#include` files or `bots/default_c.c`).
///
/// # Errors
///
/// Returns [`CharError`] if preprocessing or parsing fails.
pub fn load_character_from_str(
    charfile: &str,
    skill: f32,
    source: &str,
) -> Result<BotCharacter, CharError> {
    let bytes = source.as_bytes().to_vec();
    let target = canonical_char_path(charfile);
    load_character_with_loader(charfile, skill, move |path| {
        (canonical_char_path(path) == target).then(|| bytes.clone())
    })
}

/// Runtime bot character manager replacing the file-scope `botcharacters` table
/// in `code/botlib/be_ai_char.c`.
///
/// Owns up to [`MAX_CLIENTS`] loaded [`BotCharacter`] profiles indexed by
/// 1-based [`CharHandle`] values (`1..=MAX_CLIENTS`).
#[derive(Clone, Debug)]
pub struct BotCharAi {
    characters: Vec<Option<BotCharacter>>,
    cache_policy: CharacterCachePolicy,
}

impl Default for BotCharAi {
    fn default() -> Self {
        Self::new()
    }
}

impl BotCharAi {
    /// Create a new character manager with [`MAX_CLIENTS`] free handle slots
    /// and [`CharacterCachePolicy::ReuseCached`].
    pub fn new() -> Self {
        Self::with_cache_policy(CharacterCachePolicy::ReuseCached)
    }

    /// Create a new character manager with an explicit [`CharacterCachePolicy`].
    pub fn with_cache_policy(cache_policy: CharacterCachePolicy) -> Self {
        let mut characters = Vec::with_capacity(MAX_CLIENTS + 1);
        characters.resize_with(MAX_CLIENTS + 1, || None);
        Self {
            characters,
            cache_policy,
        }
    }

    /// Current character caching policy.
    pub const fn cache_policy(&self) -> CharacterCachePolicy {
        self.cache_policy
    }

    /// Update the character caching policy.
    pub fn set_cache_policy(&mut self, policy: CharacterCachePolicy) {
        self.cache_policy = policy;
    }

    /// Number of currently allocated character handles (`0..=MAX_CLIENTS`).
    pub fn active_count(&self) -> usize {
        self.characters
            .iter()
            .skip(1)
            .filter(|slot| slot.is_some())
            .count()
    }

    /// Borrow the [`BotCharacter`] stored at `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`] if `handle` is outside
    /// `1..=MAX_CLIENTS` or refers to an unallocated/freed slot.
    pub fn character(&self, handle: CharHandle) -> Result<&BotCharacter, CharError> {
        let slot = validate_handle_slot(handle)?;
        self.characters
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or(CharError::InvalidHandle)
    }

    /// Search active character slots for a cached profile matching `file` and
    /// `skill` (`BotFindCachedCharacter` in `be_ai_char.c`).
    ///
    /// A negative `skill` matches any cached skill level for `file`; otherwise
    /// `skill` must match within `0.01`.
    pub fn find_cached_character(&self, file: &str, skill: f32) -> Option<CharHandle> {
        let target = canonical_char_path(file);
        for slot in 1..=MAX_CLIENTS {
            let Some(ch) = self.characters.get(slot).and_then(Option::as_ref) else {
                continue;
            };
            if canonical_char_path(&ch.filename) == target
                && (skill < 0.0 || (ch.skill - skill).abs() < CACHED_SKILL_EPSILON)
            {
                return Some(CharHandle(slot));
            }
        }
        None
    }

    /// Load a bot character from `paks` at `skill` (clamped to `[1.0, 5.0]`)
    /// and store it in a free handle slot (`BotLoadCharacter`).
    ///
    /// When [`CharacterCachePolicy::ReuseCached`] is active, returns the
    /// existing handle if `(file, clamped_skill)` is already loaded.
    ///
    /// # Errors
    ///
    /// Returns [`CharError::NoFreeSlots`] if all [`MAX_CLIENTS`] slots are
    /// occupied, [`CharError::FileNotFound`] if `file` or an `#include` cannot
    /// be found, or [`CharError::ParseError`] if parsing fails.
    pub fn load_character(
        &mut self,
        file: &str,
        skill: f32,
        paks: &PakSet,
    ) -> Result<CharHandle, CharError> {
        let mut loader = |path: &str| paks.read_file(path).ok().flatten();
        self.load_character_with_loader(file, skill, &mut loader)
    }

    /// Load a bot character using a virtual file `loader` callback (useful for
    /// unit tests and synthetic character profiles).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::NoFreeSlots`], [`CharError::FileNotFound`], or
    /// [`CharError::ParseError`].
    pub fn load_character_with_loader<F>(
        &mut self,
        file: &str,
        skill: f32,
        mut loader: F,
    ) -> Result<CharHandle, CharError>
    where
        F: FnMut(&str) -> Option<Vec<u8>>,
    {
        let clamped = clamp_skill(skill);
        if self.cache_policy == CharacterCachePolicy::ReuseCached
            && let Some(cached) = self.find_cached_character(file, clamped)
        {
            return Ok(cached);
        }
        let slot = self.find_free_slot()?;
        let mut pc = build_precompiler_for_loader(&[file, DEFAULT_CHARACTER], &mut loader);
        let character = bot_load_character(&mut pc, file, clamped)?;
        self.characters[slot] = Some(character);
        Ok(CharHandle(slot))
    }

    /// Load a bot character using an already-configured [`Precompiler`].
    ///
    /// # Errors
    ///
    /// Returns [`CharError::NoFreeSlots`], [`CharError::FileNotFound`], or
    /// [`CharError::ParseError`].
    pub fn load_character_with_precompiler(
        &mut self,
        file: &str,
        skill: f32,
        pc: &mut Precompiler,
    ) -> Result<CharHandle, CharError> {
        let clamped = clamp_skill(skill);
        if self.cache_policy == CharacterCachePolicy::ReuseCached
            && let Some(cached) = self.find_cached_character(file, clamped)
        {
            return Ok(cached);
        }
        let slot = self.find_free_slot()?;
        let character = bot_load_character(pc, file, clamped)?;
        self.characters[slot] = Some(character);
        Ok(CharHandle(slot))
    }

    /// Interpolate two already-loaded character handles into a newly allocated
    /// handle slot (`BotInterpolateCharacters`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`] if either handle is invalid, or
    /// [`CharError::NoFreeSlots`] if no free slot remains.
    pub fn interpolate_handles(
        &mut self,
        first: CharHandle,
        second: CharHandle,
        desired_skill: f32,
    ) -> Result<CharHandle, CharError> {
        let ch1 = self.character(first)?;
        let ch2 = self.character(second)?;
        let interpolated = bot_interpolate_characters(ch1, ch2, desired_skill);
        let slot = self.find_free_slot()?;
        self.characters[slot] = Some(interpolated);
        Ok(CharHandle(slot))
    }

    /// Free the character profile allocated at `handle` (`BotFreeCharacter` /
    /// `BotFreeCharacter2`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`] if `handle` is outside
    /// `1..=MAX_CLIENTS` or is already free.
    pub fn free_character(&mut self, handle: CharHandle) -> Result<(), CharError> {
        let slot = validate_handle_slot(handle)?;
        if self.characters[slot].is_none() {
            return Err(CharError::InvalidHandle);
        }
        self.characters[slot] = None;
        Ok(())
    }

    /// Free every loaded character profile (`BotShutdownCharacters`).
    pub fn shutdown_characters(&mut self) {
        self.characters.fill(None);
    }

    /// Verify that `handle` is valid and characteristic `index` is in range and
    /// initialized (`CheckCharacteristicIndex`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`],
    /// [`CharError::InvalidCharacteristicIndex`], or
    /// [`CharError::UninitializedCharacteristic`].
    pub fn check_characteristic_index(
        &self,
        handle: CharHandle,
        index: usize,
    ) -> Result<(), CharError> {
        self.character(handle)?.check_characteristic_index(index)
    }

    /// Read characteristic `index` as an `f32` (`Characteristic_Float`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`],
    /// [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`].
    pub fn characteristic_float(&self, handle: CharHandle, index: usize) -> Result<f32, CharError> {
        self.character(handle)?.characteristic_float(index)
    }

    /// Read characteristic `index` as an `f32` clamped to `[min, max]`
    /// (`Characteristic_BFloat`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`], [`CharError::InvalidBounds`],
    /// [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`].
    pub fn characteristic_bfloat(
        &self,
        handle: CharHandle,
        index: usize,
        min: f32,
        max: f32,
    ) -> Result<f32, CharError> {
        self.character(handle)?
            .characteristic_bfloat(index, min, max)
    }

    /// Read characteristic `index` as an `i32` (`Characteristic_Integer`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`],
    /// [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`].
    pub fn characteristic_integer(
        &self,
        handle: CharHandle,
        index: usize,
    ) -> Result<i32, CharError> {
        self.character(handle)?.characteristic_integer(index)
    }

    /// Read characteristic `index` as an `i32` clamped to `[min, max]`
    /// (`Characteristic_BInteger`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`], [`CharError::InvalidBounds`],
    /// [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`].
    pub fn characteristic_binteger(
        &self,
        handle: CharHandle,
        index: usize,
        min: i32,
        max: i32,
    ) -> Result<i32, CharError> {
        self.character(handle)?
            .characteristic_binteger(index, min, max)
    }

    /// Read characteristic `index` as a string slice (`Characteristic_String`).
    ///
    /// # Errors
    ///
    /// Returns [`CharError::InvalidHandle`],
    /// [`CharError::InvalidCharacteristicIndex`],
    /// [`CharError::UninitializedCharacteristic`], or [`CharError::TypeMismatch`].
    pub fn characteristic_string(
        &self,
        handle: CharHandle,
        index: usize,
    ) -> Result<&str, CharError> {
        self.character(handle)?.characteristic_string(index)
    }

    fn find_free_slot(&self) -> Result<usize, CharError> {
        (1..=MAX_CLIENTS)
            .find(|&slot| self.characters[slot].is_none())
            .ok_or(CharError::NoFreeSlots)
    }
}

// =========================================================================
// Internal parsing, virtual file preloading, and numeric helpers
// =========================================================================

fn empty_characteristics() -> [CharacteristicValue; MAX_CHARACTERISTICS] {
    std::array::from_fn(|_| CharacteristicValue::Empty)
}

fn validate_handle_slot(handle: CharHandle) -> Result<usize, CharError> {
    if handle.is_valid_range() {
        Ok(handle.0)
    } else {
        Err(CharError::InvalidHandle)
    }
}

fn clamp_skill(skill: f32) -> f32 {
    if skill.is_nan() || skill < 1.0 {
        1.0
    } else if skill > 5.0 {
        5.0
    } else {
        skill
    }
}

fn is_exact_anchor_skill(skill: f32) -> bool {
    let bits = skill.to_bits();
    bits == 1.0_f32.to_bits() || bits == 4.0_f32.to_bits() || bits == 5.0_f32.to_bits()
}

fn normalize_qpath(path: &str) -> String {
    let is_abs = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if is_abs { format!("/{joined}") } else { joined }
}

fn canonical_char_path(path: &str) -> String {
    let norm = normalize_qpath(path);
    let stripped = norm.strip_prefix("botfiles/").unwrap_or(&norm);
    stripped.to_ascii_lowercase()
}

fn is_default_character(path: &str) -> bool {
    canonical_char_path(path) == DEFAULT_CHARACTER
}

/// Owned snapshot of files preloaded from a borrowed [`PakSet`] or virtual
/// loader closure so [`Precompiler::set_loader`] receives a `'static` callback
/// without `unsafe` or caller-side `'static` bounds.
#[derive(Debug, Default)]
struct VirtualFileMap {
    exact: HashMap<String, Vec<u8>>,
    lower: HashMap<String, Vec<u8>>,
}

impl VirtualFileMap {
    fn insert(&mut self, normalized_path: String, bytes: Vec<u8>) {
        let lower_key = normalized_path.to_ascii_lowercase();
        self.exact.insert(normalized_path, bytes.clone());
        self.lower.insert(lower_key, bytes);
    }

    fn get(&self, path: &str) -> Option<Vec<u8>> {
        let norm = normalize_qpath(path);
        let candidates = lookup_candidates(&norm);
        for cand in &candidates {
            if let Some(bytes) = self.exact.get(cand) {
                return Some(bytes.clone());
            }
        }
        for cand in &candidates {
            if let Some(bytes) = self.lower.get(&cand.to_ascii_lowercase()) {
                return Some(bytes.clone());
            }
        }
        None
    }
}

fn lookup_candidates(norm: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(3);
    out.push(norm.to_string());
    if !norm.starts_with("botfiles/") && !norm.starts_with('/') {
        out.push(format!("{BOTFILES_BASE_FOLDER}/{norm}"));
    }
    if let Some(stripped) = norm.strip_prefix("botfiles/") {
        out.push(stripped.to_string());
    }
    out
}

fn extract_include_targets(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut targets = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_start();
        let Some(after_hash) = line.strip_prefix('#') else {
            continue;
        };
        let after_hash = after_hash.trim_start();
        let Some(after_inc) = after_hash.strip_prefix("include") else {
            continue;
        };
        if after_inc
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            continue;
        }
        let rest = after_inc.trim_start();
        if let Some(quoted) = rest.strip_prefix('"') {
            if let Some(end) = quoted.find('"')
                && end > 0
            {
                targets.push(quoted[..end].to_string());
            }
        } else if let Some(angled) = rest.strip_prefix('<')
            && let Some(end) = angled.find('>')
            && end > 0
        {
            targets.push(angled[..end].to_string());
        }
    }
    targets
}

fn preload_virtual_files<F>(roots: &[&str], loader: &mut F) -> VirtualFileMap
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let mut files = VirtualFileMap::default();
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<(String, Option<String>)> = VecDeque::new();

    for &root in roots {
        queue.push_back((root.to_string(), None));
    }

    while let Some((requested, parent_dir)) = queue.pop_front() {
        let mut candidates = Vec::new();
        let norm_req = normalize_qpath(&requested);
        if let Some(dir) = parent_dir.as_deref()
            && !requested.starts_with('/')
        {
            let rel = normalize_qpath(&format!("{dir}/{requested}"));
            candidates.extend(lookup_candidates(&rel));
        }
        candidates.extend(lookup_candidates(&norm_req));

        for cand in candidates {
            let lower = cand.to_ascii_lowercase();
            if !visited.insert(lower) {
                continue;
            }
            if let Some(bytes) = loader(&cand) {
                let next_parent = Path::new(&cand)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|p| !p.is_empty());
                for include in extract_include_targets(&bytes) {
                    queue.push_back((include, next_parent.clone()));
                }
                files.insert(cand, bytes);
                break;
            }
        }
    }

    files
}

fn build_precompiler_for_loader<F>(roots: &[&str], loader: &mut F) -> Precompiler
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let virtual_files = preload_virtual_files(roots, loader);
    let mut pc = Precompiler::new();
    pc.add_include_path(BOTFILES_BASE_FOLDER);
    pc.set_loader(move |path: &str| virtual_files.get(path));
    pc
}

fn open_botfile_source(pc: &mut Precompiler, filename: &str) -> Result<SourceHandle, CharError> {
    let norm = normalize_qpath(filename);
    for candidate in lookup_candidates(&norm) {
        if let Ok(handle) = pc.load_source_file(&candidate) {
            return Ok(handle);
        }
    }
    Err(CharError::FileNotFound(filename.to_string()))
}

#[derive(Debug)]
struct ParsedCharacterFile {
    base: Option<[CharacteristicValue; MAX_CHARACTERISTICS]>,
    skills: Vec<(i32, [CharacteristicValue; MAX_CHARACTERISTICS])>,
}

impl ParsedCharacterFile {
    fn new() -> Self {
        Self {
            base: None,
            skills: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.base.is_none() && self.skills.is_empty()
    }

    fn merge_skill_override(
        &mut self,
        skill: i32,
        entries: &[CharacteristicValue; MAX_CHARACTERISTICS],
    ) {
        if let Some((_, existing)) = self.skills.iter_mut().find(|(s, _)| *s == skill) {
            overlay_characteristics(existing, entries);
        } else {
            self.skills.push((skill, entries.clone()));
        }
    }
}

fn overlay_characteristics(
    target: &mut [CharacteristicValue; MAX_CHARACTERISTICS],
    overrides: &[CharacteristicValue; MAX_CHARACTERISTICS],
) {
    for (dst, src) in target.iter_mut().zip(overrides.iter()) {
        if !src.is_empty() {
            *dst = src.clone();
        }
    }
}

fn fill_empty_characteristics(
    target: &mut [CharacteristicValue; MAX_CHARACTERISTICS],
    defaults: &[CharacteristicValue; MAX_CHARACTERISTICS],
) {
    for (dst, src) in target.iter_mut().zip(defaults.iter()) {
        if dst.is_empty() && !src.is_empty() {
            *dst = src.clone();
        }
    }
}

fn parse_file_from_precompiler(
    pc: &mut Precompiler,
    charfile: &str,
) -> Result<ParsedCharacterFile, CharError> {
    let handle = open_botfile_source(pc, charfile)?;
    let result = parse_character_handle(pc, handle);
    pc.free_source(handle);
    result
}

fn parse_error(
    pc: &Precompiler,
    handle: SourceHandle,
    line: u32,
    message: impl Into<String>,
) -> CharError {
    let filename = pc
        .source(handle)
        .map_or_default(|source| source.current_filename().to_string());
    let msg = message.into();
    if filename.is_empty() {
        CharError::ParseError(format!("line {line}: {msg}"))
    } else {
        CharError::ParseError(format!("file {filename}, line {line}: {msg}"))
    }
}

fn u64_to_i32(
    pc: &Precompiler,
    handle: SourceHandle,
    value: u64,
    line: u32,
) -> Result<i32, CharError> {
    i32::try_from(value).map_err(|err| {
        parse_error(
            pc,
            handle,
            line,
            format!("integer value {value} out of i32 range: {err}"),
        )
    })
}

fn parse_character_handle(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<ParsedCharacterFile, CharError> {
    let mut parsed = ParsedCharacterFile::new();

    while let Some(token) = pc.read_token(handle)? {
        if token.is_text("skill") {
            let (skill_num, entries) = parse_skill_block(pc, handle)?;
            parsed.merge_skill_override(skill_num, &entries);
        } else if token.is_text("character") {
            parse_character_block(pc, handle, &mut parsed)?;
        } else {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown definition {}", token.string),
            ));
        }
    }

    if parsed.is_empty() {
        return Err(parse_error(
            pc,
            handle,
            0,
            "character file contains no skill or character definitions",
        ));
    }

    Ok(parsed)
}

fn parse_skill_block(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<(i32, [CharacteristicValue; MAX_CHARACTERISTICS]), CharError> {
    let skill_token = pc.expect_token_type(handle, TokenType::Number, 0)?;
    let skill_num = u64_to_i32(pc, handle, skill_token.int_value, skill_token.line)?;
    pc.expect_token_string(handle, "{")?;

    let mut entries = empty_characteristics();
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            break;
        }
        parse_characteristic_entry(pc, handle, &token, &mut entries)?;
    }
    Ok((skill_num, entries))
}

fn parse_character_block(
    pc: &mut Precompiler,
    handle: SourceHandle,
    parsed: &mut ParsedCharacterFile,
) -> Result<(), CharError> {
    let _name_token = pc.expect_token_type(handle, TokenType::String, 0)?;
    pc.expect_token_string(handle, "{")?;

    let mut local_base = empty_characteristics();
    let mut has_local_base = false;
    let mut local_skills: Vec<(i32, [CharacteristicValue; MAX_CHARACTERISTICS])> = Vec::new();

    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            break;
        }
        if token.is_text("skill") {
            let (skill_num, entries) = parse_skill_block(pc, handle)?;
            if let Some((_, existing)) = local_skills.iter_mut().find(|(s, _)| *s == skill_num) {
                overlay_characteristics(existing, &entries);
            } else {
                local_skills.push((skill_num, entries));
            }
        } else {
            parse_characteristic_entry(pc, handle, &token, &mut local_base)?;
            has_local_base = true;
        }
    }

    if !local_skills.is_empty() {
        for (skill_num, mut entries) in local_skills {
            if has_local_base {
                fill_empty_characteristics(&mut entries, &local_base);
            }
            parsed.merge_skill_override(skill_num, &entries);
        }
    } else if has_local_base {
        for (_, existing) in &mut parsed.skills {
            overlay_characteristics(existing, &local_base);
        }
        if let Some(base) = parsed.base.as_mut() {
            overlay_characteristics(base, &local_base);
        } else {
            parsed.base = Some(local_base);
        }
    }

    Ok(())
}

fn parse_characteristic_entry(
    pc: &mut Precompiler,
    handle: SourceHandle,
    index_token: &crate::precomp::Token,
    entries: &mut [CharacteristicValue; MAX_CHARACTERISTICS],
) -> Result<(), CharError> {
    if index_token.kind != TokenType::Number || (index_token.subtype & TT_INTEGER) == 0 {
        return Err(parse_error(
            pc,
            handle,
            index_token.line,
            format!("expected integer index, found {}", index_token.string),
        ));
    }
    let index = usize::try_from(index_token.int_value).map_err(|err| {
        parse_error(
            pc,
            handle,
            index_token.line,
            format!("characteristic index out of range [0, {MAX_CHARACTERISTICS}): {err}"),
        )
    })?;
    if index >= MAX_CHARACTERISTICS {
        return Err(parse_error(
            pc,
            handle,
            index_token.line,
            format!("characteristic index {index} out of range [0, {MAX_CHARACTERISTICS})"),
        ));
    }
    if !entries[index].is_empty() {
        return Err(parse_error(
            pc,
            handle,
            index_token.line,
            format!("characteristic {index} already initialized"),
        ));
    }

    let value = parse_characteristic_value(pc, handle)?;
    entries[index] = value;
    Ok(())
}

/// Sign prefix parsed before a numeric characteristic value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NumericSign {
    Positive,
    Negative,
}

fn parse_characteristic_value(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<CharacteristicValue, CharError> {
    let mut token = pc.expect_any_token(handle)?;
    let mut sign = NumericSign::Positive;
    if token.kind == TokenType::Punctuation && token.is_text("-") {
        sign = NumericSign::Negative;
        token = pc.expect_any_token(handle)?;
    }

    match token.kind {
        TokenType::Number => {
            if (token.subtype & TT_FLOAT) != 0 {
                let value = match sign {
                    NumericSign::Positive => token.float_value,
                    NumericSign::Negative => -token.float_value,
                };
                Ok(CharacteristicValue::Float(value))
            } else {
                let value = match sign {
                    NumericSign::Positive => u64_to_i32(pc, handle, token.int_value, token.line)?,
                    NumericSign::Negative => {
                        if token.int_value == 2_147_483_648 {
                            i32::MIN
                        } else {
                            let mag = u64_to_i32(pc, handle, token.int_value, token.line)?;
                            -mag
                        }
                    }
                };
                Ok(CharacteristicValue::Integer(value))
            }
        }
        TokenType::String if sign == NumericSign::Positive => {
            Ok(CharacteristicValue::String(token.strip_double_quotes()))
        }
        TokenType::String | TokenType::Literal | TokenType::Name | TokenType::Punctuation => {
            Err(parse_error(
                pc,
                handle,
                token.line,
                format!("expected integer, float or string, found {}", token.string),
            ))
        }
    }
}

fn select_skill_from_parsed(
    parsed: &ParsedCharacterFile,
    charfile: &str,
    query: SkillQuery,
) -> Option<BotCharacter> {
    match query {
        SkillQuery::Exact(target) => {
            if let Some((sk, entries)) = parsed.skills.iter().find(|(s, _)| *s == target) {
                let mut characteristics = entries.clone();
                if let Some(base) = parsed.base.as_ref() {
                    fill_empty_characteristics(&mut characteristics, base);
                }
                return Some(BotCharacter {
                    filename: charfile.to_string(),
                    skill: i32_to_f32(*sk),
                    characteristics,
                });
            }
            if parsed.skills.is_empty()
                && let Some(base) = parsed.base.as_ref()
            {
                return Some(BotCharacter {
                    filename: charfile.to_string(),
                    skill: i32_to_f32(target),
                    characteristics: base.clone(),
                });
            }
            None
        }
        SkillQuery::Any => {
            if let Some((sk, entries)) = parsed.skills.first() {
                let mut characteristics = entries.clone();
                if let Some(base) = parsed.base.as_ref() {
                    fill_empty_characteristics(&mut characteristics, base);
                }
                return Some(BotCharacter {
                    filename: charfile.to_string(),
                    skill: i32_to_f32(*sk),
                    characteristics,
                });
            }
            parsed.base.as_ref().map(|base| BotCharacter {
                filename: charfile.to_string(),
                skill: 1.0,
                characteristics: base.clone(),
            })
        }
    }
}

fn resolve_skill_with_fallback(
    parsed_char: &ParsedCharacterFile,
    default_parsed: Option<&ParsedCharacterFile>,
    charfile: &str,
    int_skill: i32,
) -> Result<BotCharacter, CharError> {
    // Exact Q3A fallback sequence from `BotLoadCachedCharacter`:
    // 1. Requested skill in `charfile`
    if let Some(ch) = select_skill_from_parsed(parsed_char, charfile, SkillQuery::Exact(int_skill))
    {
        return Ok(ch);
    }
    // 2. Requested skill in `DEFAULT_CHARACTER`
    if let Some(default_file) = default_parsed
        && let Some(mut ch) = select_skill_from_parsed(
            default_file,
            DEFAULT_CHARACTER,
            SkillQuery::Exact(int_skill),
        )
    {
        ch.filename = charfile.to_string();
        return Ok(ch);
    }
    // 3. Any skill in `charfile`
    if let Some(ch) = select_skill_from_parsed(parsed_char, charfile, SkillQuery::Any) {
        return Ok(ch);
    }
    // 4. Any skill in `DEFAULT_CHARACTER`
    if let Some(default_file) = default_parsed
        && let Some(mut ch) =
            select_skill_from_parsed(default_file, DEFAULT_CHARACTER, SkillQuery::Any)
    {
        ch.filename = charfile.to_string();
        return Ok(ch);
    }

    Err(CharError::ParseError(format!(
        "couldn't load skill {int_skill} from {charfile}"
    )))
}

fn apply_lower_skill_defaults(
    ch: &mut BotCharacter,
    parsed_char: &ParsedCharacterFile,
    target_skill: i32,
) {
    let mut lower: Vec<(i32, &[CharacteristicValue; MAX_CHARACTERISTICS])> = parsed_char
        .skills
        .iter()
        .filter(|(sk, _)| *sk < target_skill)
        .map(|(sk, slots)| (*sk, slots))
        .collect();
    lower.sort_by_key(|(sk, _)| std::cmp::Reverse(*sk));
    for (_, slots) in lower {
        fill_empty_characteristics(&mut ch.characteristics, slots);
    }
}

/// Convert `i32` to IEEE-754 `f32` (round-to-nearest-even) without `as` casts.
fn i32_to_f32(value: i32) -> f32 {
    if value == 0 {
        return 0.0;
    }
    let sign_bit = if value < 0 { 1_u32 << 31 } else { 0 };
    let mag = value.unsigned_abs();
    let msb = mag.ilog2();
    let exp = 127 + msb;
    if msb <= 23 {
        let mantissa = (mag << (23 - msb)) & 0x007F_FFFF;
        return f32::from_bits(sign_bit | (exp << 23) | mantissa);
    }
    let shift = msb - 23;
    let shifted = mag >> shift;
    let rem = mag & ((1_u32 << shift) - 1);
    let half = 1_u32 << (shift - 1);
    let round_up = rem > half || (rem == half && (shifted & 1) != 0);
    let rounded = shifted + u32::from(round_up);
    f32::from_bits(sign_bit | (((exp - 1) << 23) + rounded))
}

/// Truncate finite `f32` toward zero to `i32` without `as` casts (saturating on
/// overflow, `0` on non-finite inputs).
fn f32_to_i32_trunc(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let bits = value.to_bits();
    let negative = (bits >> 31) != 0;
    let exp_biased = (bits >> 23) & 0xFF;
    if exp_biased < 127 {
        return 0;
    }
    let exp = exp_biased - 127;
    let significand = (bits & 0x007F_FFFF) | 0x0080_0000;
    if exp >= 31 {
        return if negative { i32::MIN } else { i32::MAX };
    }
    let mag = if exp >= 23 {
        significand << (exp - 23)
    } else {
        significand >> (23 - exp)
    };
    let pos = i32::try_from(mag).unwrap_or(i32::MAX);
    if negative { -pos } else { pos }
}

/// Round finite `f64` to nearest `i32` (ties away from zero) without `as` casts.
fn f64_to_i32_round(value: f64) -> i32 {
    let rounded = value.round();
    if !rounded.is_finite() {
        return 0;
    }
    let bits = rounded.to_bits();
    let negative = (bits >> 63) != 0;
    let exp_biased = (bits >> 52) & 0x7FF;
    if exp_biased < 1023 {
        return 0;
    }
    let exp = exp_biased - 1023;
    if exp >= 31 {
        return if negative { i32::MIN } else { i32::MAX };
    }
    let significand = (bits & 0x000F_FFFF_FFFF_FFFF) | 0x0010_0000_0000_0000;
    let mag = significand >> (52 - exp);
    let pos = i32::try_from(mag).unwrap_or(i32::MAX);
    if negative { -pos } else { pos }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_conversions_handle_boundaries() {
        let trunc_cases: &[(f32, i32)] = &[
            (0.0, 0),
            (-0.0, 0),
            (0.99, 0),
            (-0.99, 0),
            (2.9, 2),
            (-2.9, -2),
            (240.0, 240),
            (-2_147_483_648.0, i32::MIN),
            (2_147_483_648.0, i32::MAX),
            (f32::NAN, 0),
            (f32::INFINITY, 0),
        ];
        for &(input, expected) in trunc_cases {
            assert_eq!(
                f32_to_i32_trunc(input),
                expected,
                "f32_to_i32_trunc({input})"
            );
        }

        let round_cases: &[(f64, i32)] = &[
            (0.0, 0),
            (209.4, 209),
            (209.5, 210),
            (210.0, 210),
            (-1.5, -2),
            (f64::from(i32::MAX), i32::MAX),
            (f64::from(i32::MIN), i32::MIN),
            (f64::NAN, 0),
            (f64::INFINITY, 0),
        ];
        for &(input, expected) in round_cases {
            assert_eq!(
                f64_to_i32_round(input),
                expected,
                "f64_to_i32_round({input})"
            );
        }
    }
}
