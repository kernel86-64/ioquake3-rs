//! Botlib character profile loader and characteristic accessors (`be_ai_char.c`).
//!
//! Ported from `code/botlib/be_ai_char.c` and `code/botlib/be_ai_char.h`:
//!
//! * [`CharacteristicValue`] and [`BotCharacter`] store up to
//!   [`MAX_CHARACTERISTICS`] (80) typed characteristics (`Float`, `Integer`,
//!   `Text`).
//! * [`load_character`] loads Q3A `botfiles/bots/*_c.c` character profiles
//!   through [`crate::precomp::Precompiler`] using a caller-supplied virtual
//!   file loader (working with both `PakSet` archives and in-memory maps).
//! * Mirrors C's skill resolution: skills are clamped to `[1.0, 5.0]`, missing
//!   entries inherit from [`DEFAULT_CHARACTER`] (`bots/default_c.c`) via
//!   [`default_characteristics`], and intermediate skills (`1.0 < skill < 4.0`
//!   or `4.0 < skill < 5.0`) linearly interpolate float characteristics via
//!   [`interpolate_characters`] (`BotInterpolateCharacters`).
//! * [`BotCharacter::characteristic_float`],
//!   [`BotCharacter::characteristic_b_float`],
//!   [`BotCharacter::characteristic_integer`],
//!   [`BotCharacter::characteristic_b_integer`], and
//!   [`BotCharacter::characteristic_string`] provide C-compatible typed and
//!   bounded queries.

use std::fmt;
use std::path::Path;

use crate::precomp::{PrecompError, Precompiler, SourceHandle, TT_FLOAT, TT_INTEGER, TokenType};

/// Maximum number of characteristics per bot profile (`MAX_CHARACTERISTICS`).
pub const MAX_CHARACTERISTICS: usize = 80;
/// Fallback character profile used for missing characteristics (`DEFAULT_CHARACTER`).
pub const DEFAULT_CHARACTER: &str = "bots/default_c.c";
/// Base folder inside Q3A pak archives for bot scripts (`BOTFILESBASEFOLDER`).
pub const BOTFILES_BASE_FOLDER: &str = "botfiles";

/// Characteristic index: character display name (`string`).
pub const CHARACTERISTIC_NAME: usize = 0;
/// Characteristic index: gender (`"male"`, `"female"`, `"it"`).
pub const CHARACTERISTIC_GENDER: usize = 1;
/// Characteristic index: attack movement skill (`float [0, 1]`).
pub const CHARACTERISTIC_ATTACK_SKILL: usize = 2;
/// Characteristic index: weapon weight file path (`string`).
pub const CHARACTERISTIC_WEAPONWEIGHTS: usize = 3;
/// Characteristic index: view angle factor (`float (0, 1]`).
pub const CHARACTERISTIC_VIEW_FACTOR: usize = 4;
/// Characteristic index: maximum view angle change (`float/int [1, 360]`).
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
/// Characteristic index: base aim skill (`float [0, 1]`).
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
/// Characteristic index: tendency to insult/praise (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_INSULT: usize = 24;
/// Characteristic index: tendency to chat about misc topics (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_MISC: usize = 25;
/// Characteristic index: tendency to chat at start/end of level (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_STARTENDLEVEL: usize = 26;
/// Characteristic index: tendency to chat entering/exiting game (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_ENTEREXITGAME: usize = 27;
/// Characteristic index: tendency to chat on kill (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_KILL: usize = 28;
/// Characteristic index: tendency to chat on death (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_DEATH: usize = 29;
/// Characteristic index: tendency to chat on enemy suicide (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_ENEMYSUICIDE: usize = 30;
/// Characteristic index: tendency to chat when hit while talking (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_HITTALKING: usize = 31;
/// Characteristic index: tendency to chat when hit without dying (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_HITNODEATH: usize = 32;
/// Characteristic index: tendency to chat when hitting without killing (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_HITNOKILL: usize = 33;
/// Characteristic index: tendency to chat randomly (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_RANDOM: usize = 34;
/// Characteristic index: tendency to reply to chat (`float [0, 1]`).
pub const CHARACTERISTIC_CHAT_REPLY: usize = 35;
/// Characteristic index: tendency to crouch (`float [0, 1]`).
pub const CHARACTERISTIC_CROUCHER: usize = 36;
/// Characteristic index: tendency to jump (`float [0, 1]`).
pub const CHARACTERISTIC_JUMPER: usize = 37;
/// Characteristic index: tendency to rocket/weapon-jump (`float [0, 1]`).
pub const CHARACTERISTIC_WEAPONJUMPING: usize = 38;
/// Characteristic index: tendency to use grappling hook (`float [0, 1]`).
pub const CHARACTERISTIC_GRAPPLE_USER: usize = 39;
/// Characteristic index: item weight file path (`string`).
pub const CHARACTERISTIC_ITEMWEIGHTS: usize = 40;
/// Characteristic index: bot aggression (`float [0, 1]`).
pub const CHARACTERISTIC_AGGRESSION: usize = 41;
/// Characteristic index: self-preservation (`float [0, 1]`).
pub const CHARACTERISTIC_SELFPRESERVATION: usize = 42;
/// Characteristic index: vengefulness (`float [0, 1]`).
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

/// Error returned while loading or parsing a bot character profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CharacterError {
    /// Character file could not be opened from the virtual loader or filesystem.
    FileNotFound {
        /// Requested file path.
        filename: String,
        /// Underlying loader or I/O error detail.
        message: String,
    },
    /// No matching `skill` block existed in the file.
    SkillNotFound {
        /// Character file path.
        filename: String,
        /// Requested integer skill, or `None` when any skill was accepted.
        skill: Option<i32>,
    },
    /// Error emitted by [`Precompiler`] during preprocessing or tokenization.
    Precomp(PrecompError),
    /// Syntax or semantic error inside a character definition.
    Parse {
        /// File name where the error occurred.
        filename: String,
        /// 1-based line number where the error occurred.
        line: u32,
        /// Human-readable error message.
        message: String,
    },
}

impl fmt::Display for CharacterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileNotFound { filename, message } => {
                write!(f, "couldn't load {filename}: {message}")
            }
            Self::SkillNotFound {
                filename,
                skill: Some(skill),
            } => write!(f, "couldn't find skill {skill} in {filename}"),
            Self::SkillNotFound {
                filename,
                skill: None,
            } => write!(f, "couldn't load any skill from {filename}"),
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
        }
    }
}

impl std::error::Error for CharacterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Precomp(err) => Some(err),
            Self::FileNotFound { .. } | Self::SkillNotFound { .. } | Self::Parse { .. } => None,
        }
    }
}

impl From<PrecompError> for CharacterError {
    fn from(err: PrecompError) -> Self {
        Self::Precomp(err)
    }
}

/// Typed value of a single bot characteristic (`bot_characteristic_t` in
/// `be_ai_char.c`).
#[derive(Clone, Debug, PartialEq)]
pub enum CharacteristicValue {
    /// Floating-point characteristic (`CT_FLOAT`).
    Float(f32),
    /// Integer characteristic (`CT_INTEGER`).
    Integer(i32),
    /// String characteristic (`CT_STRING`).
    Text(String),
}

/// Loaded bot character profile (`bot_character_t` in `be_ai_char.c`).
#[derive(Clone, Debug, PartialEq)]
pub struct BotCharacter {
    /// Source character file name.
    pub filename: String,
    /// Effective skill level (typically in `[1.0, 5.0]`).
    pub skill: f32,
    /// Table of up to [`MAX_CHARACTERISTICS`] optional characteristic values.
    pub characteristics: Vec<Option<CharacteristicValue>>,
}

impl BotCharacter {
    /// Create an empty character profile with [`MAX_CHARACTERISTICS`] `None` slots.
    pub fn new(filename: impl Into<String>, skill: f32) -> Self {
        Self {
            filename: filename.into(),
            skill,
            characteristics: vec![None; MAX_CHARACTERISTICS],
        }
    }

    /// Fill any missing (`None`) characteristics from `default_char`
    /// (`BotDefaultCharacteristics` in `be_ai_char.c`).
    pub fn apply_defaults(&mut self, default_char: &Self) {
        default_characteristics(self, default_char);
    }

    /// Return characteristic `index` as an `f32` (`Characteristic_Float` in
    /// `be_ai_char.c`).
    ///
    /// Integer characteristics convert to `f32`. Missing, out-of-range, or
    /// string characteristics return `0.0`.
    pub fn characteristic_float(&self, index: usize) -> f32 {
        if index >= MAX_CHARACTERISTICS {
            return 0.0;
        }
        match self.characteristics.get(index).and_then(Option::as_ref) {
            Some(CharacteristicValue::Float(value)) => *value,
            Some(CharacteristicValue::Integer(value)) => i32_to_f32(*value),
            Some(CharacteristicValue::Text(_)) | None => 0.0,
        }
    }

    /// Return characteristic `index` as an `f32` clamped to `[min, max]`
    /// (`Characteristic_BFloat` in `be_ai_char.c`).
    ///
    /// Returns `0.0` when `min > max`.
    pub fn characteristic_b_float(&self, index: usize, min: f32, max: f32) -> f32 {
        if min > max {
            return 0.0;
        }
        let value = self.characteristic_float(index);
        if value < min {
            min
        } else if value > max {
            max
        } else {
            value
        }
    }

    /// Return characteristic `index` as an `i32` (`Characteristic_Integer` in
    /// `be_ai_char.c`).
    ///
    /// Floating-point characteristics truncate toward zero (matching C `(int)`).
    /// Missing, out-of-range, or string characteristics return `0`.
    pub fn characteristic_integer(&self, index: usize) -> i32 {
        if index >= MAX_CHARACTERISTICS {
            return 0;
        }
        match self.characteristics.get(index).and_then(Option::as_ref) {
            Some(CharacteristicValue::Integer(value)) => *value,
            Some(CharacteristicValue::Float(value)) => f32_to_i32_trunc(*value),
            Some(CharacteristicValue::Text(_)) | None => 0,
        }
    }

    /// Return characteristic `index` as an `i32` clamped to `[min, max]`
    /// (`Characteristic_BInteger` in `be_ai_char.c`).
    ///
    /// Returns `0` when `min > max`.
    pub fn characteristic_b_integer(&self, index: usize, min: i32, max: i32) -> i32 {
        if min > max {
            return 0;
        }
        let value = self.characteristic_integer(index);
        if value < min {
            min
        } else if value > max {
            max
        } else {
            value
        }
    }

    /// Return characteristic `index` as a string slice (`Characteristic_String`
    /// in `be_ai_char.c`).
    ///
    /// Returns `None` if `index` is out of range, uninitialized, or holds a
    /// numeric value.
    pub fn characteristic_string(&self, index: usize) -> Option<&str> {
        if index >= MAX_CHARACTERISTICS {
            return None;
        }
        match self.characteristics.get(index).and_then(Option::as_ref) {
            Some(CharacteristicValue::Text(text)) => Some(text.as_str()),
            Some(CharacteristicValue::Float(_) | CharacteristicValue::Integer(_)) | None => None,
        }
    }
}

/// Fill any uninitialized slots of `ch` from `default_ch`
/// (`BotDefaultCharacteristics` in `be_ai_char.c`).
pub fn default_characteristics(ch: &mut BotCharacter, default_ch: &BotCharacter) {
    if ch.characteristics.len() < MAX_CHARACTERISTICS {
        ch.characteristics.resize(MAX_CHARACTERISTICS, None);
    }
    for (slot, default_slot) in ch
        .characteristics
        .iter_mut()
        .zip(default_ch.characteristics.iter())
        .take(MAX_CHARACTERISTICS)
    {
        if slot.is_none()
            && let Some(value) = default_slot
        {
            *slot = Some(value.clone());
        }
    }
}

/// Linearly interpolate float characteristics between `ch1` and `ch2` for
/// `desired_skill` (`BotInterpolateCharacters` in `be_ai_char.c`).
///
/// Mirrors C's exact type rules:
/// * When both `ch1` and `ch2` hold `Float` at index `i`, interpolates
///   `f1 + (f2 - f1) * scale`.
/// * Otherwise, `Integer` and `Text` entries are copied from `ch1`.
/// * If `ch1.skill == ch2.skill`, `scale` is `0.0` (avoiding division by zero).
pub fn interpolate_characters(
    ch1: &BotCharacter,
    ch2: &BotCharacter,
    desired_skill: f32,
) -> BotCharacter {
    let denom = ch2.skill - ch1.skill;
    let scale = if denom == 0.0 {
        0.0
    } else {
        (desired_skill - ch1.skill) / denom
    };

    let mut characteristics = vec![None; MAX_CHARACTERISTICS];
    for (i, slot) in characteristics.iter_mut().enumerate() {
        let v1 = ch1.characteristics.get(i).and_then(Option::as_ref);
        let v2 = ch2.characteristics.get(i).and_then(Option::as_ref);
        *slot = match (v1, v2) {
            (Some(CharacteristicValue::Float(f1)), Some(CharacteristicValue::Float(f2))) => {
                Some(CharacteristicValue::Float(f1 + (f2 - f1) * scale))
            }
            (Some(CharacteristicValue::Integer(n1)), _) => Some(CharacteristicValue::Integer(*n1)),
            (Some(CharacteristicValue::Text(s1)), _) => Some(CharacteristicValue::Text(s1.clone())),
            _ => None,
        };
    }

    BotCharacter {
        filename: ch1.filename.clone(),
        skill: desired_skill,
        characteristics,
    }
}

/// Load a bot character profile at `skill` (clamped to `[1.0, 5.0]`) using
/// [`Precompiler`] and a virtual file `loader` (`BotLoadCharacter` in
/// `be_ai_char.c`).
///
/// Handles `bots/default_c.c` inheritance (`BotDefaultCharacteristics`),
/// skill fallback (`BotLoadCachedCharacter`), and linear skill interpolation
/// between skills 1..4 and 4..5 (`BotInterpolateCharacters`).
///
/// # Errors
///
/// Returns [`CharacterError`] if no matching character/skill can be loaded,
/// preprocessing fails, or the file has invalid character syntax.
pub fn load_character<F>(
    charfile: &str,
    skill: f32,
    loader: F,
) -> Result<BotCharacter, CharacterError>
where
    F: FnMut(&str) -> Option<Vec<u8>> + 'static,
{
    let mut pc = Precompiler::new();
    pc.add_include_path(BOTFILES_BASE_FOLDER);
    pc.set_loader(wrap_botfiles_loader(loader));
    load_character_with_precompiler(&mut pc, charfile, skill)
}

/// Load a bot character profile from an in-memory string (without reading
/// `bots/default_c.c` or touching the filesystem).
///
/// Supports multiple `skill N { ... }` blocks and interpolates between skills
/// 1..4 or 4..5 identically to [`load_character`].
///
/// # Errors
///
/// Returns [`CharacterError`] if preprocessing or parsing fails, or if no
/// skill block is present.
pub fn load_character_from_str(
    charfile: &str,
    skill: f32,
    source: &str,
) -> Result<BotCharacter, CharacterError> {
    let clamped = clamp_skill(skill);
    let mut pc = Precompiler::new();
    if is_exact_anchor_skill(clamped) {
        return load_memory_skill(&mut pc, charfile, source.as_bytes(), clamped);
    }
    let (low, high) = if clamped < 4.0 {
        (1.0_f32, 4.0_f32)
    } else {
        (4.0_f32, 5.0_f32)
    };
    let first = load_memory_skill(&mut pc, charfile, source.as_bytes(), low)?;
    let Ok(second) = load_memory_skill(&mut pc, charfile, source.as_bytes(), high) else {
        return Ok(first);
    };
    Ok(interpolate_characters(&first, &second, clamped))
}

/// Load a bot character profile using an already-configured [`Precompiler`]
/// (`BotLoadCharacter` in `be_ai_char.c`).
///
/// # Errors
///
/// Returns [`CharacterError`] if no matching character/skill can be loaded,
/// preprocessing fails, or the file has invalid character syntax.
pub fn load_character_with_precompiler(
    pc: &mut Precompiler,
    charfile: &str,
    skill: f32,
) -> Result<BotCharacter, CharacterError> {
    let clamped = clamp_skill(skill);
    if is_exact_anchor_skill(clamped) {
        return load_character_skill(pc, charfile, clamped);
    }
    let (low, high) = if clamped < 4.0 {
        (1.0_f32, 4.0_f32)
    } else {
        (4.0_f32, 5.0_f32)
    };
    let first = load_character_skill(pc, charfile, low)?;
    let second = match load_character_skill(pc, charfile, high) {
        Ok(ch) => ch,
        Err(err @ (CharacterError::Parse { .. } | CharacterError::Precomp(_))) => {
            return Err(err);
        }
        Err(CharacterError::FileNotFound { .. } | CharacterError::SkillNotFound { .. }) => {
            return Ok(first);
        }
    };
    Ok(interpolate_characters(&first, &second, clamped))
}

/// Parse one skill block from `charfile` using `pc` (`BotLoadCharacterFromFile`
/// in `be_ai_char.c`).
///
/// When `skill` is `Some(n)`, skips other `skill` blocks until `skill n` is
/// found. When `skill` is `None`, loads the first `skill` block in the file
/// (matching C's `skill < 0`).
///
/// # Errors
///
/// Returns [`CharacterError`] if `charfile` cannot be opened, preprocessing or
/// parsing fails, or the requested skill block is absent.
pub fn load_character_from_file(
    pc: &mut Precompiler,
    charfile: &str,
    skill: Option<i32>,
) -> Result<BotCharacter, CharacterError> {
    let handle = open_botfile_source(pc, charfile)?;
    let result = parse_character_handle(pc, handle, charfile, skill);
    pc.free_source(handle);
    result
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

fn load_memory_skill(
    pc: &mut Precompiler,
    charfile: &str,
    bytes: &[u8],
    skill: f32,
) -> Result<BotCharacter, CharacterError> {
    let int_skill = f32_to_i32_trunc(skill + 0.5);
    let handle = pc.load_source_memory(charfile, bytes)?;
    let exact = parse_character_handle(pc, handle, charfile, Some(int_skill));
    pc.free_source(handle);
    match exact {
        Ok(ch) => Ok(ch),
        Err(CharacterError::SkillNotFound { .. }) => {
            let handle = pc.load_source_memory(charfile, bytes)?;
            let any = parse_character_handle(pc, handle, charfile, None);
            pc.free_source(handle);
            any
        }
        Err(err) => Err(err),
    }
}

fn is_default_character(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let stripped = normalized.strip_prefix("botfiles/").unwrap_or(&normalized);
    stripped == DEFAULT_CHARACTER
}

fn load_cached_character(
    pc: &mut Precompiler,
    charfile: &str,
    skill: f32,
) -> Result<BotCharacter, CharacterError> {
    let int_skill = f32_to_i32_trunc(skill + 0.5);

    let first_err = match load_character_from_file(pc, charfile, Some(int_skill)) {
        Ok(ch) => return Ok(ch),
        Err(err @ (CharacterError::Parse { .. } | CharacterError::Precomp(_))) => {
            return Err(err);
        }
        Err(err) => err,
    };

    if !is_default_character(charfile) {
        match load_character_from_file(pc, DEFAULT_CHARACTER, Some(int_skill)) {
            Ok(ch) => return Ok(ch),
            Err(err @ (CharacterError::Parse { .. } | CharacterError::Precomp(_))) => {
                return Err(err);
            }
            Err(CharacterError::FileNotFound { .. } | CharacterError::SkillNotFound { .. }) => {}
        }
    }

    match load_character_from_file(pc, charfile, None) {
        Ok(ch) => return Ok(ch),
        Err(err @ (CharacterError::Parse { .. } | CharacterError::Precomp(_))) => {
            return Err(err);
        }
        Err(CharacterError::FileNotFound { .. } | CharacterError::SkillNotFound { .. }) => {}
    }

    if !is_default_character(charfile) {
        match load_character_from_file(pc, DEFAULT_CHARACTER, None) {
            Ok(ch) => return Ok(ch),
            Err(err @ (CharacterError::Parse { .. } | CharacterError::Precomp(_))) => {
                return Err(err);
            }
            Err(CharacterError::FileNotFound { .. } | CharacterError::SkillNotFound { .. }) => {}
        }
    }

    Err(first_err)
}

fn load_character_skill(
    pc: &mut Precompiler,
    charfile: &str,
    skill: f32,
) -> Result<BotCharacter, CharacterError> {
    let default_ch = load_cached_character(pc, DEFAULT_CHARACTER, skill).ok();
    let mut ch = load_cached_character(pc, charfile, skill)?;
    if let Some(default_ch) = default_ch {
        default_characteristics(&mut ch, &default_ch);
    }
    Ok(ch)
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

fn open_botfile_source(
    pc: &mut Precompiler,
    filename: &str,
) -> Result<SourceHandle, CharacterError> {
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
            Err(CharacterError::FileNotFound {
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
) -> CharacterError {
    let filename = pc
        .source(handle)
        .map_or_default(|source| source.current_filename().to_string());
    CharacterError::Parse {
        filename,
        line,
        message: message.into(),
    }
}

fn u64_to_i32(
    pc: &Precompiler,
    handle: SourceHandle,
    value: u64,
    line: u32,
) -> Result<i32, CharacterError> {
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
    charfile: &str,
    target_skill: Option<i32>,
) -> Result<BotCharacter, CharacterError> {
    let mut ch = BotCharacter::new(charfile, 0.0);
    let mut found = false;

    while let Some(token) = pc.read_token(handle)? {
        if !token.is_text("skill") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("unknown definition {}", token.string),
            ));
        }

        let skill_token = pc.expect_token_type(handle, TokenType::Number, 0)?;
        let block_skill = u64_to_i32(pc, handle, skill_token.int_value, skill_token.line)?;
        pc.expect_token_string(handle, "{")?;

        if target_skill.is_none() || target_skill == Some(block_skill) {
            found = true;
            ch.skill = i32_to_f32(block_skill);
            parse_skill_body(pc, handle, &mut ch)?;
            break;
        }
        skip_braced_block(pc, handle)?;
    }

    if !found {
        return Err(CharacterError::SkillNotFound {
            filename: charfile.to_string(),
            skill: target_skill,
        });
    }
    Ok(ch)
}

fn parse_skill_body(
    pc: &mut Precompiler,
    handle: SourceHandle,
    ch: &mut BotCharacter,
) -> Result<(), CharacterError> {
    loop {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            return Ok(());
        }
        if token.kind != TokenType::Number || (token.subtype & TT_INTEGER) == 0 {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("expected integer index, found {}", token.string),
            ));
        }
        let index = usize::try_from(token.int_value).map_err(|err| {
            parse_error(
                pc,
                handle,
                token.line,
                format!("characteristic index out of range [0, {MAX_CHARACTERISTICS}): {err}"),
            )
        })?;
        if index >= MAX_CHARACTERISTICS {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("characteristic index {index} out of range [0, {MAX_CHARACTERISTICS})"),
            ));
        }
        if ch.characteristics[index].is_some() {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("characteristic {index} already initialized"),
            ));
        }

        let value_token = pc.expect_any_token(handle)?;
        let value = match value_token.kind {
            TokenType::Number => {
                if (value_token.subtype & TT_FLOAT) != 0 {
                    CharacteristicValue::Float(value_token.float_value)
                } else {
                    let int_val = u64_to_i32(pc, handle, value_token.int_value, value_token.line)?;
                    CharacteristicValue::Integer(int_val)
                }
            }
            TokenType::String => CharacteristicValue::Text(value_token.strip_double_quotes()),
            TokenType::Literal | TokenType::Name | TokenType::Punctuation => {
                return Err(parse_error(
                    pc,
                    handle,
                    value_token.line,
                    format!(
                        "expected integer, float or string, found {}",
                        value_token.string
                    ),
                ));
            }
        };
        ch.characteristics[index] = Some(value);
    }
}

fn skip_braced_block(pc: &mut Precompiler, handle: SourceHandle) -> Result<(), CharacterError> {
    let mut indent: usize = 1;
    while indent > 0 {
        let token = pc.expect_any_token(handle)?;
        if token.is_text("{") {
            indent += 1;
        } else if token.is_text("}") {
            indent -= 1;
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_to_i32_trunc_handles_edges() {
        let cases: &[(f32, i32)] = &[
            (0.0, 0),
            (-0.0, 0),
            (0.99, 0),
            (-0.99, 0),
            (1.0, 1),
            (-1.0, -1),
            (1.9, 1),
            (-1.9, -1),
            (4.5, 4),
            (5.5, 5),
            (180.0, 180),
            (-12345.75, -12345),
            (16_777_216.0, 16_777_216),
            (-2_147_483_648.0, i32::MIN),
            (2_147_483_648.0, i32::MAX),
            (f32::NAN, 0),
            (f32::INFINITY, 0),
            (f32::NEG_INFINITY, 0),
        ];
        for &(input, expected) in cases {
            assert_eq!(
                f32_to_i32_trunc(input),
                expected,
                "f32_to_i32_trunc({input}) mismatch"
            );
        }
    }
}
