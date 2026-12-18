//! Botlib fuzzy weight configuration parser and evaluator (`be_ai_weight.c`).
//!
//! Ported from `code/botlib/be_ai_weight.c` and `code/botlib/be_ai_weight.h`:
//!
//! * [`FuzzySeperator`] (aliased as [`FuzzyNode`]), [`Weight`], and
//!   [`WeightConfig`] model Q3A fuzzy decision trees (`switch` / `case` /
//!   `default` / `return` / `return balance(w, min, max)`).
//! * [`read_weight_config`] parses `.c` weight configurations through
//!   [`crate::precomp::Precompiler`] using a caller-supplied virtual file
//!   loader (compatible with both `PakSet` archives and in-memory maps),
//!   honoring the `botfiles/` base folder convention (`BOTFILESBASEFOLDER`).
//! * [`WeightConfig::fuzzy_weight`] and [`WeightConfig::fuzzy_weight_undecided`]
//!   evaluate weights with C's piecewise-linear interpolation between adjacent
//!   case thresholds and explicit PRNG state via `ioq3_qcommon::q_math::q_random`.
//! * [`WeightConfig::scale_fuzzy_balance_range`], [`WeightConfig::scale_weight`],
//!   [`WeightConfig::evolve_weight_config`], and [`interbreed_weight_configs`]
//!   support balance range scaling and genetic evolution.
//!
//! Known C bugs deliberately corrected in [`interbreed_weight_configs`]:
//! `be_ai_weight.c` passed `fs2->child` twice instead of `(fs1->child, fs2->child)`
//! when recursing into nested switches, and inverted the lower-bound clamp
//! (`weight > minweight` instead of `weight < minweight`). This port recurses
//! over both parents' children and maintains `min_weight <= weight <= max_weight`.

use std::fmt;
use std::path::Path;

use ioq3_qcommon::q_math::{q_crandom, q_random};

use crate::precomp::{PrecompError, Precompiler, SourceHandle, TT_INTEGER, TokenType};

/// Fuzzy separator type for balanced weights (`balance(w, min, max)`).
pub const WT_BALANCE: i32 = 1;
/// Fuzzy separator type for interpolated weights.
pub const WT_INTERPOLATE: i32 = 2;
/// Maximum number of fuzzy weights loaded per configuration (`MAX_WEIGHTS`).
pub const MAX_WEIGHTS: usize = 128;
/// Sentinel inventory value for `default:` branches and bare `return` roots.
pub const MAX_INVENTORYVALUE: i32 = 999_999;
/// Base folder inside Q3A pak archives for bot scripts (`BOTFILESBASEFOLDER`).
pub const BOTFILES_BASE_FOLDER: &str = "botfiles";

/// Error returned while reading or interbreeding fuzzy weight configurations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeightError {
    /// Source file could not be opened from the virtual loader or filesystem.
    FileNotFound {
        /// Requested file path.
        filename: String,
        /// Underlying loader or I/O error detail.
        message: String,
    },
    /// Error emitted by [`Precompiler`] during preprocessing or tokenization.
    Precomp(PrecompError),
    /// Syntax or semantic error in a weight configuration file.
    Parse {
        /// File name where the error occurred.
        filename: String,
        /// 1-based line number where the error occurred.
        line: u32,
        /// Human-readable error message.
        message: String,
    },
    /// Structural mismatch between two weight configurations during interbreeding.
    InterbreedMismatch {
        /// Description of the structural mismatch.
        message: String,
    },
}

impl fmt::Display for WeightError {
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
            Self::InterbreedMismatch { message } => {
                write!(f, "cannot interbreed weight configs: {message}")
            }
        }
    }
}

impl std::error::Error for WeightError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Precomp(err) => Some(err),
            Self::FileNotFound { .. } | Self::Parse { .. } | Self::InterbreedMismatch { .. } => {
                None
            }
        }
    }
}

impl From<PrecompError> for WeightError {
    fn from(err: PrecompError) -> Self {
        Self::Precomp(err)
    }
}

/// Node in a fuzzy weight decision tree (`fuzzyseperator_t` in `be_ai_weight.h`).
///
/// Sibling cases of a `switch(index)` are linked via [`Self::next`], while a
/// nested `switch` hangs off [`Self::child`]. A `default:` branch (or a bare
/// top-level `return`) uses `value == MAX_INVENTORYVALUE`.
#[derive(Clone, Debug, PartialEq)]
pub struct FuzzySeperator {
    /// Inventory index inspected at this node (`0` for a bare top-level `return`).
    pub index: i32,
    /// Case threshold value (`MAX_INVENTORYVALUE` for `default:`).
    pub value: i32,
    /// Weight kind (`0` for fixed, [`WT_BALANCE`] for `balance(...)`, or [`WT_INTERPOLATE`]).
    pub weight_type: i32,
    /// Primary weight value.
    pub weight: f32,
    /// Lower balance bound (equals `weight` for non-balance leaves).
    pub min_weight: f32,
    /// Upper balance bound (equals `weight` for non-balance leaves).
    pub max_weight: f32,
    /// Nested `switch` tree evaluated when this branch matches.
    pub child: Option<Box<FuzzySeperator>>,
    /// Next sibling case in the enclosing `switch`.
    pub next: Option<Box<FuzzySeperator>>,
}

impl FuzzySeperator {
    /// Construct a fixed-weight leaf separator (`weight_type == 0`).
    pub fn leaf(index: i32, value: i32, weight: f32) -> Self {
        Self {
            index,
            value,
            weight_type: 0,
            weight,
            min_weight: weight,
            max_weight: weight,
            child: None,
            next: None,
        }
    }

    /// Construct a balanced leaf separator (`weight_type == WT_BALANCE`).
    pub fn balanced(index: i32, value: i32, weight: f32, min_weight: f32, max_weight: f32) -> Self {
        Self {
            index,
            value,
            weight_type: WT_BALANCE,
            weight,
            min_weight,
            max_weight,
            child: None,
            next: None,
        }
    }
}

/// Alias for [`FuzzySeperator`] representing a node in a fuzzy decision tree.
pub type FuzzyNode = FuzzySeperator;

/// One named fuzzy weight entry (`weight_t` in `be_ai_weight.h`).
#[derive(Clone, Debug, PartialEq)]
pub struct Weight {
    /// Item or weapon name (e.g. `"item_armor_shard"`, `"Rocket Launcher"`).
    pub name: String,
    /// Root node of the fuzzy decision tree.
    pub root: FuzzyNode,
}

/// Parsed fuzzy weight configuration (`weightconfig_t` in `be_ai_weight.h`).
#[derive(Clone, Debug, PartialEq)]
pub struct WeightConfig {
    /// Path or logical name of the source file.
    pub filename: String,
    /// Parsed fuzzy weights in declaration order.
    pub weights: Vec<Weight>,
}

impl WeightConfig {
    /// Find the index of the fuzzy weight with the given exact `name`
    /// (`FindFuzzyWeight` in `be_ai_weight.c`).
    pub fn find_fuzzy_weight(&self, name: &str) -> Option<usize> {
        self.weights.iter().position(|weight| weight.name == name)
    }

    /// Evaluate the deterministic fuzzy weight for `weight_num` given `inventory`
    /// (`FuzzyWeight` / `FuzzyWeight_r` in `be_ai_weight.c`).
    ///
    /// Returns `0.0` if `weight_num` is out of bounds. Out-of-bounds inventory
    /// indices read as `0`.
    pub fn fuzzy_weight(&self, inventory: &[i32], weight_num: usize) -> f32 {
        let Some(weight) = self.weights.get(weight_num) else {
            return 0.0;
        };
        fuzzy_weight_node(inventory, &weight.root)
    }

    /// Evaluate the randomized fuzzy weight for `weight_num` given `inventory`
    /// and mutable `prng` seed (`FuzzyWeightUndecided` / `FuzzyWeightUndecided_r`
    /// in `be_ai_weight.c`).
    ///
    /// Each leaf draws a value uniformly in `[min_weight, max_weight)` via
    /// `ioq3_qcommon::q_math::q_random`. Returns `0.0` if `weight_num` is out
    /// of bounds.
    pub fn fuzzy_weight_undecided(
        &self,
        inventory: &[i32],
        weight_num: usize,
        prng: &mut i32,
    ) -> f32 {
        let Some(weight) = self.weights.get(weight_num) else {
            return 0.0;
        };
        fuzzy_weight_undecided_node(inventory, &weight.root, prng)
    }

    /// Scale the `[min_weight, max_weight]` balance interval around its midpoint
    /// across every `WT_BALANCE` leaf (`ScaleFuzzyBalanceRange` in `be_ai_weight.c`).
    ///
    /// `scale` is clamped to `[0.0, 100.0]`.
    pub fn scale_fuzzy_balance_range(&mut self, scale: f32) {
        let clamped = scale.clamp(0.0, 100.0);
        for weight in &mut self.weights {
            scale_separator_balance_range(&mut weight.root, clamped);
        }
    }

    /// Scale the `WT_BALANCE` weights of the named entry (`ScaleWeight` in
    /// `be_ai_weight.c`).
    ///
    /// `scale` is clamped to `[0.0, 1.0]`.
    pub fn scale_weight(&mut self, name: &str, scale: f32) {
        let clamped = scale.clamp(0.0, 1.0);
        if let Some(weight) = self.weights.iter_mut().find(|weight| weight.name == name) {
            scale_separator(&mut weight.root, clamped);
        }
    }

    /// Mutate every `WT_BALANCE` leaf in place (`EvolveWeightConfig` in
    /// `be_ai_weight.c`) using `ioq3_qcommon::q_math::{q_random, q_crandom}`.
    pub fn evolve_weight_config(&mut self, prng: &mut i32) {
        for weight in &mut self.weights {
            evolve_separator(&mut weight.root, prng);
        }
    }
}

/// Parse a Q3A fuzzy weight configuration file using [`Precompiler`] and a
/// virtual file `loader` (`ReadWeightConfig` in `be_ai_weight.c`).
///
/// The `loader` callback is consulted before the filesystem for both `filename`
/// and `#include` directives. Requests automatically try `path`,
/// `"botfiles/{path}"`, and `path` with a leading `"botfiles/"` stripped, so
/// the same loader works for both `PakSet` archives and in-memory maps.
///
/// # Errors
///
/// Returns [`WeightError`] if `filename` cannot be opened, preprocessing fails,
/// or the weight grammar is malformed.
pub fn read_weight_config<F>(filename: &str, loader: F) -> Result<WeightConfig, WeightError>
where
    F: FnMut(&str) -> Option<Vec<u8>> + 'static,
{
    let mut pc = Precompiler::new();
    pc.add_include_path(BOTFILES_BASE_FOLDER);
    pc.set_loader(wrap_botfiles_loader(loader));
    read_weight_config_with_precompiler(&mut pc, filename)
}

/// Parse a standalone in-memory weight configuration string with no includes.
///
/// # Errors
///
/// Returns [`WeightError`] if preprocessing or weight grammar parsing fails.
pub fn read_weight_config_from_str(
    filename: &str,
    source: &str,
) -> Result<WeightConfig, WeightError> {
    let mut pc = Precompiler::new();
    let handle = pc.load_source_memory(filename, source.as_bytes())?;
    let result = parse_weight_config(&mut pc, handle, filename);
    pc.free_source(handle);
    result
}

/// Parse a weight configuration using an already-configured [`Precompiler`].
///
/// Useful when reusing one [`Precompiler`] (with its loader, include paths, or
/// global defines) across multiple weight files.
///
/// # Errors
///
/// Returns [`WeightError`] if `filename` cannot be opened, preprocessing fails,
/// or the weight grammar is malformed.
pub fn read_weight_config_with_precompiler(
    pc: &mut Precompiler,
    filename: &str,
) -> Result<WeightConfig, WeightError> {
    let handle = open_botfile_source(pc, filename)?;
    let result = parse_weight_config(pc, handle, filename);
    pc.free_source(handle);
    result
}

/// Interbreed two weight configurations into a new [`WeightConfig`]
/// (`InterbreedWeightConfigs` in `be_ai_weight.c`).
///
/// Starts from a clone of `c1` and averages every matching `WT_BALANCE` leaf
/// `(w1 + w2) * 0.5`, expanding `[min_weight, max_weight]` if needed so
/// `min_weight <= weight <= max_weight`. If `c1` and `c2` have incompatible
/// structure, any mismatched subtree retains `c1`'s values (mirroring C's
/// non-panicking early return); use [`try_interbreed_weight_configs`] to
/// receive a [`WeightError::InterbreedMismatch`] error instead.
///
/// `prng` is accepted for symmetry with stochastic evolution pipelines; call
/// [`WeightConfig::evolve_weight_config`] to apply random mutation afterwards.
pub fn interbreed_weight_configs(
    c1: &WeightConfig,
    c2: &WeightConfig,
    prng: &mut i32,
) -> WeightConfig {
    let _ = prng;
    let mut out = c1.clone();
    if c1.weights.len() != c2.weights.len() {
        return out;
    }
    for ((w1, w2), wout) in c1
        .weights
        .iter()
        .zip(c2.weights.iter())
        .zip(out.weights.iter_mut())
    {
        let _ = interbreed_separator(&w1.root, &w2.root, &mut wout.root);
    }
    out
}

/// Fallible counterpart to [`interbreed_weight_configs`] that reports
/// structural mismatches between `c1` and `c2`.
///
/// # Errors
///
/// Returns [`WeightError::InterbreedMismatch`] if the two configurations differ
/// in weight count or decision-tree shape/balance types.
pub fn try_interbreed_weight_configs(
    c1: &WeightConfig,
    c2: &WeightConfig,
    prng: &mut i32,
) -> Result<WeightConfig, WeightError> {
    let _ = prng;
    if c1.weights.len() != c2.weights.len() {
        return Err(WeightError::InterbreedMismatch {
            message: format!(
                "unequal weight counts ({} vs {})",
                c1.weights.len(),
                c2.weights.len()
            ),
        });
    }
    let mut out = c1.clone();
    for ((w1, w2), wout) in c1
        .weights
        .iter()
        .zip(c2.weights.iter())
        .zip(out.weights.iter_mut())
    {
        interbreed_separator(&w1.root, &w2.root, &mut wout.root)?;
    }
    Ok(out)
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

fn open_botfile_source(pc: &mut Precompiler, filename: &str) -> Result<SourceHandle, WeightError> {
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
            Err(WeightError::FileNotFound {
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
) -> WeightError {
    let filename = pc
        .source(handle)
        .map_or_default(|source| source.current_filename().to_string());
    WeightError::Parse {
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
) -> Result<i32, WeightError> {
    i32::try_from(value).map_err(|err| {
        parse_error(
            pc,
            handle,
            line,
            format!("integer value {value} out of i32 range: {err}"),
        )
    })
}

fn read_value(pc: &mut Precompiler, handle: SourceHandle) -> Result<f32, WeightError> {
    let mut token = pc.expect_any_token(handle)?;
    if token.is_text("-") {
        // Mirrors C `ReadValue`: skips `-` after warning and parses the numeric token.
        token = pc
            .expect_any_token(handle)
            .map_err(|err| WeightError::Parse {
                filename: err.filename,
                line: err.line,
                message: format!("Missing return value ({})", err.message),
            })?;
    }
    if token.kind != TokenType::Number {
        return Err(parse_error(
            pc,
            handle,
            token.line,
            format!("invalid return value {}", token.string),
        ));
    }
    Ok(token.float_value)
}

fn read_fuzzy_weight(
    pc: &mut Precompiler,
    handle: SourceHandle,
    node: &mut FuzzySeperator,
) -> Result<(), WeightError> {
    if pc.check_token_string(handle, "balance") {
        node.weight_type = WT_BALANCE;
        pc.expect_token_string(handle, "(")?;
        node.weight = read_value(pc, handle)?;
        pc.expect_token_string(handle, ",")?;
        node.min_weight = read_value(pc, handle)?;
        pc.expect_token_string(handle, ",")?;
        node.max_weight = read_value(pc, handle)?;
        pc.expect_token_string(handle, ")")?;
    } else {
        node.weight_type = 0;
        node.weight = read_value(pc, handle)?;
        node.min_weight = node.weight;
        node.max_weight = node.weight;
    }
    pc.expect_token_string(handle, ";")?;
    Ok(())
}

fn link_separators(mut nodes: Vec<FuzzySeperator>) -> Option<FuzzySeperator> {
    let mut head: Option<FuzzySeperator> = None;
    while let Some(mut node) = nodes.pop() {
        node.next = head.map(Box::new);
        head = Some(node);
    }
    head
}

fn read_fuzzy_separators(
    pc: &mut Precompiler,
    handle: SourceHandle,
) -> Result<FuzzySeperator, WeightError> {
    pc.expect_token_string(handle, "(")?;
    let idx_token = pc.expect_token_type(handle, TokenType::Number, TT_INTEGER)?;
    let index = u64_to_i32(pc, handle, idx_token.int_value, idx_token.line)?;
    pc.expect_token_string(handle, ")")?;
    pc.expect_token_string(handle, "{")?;

    let mut token = pc.expect_any_token(handle)?;
    let mut found_default = false;
    let mut nodes = Vec::new();

    loop {
        let is_default = token.is_text("default");
        if is_default || token.is_text("case") {
            let value = if is_default {
                if found_default {
                    return Err(parse_error(
                        pc,
                        handle,
                        token.line,
                        "switch already has a default",
                    ));
                }
                found_default = true;
                MAX_INVENTORYVALUE
            } else {
                let val_token = pc.expect_token_type(handle, TokenType::Number, TT_INTEGER)?;
                u64_to_i32(pc, handle, val_token.int_value, val_token.line)?
            };

            pc.expect_token_string(handle, ":")?;
            let mut body_token = pc.expect_any_token(handle)?;
            let has_braces = body_token.is_text("{");
            if has_braces {
                body_token = pc.expect_any_token(handle)?;
            }

            let mut node = FuzzySeperator::leaf(index, value, 0.0);
            if body_token.is_text("return") {
                read_fuzzy_weight(pc, handle, &mut node)?;
            } else if body_token.is_text("switch") {
                node.child = Some(Box::new(read_fuzzy_separators(pc, handle)?));
            } else {
                return Err(parse_error(
                    pc,
                    handle,
                    body_token.line,
                    format!("invalid name {}", body_token.string),
                ));
            }

            if has_braces {
                pc.expect_token_string(handle, "}")?;
            }
            nodes.push(node);
        } else {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("invalid name {}", token.string),
            ));
        }

        token = pc.expect_any_token(handle)?;
        if token.is_text("}") {
            break;
        }
    }

    if !found_default {
        nodes.push(FuzzySeperator::leaf(index, MAX_INVENTORYVALUE, 0.0));
    }

    link_separators(nodes)
        .ok_or_else(|| parse_error(pc, handle, idx_token.line, "empty switch in fuzzy weight"))
}

fn parse_weight_config(
    pc: &mut Precompiler,
    handle: SourceHandle,
    filename: &str,
) -> Result<WeightConfig, WeightError> {
    let mut weights = Vec::new();
    while let Some(token) = pc.read_token(handle)? {
        if !token.is_text("weight") {
            return Err(parse_error(
                pc,
                handle,
                token.line,
                format!("invalid name {}", token.string),
            ));
        }
        if weights.len() >= MAX_WEIGHTS {
            break;
        }
        let name_token = pc.expect_token_type(handle, TokenType::String, 0)?;
        let name = name_token.strip_double_quotes();

        let mut body_token = pc.expect_any_token(handle)?;
        let has_braces = body_token.is_text("{");
        if has_braces {
            body_token = pc.expect_any_token(handle)?;
        }

        let root = if body_token.is_text("switch") {
            read_fuzzy_separators(pc, handle)?
        } else if body_token.is_text("return") {
            let mut node = FuzzySeperator::leaf(0, MAX_INVENTORYVALUE, 0.0);
            read_fuzzy_weight(pc, handle, &mut node)?;
            node
        } else {
            return Err(parse_error(
                pc,
                handle,
                body_token.line,
                format!("invalid name {}", body_token.string),
            ));
        };

        if has_braces {
            pc.expect_token_string(handle, "}")?;
        }

        weights.push(Weight { name, root });
    }

    Ok(WeightConfig {
        filename: filename.to_string(),
        weights,
    })
}

fn inventory_at(inventory: &[i32], index: i32) -> i32 {
    usize::try_from(index)
        .ok()
        .and_then(|idx| inventory.get(idx).copied())
        .unwrap_or(0)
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
    // `rounded` has bit 23 set (or bit 24 on carry), so adding `(exp - 1) << 23`
    // naturally carries into the exponent field when rounding overflows 24 bits.
    f32::from_bits(sign_bit | (((exp - 1) << 23) + rounded))
}

fn fuzzy_weight_node(inventory: &[i32], mut node: &FuzzySeperator) -> f32 {
    loop {
        let inv = inventory_at(inventory, node.index);
        if inv < node.value {
            return match node.child.as_deref() {
                Some(child) => fuzzy_weight_node(inventory, child),
                None => node.weight,
            };
        }
        let Some(next) = node.next.as_deref() else {
            return node.weight;
        };
        if inv < next.value {
            let w1 = match node.child.as_deref() {
                Some(child) => fuzzy_weight_node(inventory, child),
                None => node.weight,
            };
            let w2 = match next.child.as_deref() {
                Some(child) => fuzzy_weight_node(inventory, child),
                None => next.weight,
            };
            if next.value == MAX_INVENTORYVALUE {
                return w2;
            }
            let denom = next.value.wrapping_sub(node.value);
            if denom == 0 {
                return w2;
            }
            let scale = i32_to_f32(inv.wrapping_sub(node.value)) / i32_to_f32(denom);
            return (1.0 - scale) * w1 + scale * w2;
        }
        node = next;
    }
}

fn fuzzy_weight_undecided_node(
    inventory: &[i32],
    mut node: &FuzzySeperator,
    prng: &mut i32,
) -> f32 {
    loop {
        let inv = inventory_at(inventory, node.index);
        if inv < node.value {
            return match node.child.as_deref() {
                Some(child) => fuzzy_weight_undecided_node(inventory, child, prng),
                None => node.min_weight + q_random(prng) * (node.max_weight - node.min_weight),
            };
        }
        let Some(next) = node.next.as_deref() else {
            return node.weight;
        };
        if inv < next.value {
            let w1 = match node.child.as_deref() {
                Some(child) => fuzzy_weight_undecided_node(inventory, child, prng),
                None => node.min_weight + q_random(prng) * (node.max_weight - node.min_weight),
            };
            let w2 = match next.child.as_deref() {
                // Mirrors C `be_ai_weight.c` line 636: `FuzzyWeight_r(inventory, fs->next->child)`.
                Some(child) => fuzzy_weight_node(inventory, child),
                None => next.min_weight + q_random(prng) * (next.max_weight - next.min_weight),
            };
            if next.value == MAX_INVENTORYVALUE {
                return w2;
            }
            let denom = next.value.wrapping_sub(node.value);
            if denom == 0 {
                return w2;
            }
            let scale = i32_to_f32(inv.wrapping_sub(node.value)) / i32_to_f32(denom);
            return (1.0 - scale) * w1 + scale * w2;
        }
        node = next;
    }
}

fn evolve_separator(mut node: &mut FuzzySeperator, prng: &mut i32) {
    loop {
        if let Some(child) = node.child.as_deref_mut() {
            evolve_separator(child, prng);
        } else if node.weight_type == WT_BALANCE {
            let span = node.max_weight - node.min_weight;
            if q_random(prng) < 0.01 {
                node.weight += q_crandom(prng) * span;
            } else {
                node.weight += q_crandom(prng) * span * 0.5;
            }
            if node.weight < node.min_weight {
                node.min_weight = node.weight;
            } else if node.weight > node.max_weight {
                node.max_weight = node.weight;
            }
        }
        let Some(next) = node.next.as_deref_mut() else {
            break;
        };
        node = next;
    }
}

fn scale_separator(mut node: &mut FuzzySeperator, scale: f32) {
    loop {
        if let Some(child) = node.child.as_deref_mut() {
            scale_separator(child, scale);
        } else if node.weight_type == WT_BALANCE {
            node.weight = (node.max_weight + node.min_weight) * scale;
            if node.weight < node.min_weight {
                node.weight = node.min_weight;
            } else if node.weight > node.max_weight {
                node.weight = node.max_weight;
            }
        }
        let Some(next) = node.next.as_deref_mut() else {
            break;
        };
        node = next;
    }
}

fn scale_separator_balance_range(mut node: &mut FuzzySeperator, scale: f32) {
    loop {
        if let Some(child) = node.child.as_deref_mut() {
            scale_separator_balance_range(child, scale);
        } else if node.weight_type == WT_BALANCE {
            let mid = f32::midpoint(node.min_weight, node.max_weight);
            node.max_weight = mid + (node.max_weight - mid) * scale;
            node.min_weight = mid + (node.min_weight - mid) * scale;
            if node.max_weight < node.min_weight {
                node.max_weight = node.min_weight;
            }
        }
        let Some(next) = node.next.as_deref_mut() else {
            break;
        };
        node = next;
    }
}

fn interbreed_separator(
    mut fs1: &FuzzySeperator,
    mut fs2: &FuzzySeperator,
    mut fsout: &mut FuzzySeperator,
) -> Result<(), WeightError> {
    loop {
        if let Some(c1) = fs1.child.as_deref() {
            let (Some(c2), Some(cout)) = (fs2.child.as_deref(), fsout.child.as_deref_mut()) else {
                return Err(WeightError::InterbreedMismatch {
                    message: "unequal child".to_string(),
                });
            };
            interbreed_separator(c1, c2, cout)?;
        } else if fs1.weight_type == WT_BALANCE {
            if fs2.weight_type != WT_BALANCE || fsout.weight_type != WT_BALANCE {
                return Err(WeightError::InterbreedMismatch {
                    message: "unequal balance".to_string(),
                });
            }
            fsout.weight = f32::midpoint(fs1.weight, fs2.weight);
            if fsout.weight > fsout.max_weight {
                fsout.max_weight = fsout.weight;
            }
            if fsout.weight < fsout.min_weight {
                fsout.min_weight = fsout.weight;
            }
        }

        let Some(n1) = fs1.next.as_deref() else {
            return Ok(());
        };
        let (Some(n2), Some(nout)) = (fs2.next.as_deref(), fsout.next.as_deref_mut()) else {
            return Err(WeightError::InterbreedMismatch {
                message: "unequal next".to_string(),
            });
        };
        fs1 = n1;
        fs2 = n2;
        fsout = nout;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i32_to_f32_matches_exact_ieee754_rounding() {
        let samples: &[(i32, u32)] = &[
            (0, 0.0_f32.to_bits()),
            (1, 1.0_f32.to_bits()),
            (-1, (-1.0_f32).to_bits()),
            (42, 42.0_f32.to_bits()),
            (-999_999, (-999_999.0_f32).to_bits()),
            (16_777_216, 16_777_216.0_f32.to_bits()),
            // 2^24 + 1 ties to even (16_777_216.0)
            (16_777_217, 16_777_216.0_f32.to_bits()),
            // 2^24 + 3 ties to even (16_777_220.0)
            (16_777_219, 16_777_220.0_f32.to_bits()),
            // Overflow carry into exponent: 2^24 - 1 = 0xFFFFFF -> exact; 0xFFFFFF << 1 + 1 -> 2^25
            (33_554_431, 33_554_432.0_f32.to_bits()),
            (i32::MAX, 2_147_483_648.0_f32.to_bits()),
            (i32::MIN, (-2_147_483_648.0_f32).to_bits()),
        ];
        for &(input, expected_bits) in samples {
            let actual = i32_to_f32(input);
            assert_eq!(
                actual.to_bits(),
                expected_bits,
                "i32_to_f32({input}) bits mismatch (got {actual})"
            );
        }
    }
}
